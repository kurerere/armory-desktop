use super::{
    store::Files,
    transaction::{Failure, Node, Store},
    InstallPhase, Timing,
};
use crate::commands::{
    device::{
        telnet::{LockStep, PackageLock},
        Connection,
    },
    device_config::Endpoint,
};
use std::io::{Read, Write};
#[cfg(test)]
use std::path::Path;

mod archive;

const LOCK_DIR: &str = "/tmp/.amr/locks";
const LOCK_FILE: &str = "/tmp/.amr/locks/apm.lock";

fn linux_holder() -> String {
    format!(
        "lock={LOCK_FILE}; exec 9>\"$lock\" || exit 1; flock -xn 9 || exit 1; echo locked; \
        read -r _signal; flock -u 9; exec 9>&-; rm -f \"$lock\"; echo released"
    )
}

enum Guard {
    Sylix(PackageLock),
    Bootstrap {
        control: crate::commands::device::telnet::Control,
    },
    Linux(ssh2::Channel),
}

pub(super) struct Lease {
    pub connection: Connection,
    guard: Guard,
}

impl Lease {
    pub(super) fn acquire(endpoint: &Endpoint) -> Result<Self, Failure> {
        Self::acquire_with_progress(endpoint, &|_| {})
    }

    pub(super) fn acquire_with_progress(
        endpoint: &Endpoint,
        report: &dyn Fn(InstallPhase),
    ) -> Result<Self, Failure> {
        if endpoint.transport == crate::commands::device_config::Transport::Detect {
            return Err(Failure::Rejected("设备写入前未确认传输协议".into()));
        }
        let timing = Timing::start();
        let connection = Connection::open_for_packages(endpoint);
        timing.finish("connect for lease");
        let mut connection = connection.map_err(Failure::Rejected)?;
        let timing = Timing::start();
        report(InstallPhase::PrepareLockDirectory);
        {
            let mut files = Files(&mut connection);
            files.ensure_directory("/tmp/.amr", 0o777, &mut Vec::new())?;
            files.ensure_directory(LOCK_DIR, 0o777, &mut Vec::new())?;
            let _ = files.set_mode("/tmp/.amr", 0o777);
            let _ = files.set_mode(LOCK_DIR, 0o777);
        }
        timing.finish("prepare lock directory");
        let timing = Timing::start();
        report(InstallPhase::OpenLockSession);
        let guard = match &connection {
            Connection::Sylix(_) => Guard::Sylix(
                PackageLock::acquire(endpoint, LOCK_FILE, |step| {
                    report(match step {
                        LockStep::Request => InstallPhase::Lock,
                        LockStep::VerifyOwner => InstallPhase::VerifyLockOwner,
                    })
                })
                .map_err(Failure::Rejected)?,
            ),
            Connection::Linux(session, _) => {
                let mut channel = session
                    .channel_session()
                    .map_err(|_| Failure::Rejected("无法打开设备锁会话".into()))?;
                report(InstallPhase::Lock);
                channel
                    .exec(&linux_holder())
                    .map_err(|_| Failure::Rejected("无法请求设备安装锁".into()))?;
                let mut receipt = [0; 7];
                if channel.read_exact(&mut receipt).is_err() || &receipt != b"locked\n" {
                    return Err(Failure::Rejected(
                        "未取得设备安装锁，未开始安装或卸载".into(),
                    ));
                }
                Guard::Linux(channel)
            }
        };
        timing.finish("acquire device lock");
        Ok(Self { connection, guard })
    }

    pub(super) fn bootstrap(endpoint: &Endpoint) -> Result<Self, Failure> {
        use crate::commands::{device::telnet::Control, device_config::Transport};
        if !matches!(endpoint.transport, Transport::Ftp { .. }) {
            return Err(Failure::Rejected(
                "工具引导仅支持确认过的 SylixOS 设备".into(),
            ));
        }
        let control = Control::connect(endpoint).map_err(Failure::Rejected)?;
        let connection = Connection::open(endpoint).map_err(Failure::Rejected)?;
        Ok(Self {
            connection,
            guard: Guard::Bootstrap { control },
        })
    }

    pub(super) fn holds_lock(&self) -> bool {
        !matches!(self.guard, Guard::Bootstrap { .. })
    }

    #[cfg(test)]
    pub(super) fn create_link(&mut self, path: &str, target: &str) -> Result<(), Failure> {
        let failed = || Failure::Unconfirmed("未能确认设备暂存的符号链接".into());
        match (&mut self.connection, &mut self.guard) {
            (Connection::Sylix(_), Guard::Sylix(lock)) => lock
                .control
                .make_package_link(target, path)
                .map_err(|_| failed()),
            (Connection::Sylix(_), Guard::Bootstrap { control, .. }) => control
                .make_package_link(target, path)
                .map_err(|_| failed()),
            (Connection::Linux(ssh, io), Guard::Linux(_)) if io.sudo.is_some() => io
                .sudo
                .as_ref()
                .unwrap()
                .link(ssh, target, path)
                .map_err(|_| failed()),
            (Connection::Linux(_, sftp), Guard::Linux(_)) => sftp
                .symlink(Path::new(target), Path::new(path))
                .map_err(|_| failed()),
            _ => Err(failed()),
        }
    }

    pub(super) fn release(self) -> Result<(), Failure> {
        match self.guard {
            Guard::Bootstrap { .. } => Ok(()),
            Guard::Sylix(lock) => lock
                .release()
                .map_err(|_| Failure::Unconfirmed("设备安装锁未能确认释放".into())),
            Guard::Linux(mut channel) => {
                let failed = || Failure::Unconfirmed("设备安装锁未能确认释放".into());
                channel
                    .write_all(b"release\n")
                    .and_then(|()| channel.flush())
                    .map_err(|_| failed())?;
                let mut receipt = [0; 9];
                if channel.read_exact(&mut receipt).is_err() || &receipt != b"released\n" {
                    return Err(failed());
                }
                channel.send_eof().map_err(|_| failed())?;
                channel.wait_eof().map_err(|_| failed())?;
                channel.wait_close().map_err(|_| failed())?;
                if matches!(channel.exit_status(), Ok(0)) {
                    Ok(())
                } else {
                    Err(failed())
                }
            }
        }
    }

    pub(super) fn sync(&mut self) -> Result<(), Failure> {
        let fail = || Failure::Unconfirmed("未收到设备刷盘回执，请核对安装记录".into());
        match (&self.connection, &mut self.guard) {
            (Connection::Sylix(_), Guard::Sylix(lock)) => {
                lock.control.flush_packages().map_err(|_| fail())
            }
            (Connection::Sylix(_), Guard::Bootstrap { control, .. }) => {
                control.flush_packages().map_err(|_| fail())
            }
            (Connection::Linux(ssh, io), Guard::Linux(_)) if io.sudo.is_some() => {
                io.sudo.as_ref().unwrap().flush(ssh).map_err(|_| fail())
            }
            (Connection::Linux(session, _), Guard::Linux(_)) => {
                let mut cmd = session.channel_session().map_err(|_| fail())?;
                cmd.exec("sync").map_err(|_| fail())?;
                cmd.wait_eof()
                    .and_then(|()| cmd.wait_close())
                    .map_err(|_| fail())?;
                if matches!(cmd.exit_status(), Ok(0)) {
                    Ok(())
                } else {
                    Err(fail())
                }
            }
            _ => Err(fail()),
        }
    }
}

impl Store for Lease {
    fn inspect(&mut self, path: &str) -> Result<Node, Failure> {
        Files(&mut self.connection).inspect(path)
    }

    fn rename_new(&mut self, from: &str, to: &str) -> Result<(), Failure> {
        Files(&mut self.connection).rename_new(from, to)
    }
}
