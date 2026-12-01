use super::*;
use crate::commands::catalog::tests::{mirror, ok};
use serde_json::json;

fn reply(status: i32, output: &str) -> Result<(i32, Vec<String>), String> {
    Ok((status, output.lines().map(str::to_owned).collect()))
}

#[test]
fn install_and_uninstall_probe_the_reference_tools_in_order() {
    assert_eq!(
        required(Operation::Install)
            .iter()
            .map(|t| t.name())
            .collect::<Vec<_>>(),
        ["uname", "flock", "tar"]
    );
    assert_eq!(
        required(Operation::Uninstall)
            .iter()
            .map(|t| t.name())
            .collect::<Vec<_>>(),
        ["flock"]
    );
    let mut commands = Vec::new();
    assert_eq!(
        probe(Tool::Tar, true, |command| {
            commands.push(command);
            match command {
                "tar -v" => reply(1, "unsupported argument"),
                "tar --version" => reply(0, "bsdtar 3.7.7+build.1 - libarchive 3.7.7"),
                _ => panic!("unexpected probe {command}"),
            }
        }),
        Ok(Ok(()))
    );
    assert_eq!(commands, ["tar -v", "tar --version", "tar --version"]);
}

#[test]
fn tar_minimum_applies_only_after_presence_and_not_to_an_explicit_tar_target() {
    for (version, ready) in [
        ("3.7.6", false),
        ("3.7.7-sylixos.1", false),
        ("3.7.7", true),
        ("3.7.7+build.2", true),
    ] {
        let checked = probe(Tool::Tar, true, |command| match command {
            "tar -v" => reply(0, "available"),
            "tar --version" => reply(0, &format!("bsdtar {version} - libarchive 99.0.0")),
            _ => unreachable!(),
        })
        .unwrap();
        assert_eq!(checked.is_ok(), ready, "{version}");
        if !ready {
            assert_eq!(
                checked,
                Err(ToolNeed::TooOld {
                    detected: version.into(),
                    minimum: "3.7.7".into()
                })
            );
        }
    }
    assert_eq!(
        probe(Tool::Tar, false, |command| {
            assert_eq!(command, "tar -v");
            reply(0, "bsdtar 3.7.6")
        }),
        Ok(Ok(()))
    );
}

#[test]
fn unconfirmed_or_malformed_tar_replies_do_not_mean_tool_is_missing() {
    for (status, output) in [(0, "tar has no version"), (0, ""), (1, "error")] {
        let result = probe(Tool::Tar, true, |command| match command {
            "tar -v" => reply(0, "available"),
            _ => reply(status, output),
        });
        assert!(result.unwrap_err().contains("无法从 tar --version 核验"));
    }
    assert!(!available(Tool::Flock, |_| Err("未能确认退出状态".into())));
    assert!(!available(Tool::Flock, |command| match command {
        "flock -v" => Err("设备 Telnet 未应答".into()),
        "flock --version" => reply(127, "command not found"),
        _ => unreachable!(),
    }));
    assert!(available(Tool::Flock, |command| match command {
        "flock -v" => Err("设备 Telnet 未应答".into()),
        "flock --version" => reply(0, "flock from util-linux 2.39"),
        _ => unreachable!(),
    }));
    assert_eq!(
        probe(Tool::Flock, true, |command| match command {
            "flock -v" => reply(0, ""),
            "flock --version" => reply(1, "command not found"),
            _ => unreachable!(),
        }),
        Ok(Err(ToolNeed::Unavailable))
    );
}

#[tokio::test]
async fn reads_only_the_selected_mirror_config_without_cookie_and_uses_latest() {
    let (url, server) = mirror(vec![ok(json!({
        "ecmpBaseURL": "https://login.invalid/fixture",
        "unamePackageName": "@fixture/tool-uname",
        "flockPackageName": "tool-flock",
        "tarPackageName": "@fixture/tool-tar@old-tag",
    }))]);
    let repo = ConfiguredRepo {
        alias: None,
        url: format!("{url}/fixture"),
        token: Some("fixture-mirror-token".into()),
        original_token: Some("fixture-provider-token".into()),
    };
    let config = fetch_config(&repo).await.unwrap();
    assert_eq!(
        configured_spec(Tool::Uname, Some(&config)),
        Ok("@fixture/tool-uname@latest".into())
    );
    assert_eq!(
        configured_spec(Tool::Flock, Some(&config)),
        Ok("tool-flock@latest".into())
    );
    assert_eq!(
        configured_spec(Tool::Tar, Some(&config)),
        Ok("@fixture/tool-tar@latest".into())
    );
    let [request]: [String; 1] = server.join().unwrap().try_into().unwrap();
    assert!(request.starts_with("GET /fixture/v1/config HTTP/"));
    assert!(request.to_ascii_lowercase().contains("terminal: clt"));
    assert!(!request.contains("fixture-mirror-token"));
    assert!(!request.contains("fixture-provider-token"));
}

#[tokio::test]
async fn tool_configuration_requires_nonempty_account_service_metadata() {
    for document in [
        json!({"flockPackageName": "@qa/flock"}),
        json!({"ecmpBaseURL": "   "}),
        json!({"ecmpBaseURL": true}),
    ] {
        let (url, requests) = mirror(vec![ok(document)]);
        let repo = ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        };
        let error = fetch_config(&repo).await.unwrap_err();
        assert!(error.contains("ecmpBaseURL"), "{error}");
        assert_eq!(requests.join().unwrap().len(), 1);
    }
}

#[test]
fn missing_mapping_does_not_replace_online_configuration_with_builtin_names() {
    assert!(configured_spec(Tool::Flock, Some(&json!({})))
        .unwrap_err()
        .contains("flockPackageName"));
    assert!(configured_spec(
        Tool::Flock,
        Some(&json!({"flockPackageName":"@bad/../../tool"}))
    )
    .is_err());
    assert_eq!(
        configured_spec(Tool::Flock, None),
        Ok("@sylixos-middleware/flock@latest".into())
    );
}
