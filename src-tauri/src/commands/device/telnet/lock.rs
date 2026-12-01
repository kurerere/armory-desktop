use super::{Control, Endpoint};

const ACQUIRED: &str = "Get lock success.";
const CONTENDED: &str = "Lock failed. No more processes or operation would block.";
const LOST: &str = "无法核实 SylixOS 安装锁的持有者";

pub(in crate::commands) struct PackageLock {
    owner: Control,
    pub(in crate::commands) control: Control,
    tty: String,
    pid: String,
    path: String,
}

pub(in crate::commands) enum LockStep {
    Request,
    VerifyOwner,
}

impl PackageLock {
    pub(in crate::commands) fn acquire(
        endpoint: &Endpoint,
        path: &str,
        report: impl Fn(LockStep),
    ) -> Result<Self, String> {
        let mut owner = Control::connect(endpoint)?;
        let mut control = Control::connect(endpoint)?;
        let tty = owner.one("tty")?;
        if !tty.starts_with("/dev/") || tty.contains(char::is_whitespace) {
            return Err(LOST.into());
        }
        let cmd = format!("flock -f {path} -x -H -n");
        report(LockStep::Request);
        owner.tty.send(&cmd)?;
        let receipt = owner.tty.receive(|s| s == ACQUIRED || s == owner.prompt)?;
        if receipt.lines().last().map(str::trim) != Some(ACQUIRED) {
            return Err("未取得设备安装锁，未开始安装或卸载".into());
        }
        report(LockStep::VerifyOwner);
        let mut candidates = Vec::new();
        for row in control.command("ps")? {
            let mut fields = row.split_ascii_whitespace();
            if fields.next() == Some("flock") {
                if let Some(id) = fields
                    .nth(2)
                    .filter(|s| s.len() <= 10 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                {
                    candidates.push(id.to_owned());
                }
            }
        }
        let mut holders = candidates.into_iter().filter(|id| {
            control
                .command(&format!("cat /proc/{id}/filedesc"))
                .is_ok_and(|rows| has_descriptors(&rows, &tty, path))
        });
        let pid = holders.next().ok_or(LOST)?;
        if holders.next().is_some() {
            return Err(LOST.into());
        }
        let mut lock = Self {
            owner,
            control,
            tty,
            pid,
            path: path.into(),
        };
        lock.check()?;
        Ok(lock)
    }

    pub(in crate::commands) fn check(&mut self) -> Result<(), String> {
        let cmd = format!("flock -f {} -x -H -n", self.path);
        if self
            .control
            .one(&format!("cat /proc/{}/cmdline", self.pid))?
            != cmd
            || !has_descriptors(
                &self
                    .control
                    .command(&format!("cat /proc/{}/filedesc", self.pid))?,
                &self.tty,
                &self.path,
            )
        {
            return Err(LOST.into());
        }
        // A different holder of a replacement path must not vouch for our descriptor.
        let entries = self.control.command("fdentrys")?;
        let mut named = entries
            .iter()
            .map(|s| s.split_ascii_whitespace().collect::<Vec<_>>())
            .filter(|fields| fields.contains(&self.path.as_str()));
        if named.next().and_then(|fields| fields.get(1).copied()) != Some(self.path.as_str())
            || named.next().is_some()
        {
            return Err(LOST.into());
        }
        if self.control.one(&format!("{cmd} -t 1"))? != CONTENDED
            || self.control.one("echo $?")? != "255"
        {
            return Err(LOST.into());
        }
        Ok(())
    }

    pub(in crate::commands) fn release(mut self) -> Result<(), String> {
        if !self.owner.command("exit")?.is_empty() || self.owner.one("echo $?")? != "0" {
            return Err("未能确认 SylixOS 锁会话正常退出".into());
        }
        Ok(())
    }
}

fn has_descriptors(rows: &[String], tty: &str, path: &str) -> bool {
    let mut stdin = false;
    let mut file = false;
    for row in rows {
        let mut fields = row.split_ascii_whitespace();
        match (
            fields.next().and_then(|n| n.parse::<u32>().ok()),
            fields.next(),
            fields.next(),
        ) {
            (Some(0), Some(name), None) => stdin = name == tty,
            (Some(3..), Some(name), None) if name == path => file = true,
            _ => (),
        }
    }
    stdin && file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an isolated loopback SylixOS VM with a one-time challenge"]
    fn private_sylix_simulator_excludes_other_clients_until_release_or_disconnect() {
        let nonce = std::env::var("ARMORY_QA_SYLIX_CHALLENGE").unwrap();
        assert!(nonce.len() == 32 && nonce.bytes().all(|c| c.is_ascii_hexdigit()));
        let endpoint = Endpoint {
            host: "127.0.0.1".into(),
            telnet: std::env::var("ARMORY_QA_SYLIX_PORT")
                .unwrap()
                .parse()
                .unwrap(),
            user: std::env::var("ARMORY_QA_SYLIX_USER").unwrap(),
            password: std::env::var("ARMORY_QA_SYLIX_PASSWORD").unwrap(),
            ftp: 21,
            ssh: 22,
            transport: crate::commands::device_config::Transport::Ftp,
        };
        assert!(endpoint.telnet > 1024);
        let mut other = Control::connect(&endpoint).unwrap();
        let path = format!("/tmp/armory-qa-{nonce}");
        assert_eq!(other.one(&format!("cat {path}.id")).unwrap(), nonce);
        let contender = format!("flock -f {path} -x -H -n -t 1");
        for disconnect in [false, true] {
            let mut holder = PackageLock::acquire(&endpoint, &path, |_| {}).unwrap();
            assert_eq!(
                other.one(&format!("flock -f {path} -x -H -F -n")).unwrap(),
                CONTENDED
            );
            assert_eq!(other.one("echo $?").unwrap(), "255");
            holder.check().unwrap();
            if disconnect {
                drop(holder);
            } else {
                holder.release().unwrap();
            }
            assert_eq!(other.one(&contender).unwrap(), ACQUIRED);
            assert_eq!(other.one("echo $?").unwrap(), "0");
        }
        let alias = format!("{path}.link");
        let target = format!("armory-qa-{nonce}");
        other.make_package_link(&target, &alias).unwrap();
        assert!(other.make_package_link(&target, &alias).is_err());
        other.checked(&format!("rm {alias}")).unwrap();
        other.checked(&format!("rm {path}")).unwrap();
    }
}
