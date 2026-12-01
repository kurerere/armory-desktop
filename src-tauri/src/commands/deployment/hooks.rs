use super::{lease::Lease, store::Files, transaction::Failure};
use crate::commands::{
    device::{
        ssh::{shell_word, HookFailure, Hooks},
        telnet::Control,
        Connection,
    },
    device_config::Endpoint,
};
use std::time::Duration;

const SCRIPT_LIMIT: u64 = 256 * 1024;
const LINE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Hook {
    package: String,
    script: &'static str,
    body: String,
}

impl Hook {
    pub(super) fn read(
        files: &mut Files<'_>,
        dir: &str,
        name: &'static str,
        package: String,
    ) -> Result<Option<Self>, Failure> {
        let invalid = |why| Failure::Rejected(format!("{package} {name}：{why}"));
        let bytes = files
            .read_regular(dir, name, SCRIPT_LIMIT)
            .map_err(|_| invalid("无法读取可确认归属的脚本文件"))?;
        let body = script_body(bytes);
        Ok(body.map(|body| Hook {
            package,
            script: name,
            body,
        }))
    }
}

fn script_body(bytes: Vec<u8>) -> Option<String> {
    let body = String::from_utf8_lossy(&bytes).into_owned();
    (!blank(&body)).then_some(body)
}

fn blank(text: &str) -> bool {
    text.trim_matches(script_whitespace).is_empty()
}

fn script_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

#[cfg(test)]
mod input_tests;

fn commands(body: &str) -> impl Iterator<Item = (usize, &str)> {
    body.split('\n')
        .enumerate()
        .filter(|(_, line)| !blank(line))
}

pub(super) enum Runner<'a> {
    Linux(Hooks<'a>),
    Sylix(Control),
}

impl<'a> Runner<'a> {
    pub(super) fn open(lease: &Lease, endpoint: &'a Endpoint) -> Result<Self, Failure> {
        match &lease.connection {
            Connection::Linux(ssh, _) => Hooks::open(ssh, &endpoint.password, LINE_TIMEOUT)
                .map(Self::Linux)
                .map_err(|reason| Failure::Rejected(reason.into())),
            Connection::Sylix(_) => {
                let control = Control::connect(endpoint).map_err(Failure::Rejected)?;
                control
                    .hook_timeout(LINE_TIMEOUT)
                    .map_err(Failure::Rejected)?;
                Ok(Self::Sylix(control))
            }
        }
    }

    pub(super) fn uninstall_script(
        &mut self,
        lease: &mut Lease,
        package: String,
        dir: &str,
    ) -> Result<bool, Failure> {
        let path = format!("{dir}/uninst.sh");
        let body = match self {
            Self::Linux(_) => format!("sh {}", shell_word(&path)),
            Self::Sylix(_) => format!("shfile {path}"),
        };
        self.run(
            lease,
            &[Hook {
                package,
                script: "uninst.sh",
                body,
            }],
        )
    }

    pub(super) fn run(&mut self, lease: &mut Lease, hooks: &[Hook]) -> Result<bool, Failure> {
        if hooks.is_empty() {
            return Ok(false);
        }
        let mut ran = false;
        for hook in hooks {
            for (index, line) in commands(&hook.body) {
                let context = || format!("{} {} 第 {} 行", hook.package, hook.script, index + 1);
                let status = match (&mut *self, &lease.connection) {
                    (Self::Linux(hooks), Connection::Linux(ssh, _)) => hooks.line(ssh, line),
                    (Self::Sylix(control), Connection::Sylix(_)) => control
                        .script_line(line, LINE_TIMEOUT)
                        .map_err(|_| HookFailure::NoReceipt),
                    _ => return Err(Failure::Unconfirmed("脚本执行期间设备协议已变化".into())),
                };
                match status {
                    Ok(0) => ran = true,
                    Ok(code) => {
                        return Err(Failure::Unconfirmed(format!(
                            "{} 返回状态 {code}，脚本副作用未核实",
                            context()
                        )))
                    }
                    Err(HookFailure::NotStarted) if !ran => {
                        return Err(Failure::Rejected(format!("{} 未能打开执行通道", context())))
                    }
                    Err(HookFailure::NotStarted | HookFailure::NoReceipt) => {
                        return Err(Failure::Unconfirmed(format!(
                            "{} 未收到完整执行回执，未重试",
                            context()
                        )))
                    }
                }
            }
        }
        Ok(ran)
    }
}

#[cfg(test)]
mod text_tests {
    use super::{commands, script_body};

    #[test]
    fn script_text_is_decoded_leniently_and_kept_verbatim() {
        let body = script_body(
            b"\xef\xbb\xbfecho bom\r\n# GBK \xd6\xd0\xce\xc4\n\x01echo control\n".to_vec(),
        )
        .unwrap();
        let lines: Vec<_> = commands(&body).map(|(_, line)| line).collect();
        assert_eq!(
            lines,
            [
                "\u{feff}echo bom\r",
                "# GBK \u{fffd}\u{fffd}\u{fffd}\u{fffd}",
                "\u{1}echo control",
            ]
        );
        assert_eq!(
            script_body(b"\x00left\x01right\n".to_vec()).unwrap(),
            "\u{0}left\u{1}right\n"
        );
    }

    #[test]
    fn long_lines_and_control_characters_are_not_rejected() {
        let long = format!("\u{1}{}\n", "x".repeat(5000));
        let Some(body) = script_body(long.clone().into_bytes()) else {
            panic!("script rejected");
        };
        assert_eq!(body, long);
        assert_eq!(commands(&body).count(), 1);
    }

    #[test]
    fn only_ecmascript_whitespace_lines_are_skipped() {
        assert_eq!(script_body(b"\xef\xbb\xbf\n".to_vec()), None);
        let body = script_body(b"\xc2\x85echo next-line\n".to_vec()).unwrap();
        assert_eq!(
            commands(&body).collect::<Vec<_>>(),
            [(0, "\u{85}echo next-line")]
        );
    }
}
