use super::{Connection, Failure, Guard, Lease};
use std::{io::Read, time::Duration};

const UNPACK_TIMEOUT: Duration = Duration::from_secs(120);

fn linux_status(ssh: &ssh2::Session, cmd: &str, timeout: Duration) -> Result<i32, String> {
    let previous = ssh.timeout();
    ssh.set_timeout(timeout.as_millis() as u32);
    let result = (|| -> Result<i32, Box<dyn std::error::Error>> {
        let mut channel = ssh.channel_session()?;
        channel.exec(cmd)?;
        channel.send_eof()?;
        let mut output = Vec::new();
        if (&mut channel).take(4097).read_to_end(&mut output)? > 4096 {
            return Err("设备 tar 响应过长".into());
        }
        channel.wait_eof()?;
        channel.wait_close()?;
        Ok(channel.exit_status()?)
    })();
    ssh.set_timeout(previous);
    result.map_err(|error| error.to_string())
}

fn sylix_unpack(
    control: &mut crate::commands::device::telnet::Control,
    archive: &str,
) -> Result<(), String> {
    control.hook_timeout(UNPACK_TIMEOUT)?;
    let sent = control.script_line(&format!("tar -x -z -o -f {archive} -C /"), UNPACK_TIMEOUT);
    control.hook_timeout(Duration::from_secs(8))?;
    sent.map(|_| ())
}

impl Lease {
    pub(in crate::commands::deployment) fn has_install_tar(&mut self) -> Result<bool, Failure> {
        let ready = match (&self.connection, &mut self.guard) {
            (Connection::Sylix(_), Guard::Sylix(lock)) => {
                crate::commands::deployment::tools::available(
                    crate::commands::deployment::tools::Tool::Tar,
                    |probe| lock.control.read_tool_probe(probe),
                )
            }
            (Connection::Sylix(_), Guard::Bootstrap { control, .. }) => {
                crate::commands::deployment::tools::available(
                    crate::commands::deployment::tools::Tool::Tar,
                    |probe| control.read_tool_probe(probe),
                )
            }
            (Connection::Linux(ssh, io), Guard::Linux(_)) => {
                io.has_tar(ssh).map_err(Failure::Rejected)?
            }
            _ => return Err(Failure::Rejected("设备协议已变化".into())),
        };
        Ok(ready)
    }

    pub(in crate::commands::deployment) fn unpack_install_archive(
        &mut self,
        archive: &str,
    ) -> Result<(), Failure> {
        let status = match (&self.connection, &mut self.guard) {
            (Connection::Sylix(_), Guard::Sylix(lock)) => {
                return sylix_unpack(&mut lock.control, archive)
                    .map_err(|_| Failure::Unconfirmed("设备未确认安装归档解包完成".into()));
            }
            (Connection::Sylix(_), Guard::Bootstrap { control, .. }) => {
                return sylix_unpack(control, archive)
                    .map_err(|_| Failure::Unconfirmed("设备未确认安装归档解包完成".into()));
            }
            (Connection::Linux(ssh, io), Guard::Linux(_)) if io.sudo.is_some() => {
                io.sudo.as_ref().unwrap().unpack(ssh, archive)?;
                return Ok(());
            }
            (Connection::Linux(ssh, _), Guard::Linux(_)) => linux_status(
                ssh,
                &format!(
                    "tar -zxopf {archive} -C / --overwrite --keep-directory-symlink >/dev/null 2>&1"
                ),
                UNPACK_TIMEOUT,
            ),
            _ => return Err(Failure::Rejected("设备协议已变化".into())),
        };
        match status {
            Ok(0) => Ok(()),
            Ok(code) => Err(Failure::Unconfirmed(format!(
                "设备解包返回 {code}，安装载荷状态未确认"
            ))),
            Err(_) => Err(Failure::Unconfirmed("设备未确认安装归档解包完成".into())),
        }
    }
}
