use super::*;

#[test]
fn script_lines_keep_the_original_login_shell_parsing() {
    let line = "true && printf x > /opt/root-owned.conf";
    assert_eq!(
        hook_command(Access::Sudo, line, false),
        format!("sudo -n -p '' {line}")
    );
    assert_eq!(
        hook_command(Access::Sudo, line, true),
        format!("sudo -S -p '' {line}")
    );
    assert_eq!(hook_command(Access::Root, line, false), line);
    assert_eq!(hook_command(Access::Unprivileged, line, false), line);
    assert_eq!(
        hook_command(Access::Sudo, "sudo tar -x", false),
        "sudo -n -p '' tar -x"
    );
    assert_eq!(
        hook_command(Access::Unprivileged, "sudo tar -x", false),
        "tar -x"
    );
    assert_eq!(
        hook_command(Access::Root, "sudo tar -x", false),
        "sudo tar -x"
    );
    assert_eq!(
        hook_command(Access::Sudo, "  sudo tar -x", false),
        "sudo -n -p ''   sudo tar -x"
    );
    assert_eq!(shell_word("'$(id)"), "''\\''$(id)'");
}

#[test]
fn sudo_verification_receipt_must_match_the_channel_status() {
    for (output, status) in [
        (&b"sudo: command is not allowed\n"[..], 1),
        (&b"ARMORY_SUDO_VERIFY:0"[..], 0),
        (&b"ARMORY_SUDO_VERIFY:0\n"[..], 1),
        (&b"ARMORY_SUDO_VERIFY:0\ntrailing text\n"[..], 0),
    ] {
        assert_eq!(
            Reply {
                output: output.to_vec(),
                status
            }
            .receipt(VERIFY_EXIT),
            None
        );
    }
}

#[test]
#[ignore = "requires external command input; does not execute the command"]
fn show_wrapper_without_execution() {
    let line = "printf '%s' fixture > /fixture/never-executed";
    let command = hook_command(Access::Sudo, line, false);
    println!(
        "ARMORY_SUDO_INPUT {}",
        serde_json::json!({"command":command})
    );
}
