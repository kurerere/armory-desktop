use super::*;

struct Dialogue {
    from_ssh: io::Cursor<Vec<u8>>,
    to_ssh: Vec<u8>,
}

impl Dialogue {
    fn new(reply: &[u8]) -> Self {
        Self {
            from_ssh: io::Cursor::new(reply.to_vec()),
            to_ssh: Vec::new(),
        }
    }
}

impl Read for Dialogue {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.from_ssh.read(out)
    }
}

impl Write for Dialogue {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.to_ssh.extend_from_slice(input);
        Ok(input.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn password_only_goes_to_sudo_prompt_and_write_waits_for_root_ready() {
    let mut challenged = Dialogue::new(b"policy banner\nARMORY_SUDO_AUTH:ARMORY_SUDO_READY\n");
    handshake(&mut challenged, "fixture secret").unwrap();
    assert_eq!(challenged.to_ssh, b"fixture secret\narmory-go\n");

    let mut passwordless = Dialogue::new(b"ARMORY_SUDO_READY\n");
    handshake(&mut passwordless, "fixture secret").unwrap();
    assert_eq!(passwordless.to_ssh, ACK);

    let mut denied = Dialogue::new(b"sudo: not authorized\n");
    assert!(matches!(
        handshake(&mut denied, "fixture secret"),
        Err(FileFailure::Rejected(_))
    ));
    assert!(denied.to_ssh.is_empty());

    let mut wrong_secret = Dialogue::new(b"ARMORY_SUDO_AUTH:Sorry, try again.\nARMORY_SUDO_AUTH:");
    assert!(matches!(
        handshake(&mut wrong_secret, "fixture secret"),
        Err(FileFailure::Rejected(_))
    ));
    assert_eq!(wrong_secret.to_ssh, b"fixture secret\n");
}

#[test]
fn files_report_the_exit_code_only_after_a_complete_matching_receipt() {
    assert_eq!(
        receipt(b"binary\x00\nARMORY_SUDO_RESULT:125\n", 125),
        Some((b"binary\x00".as_slice(), 125))
    );
    assert!(receipt(b"\nARMORY_SUDO_RESULT:0", 0).is_none());
    assert!(receipt(b"\nARMORY_SUDO_RESULT:0\n", 1).is_none());
    assert!(receipt(b"", 0).is_none());
}

#[test]
fn privileged_directory_keeps_file_mode_and_distinguishes_symlinks_and_special_nodes() {
    let entries = directory_entries(
        concat!(
            "regular name\0f\0",
            "12\0",
            "601\0",
            "1700000000.01\0\0",
            "alias\0l\0",
            "10\0",
            "777\0",
            "1700000000.01\0",
            "../target\0",
            "socket\0s\0",
            "0\0",
            "777\0",
            "1700000000.01\0\0",
            "dir\0d\0",
            "0\0",
            "700\0",
            "1700000000.01\0\0"
        )
        .as_bytes(),
    )
    .unwrap();
    assert!(entries[0].leaf && entries[0].regular && entries[0].mode == Some(0o601));
    assert_eq!(entries[0].name, "regular name");
    assert_eq!(entries[1].link_target.as_deref(), Some("../target"));
    assert!(entries[1].leaf && !entries[1].regular && !entries[1].directory);
    assert!(!entries[2].leaf && !entries[2].directory);
    assert!(entries[3].directory && !entries[3].leaf);
    assert!(directory_entries(b"unterminated\x00f\x001").is_err());
}

#[test]
fn privileged_commands_quote_the_path_and_allow_symlinked_parents() {
    for path in [
        "/etc/../other",
        "relative",
        "/double//separator",
        "/a\ncommand",
        "/a/",
    ] {
        assert!(checked_path(path, false).is_err());
    }
    assert!(checked_path("/", false).is_err());
    let (guard, leaf) = checked_path("/opt/not a 'shell'/file", false).unwrap();
    assert!(guard.contains("[ -d '/opt' ]"));
    assert!(guard.contains("[ -d '/opt/not a '\\''shell'\\''' ]"));
    assert!(!guard.contains("[ ! -L"));
    assert_eq!(leaf, "'/opt/not a '\\''shell'\\''/file'");
}
