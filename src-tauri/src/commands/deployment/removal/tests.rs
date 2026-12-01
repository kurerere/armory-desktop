use super::*;
use serde_json::json;

fn package(raw: &str) -> InstalledPackage {
    let spec = exact_target(raw).unwrap();
    InstalledPackage {
        namespace: spec.namespace.into(),
        name: spec.name.into(),
        version: spec.version.unwrap().into(),
        description: None,
    }
}

#[test]
fn selection_is_exact_or_all_versions_in_snapshot_order() {
    let inventory = [
        package("@qa/tool@2.0.0"),
        package("@other/tool@1.0.0"),
        package("tool@1.0.0"),
        package("@qa/tool@1.0.0+desktop"),
        package("@qa/tool@1.0.0"),
        package("@qa/tool@2.0.0"),
    ];
    let run = |raw: &str| remove_targets(&target(raw).unwrap(), raw, &inventory, |_, _| Ok(()));
    let all = run("@qa/tool");
    assert_eq!(
        all.completed,
        ["@qa/tool@2.0.0", "@qa/tool@1.0.0+desktop", "@qa/tool@1.0.0"]
    );
    assert_eq!(all.stopped, None);
    assert_eq!(run("@qa/tool@1.0.0").completed, ["@qa/tool@1.0.0"]);
    assert_eq!(run("tool").completed, ["tool@1.0.0"]);
    assert_eq!(run("@global/tool").completed, ["tool@1.0.0"]);
}

#[test]
fn no_matching_installed_version_returns_without_attempting_any_scripts_or_query() {
    let raw = "@qa/tool@2.0.0";
    let outcome = remove_targets(
        &target(raw).unwrap(),
        raw,
        &[package("@qa/tool@1.0.0")],
        |_, _| panic!("should not visit any version"),
    );
    assert!(outcome.completed.is_empty());
    assert_eq!(
        outcome.stopped,
        Some(RemovalStop::NotInstalled {
            package: raw.into()
        })
    );
    assert!(target("@qa/../tool").is_err());
    assert!(target("@qa/tool@1.0.0;exit").is_err());
    assert!(target("@qa/tool@^1.0.0").is_err());
}

#[test]
fn direct_dependents_match_exact_triples_and_ignore_bad_rows() {
    let installed = [
        package("@qa/app@1.0.0"),
        package("@qa/app@2.0.0+desktop"),
        package("@other/app@1.0.0"),
        package("unscoped@1.0.0"),
        package("named@1.0.0"),
    ];
    let data = json!([
        null,
        {},
        {"name":"unscoped", "version":"1.0.0"},
        {"namespace":"", "name":"unscoped", "version":"1.0.0"},
        {"namespace":"global", "name":"named", "version":"1.0.0", "description":42},
        {"namespace":"qa", "name":"app", "version":"1.0.0"},
        {"namespace":"qa", "name":"app", "version":"1.0.0"},
        {"namespace":"qa", "name":"app", "version":"2.0.0"},
        {"namespace":"other", "name":"app", "version":"2.0.0"},
        {"namespace":"qa", "name":"app", "version":["1.0.0"]}
    ]);
    assert_eq!(
        intersection(&data, &installed),
        BTreeSet::from(["@qa/app@1.0.0".into(), "named@1.0.0".into()])
    );
    for not_array in [
        Value::Null,
        json!({"namespace":"qa", "name":"app", "version":"1.0.0"}),
    ] {
        assert!(intersection(&not_array, &installed).is_empty());
    }
}

#[test]
fn force_skips_the_query_and_default_distinguishes_service_failure() {
    let installed = [package("@qa/app@1.0.0")];
    let exact = "@qa/tool@1.0.0";
    let forced = RemovalOptions {
        force: true,
        ignore_scripts: false,
    };
    assert_eq!(
        check_dependents(forced, exact, &installed, || panic!("force must not query")),
        Ok(())
    );
    let default = RemovalOptions::default();
    assert_eq!(
        check_dependents(default, exact, &installed, || Err("请求失败".into())),
        Err(RemovalStop::DependencyCheckFailed {
            package: exact.into(),
            reason: "请求失败".into()
        })
    );
    assert_eq!(
        check_dependents(default, exact, &installed, || Ok(Value::Null)),
        Ok(())
    );
    assert_eq!(
        check_dependents(default, exact, &installed, || Ok(
            json!([{"namespace":"qa", "name":"app", "version":"1.0.0"}])
        )),
        Err(RemovalStop::Dependents {
            package: exact.into(),
            packages: BTreeSet::from(["@qa/app@1.0.0".into()])
        })
    );
}

#[test]
fn ignore_scripts_preserves_uninst_and_force_does_not_ignore_hooks() {
    let ignore = RemovalOptions {
        ignore_scripts: true,
        force: false,
    };
    let [pre, post] = optional_hooks(ignore, |_| -> Result<Option<&str>, Failure> {
        panic!("must not read ignored scripts")
    })
    .unwrap();
    assert_eq!(scripts(pre, post).collect::<Vec<_>>(), [Script::Required]);
    let forced = RemovalOptions {
        force: true,
        ignore_scripts: false,
    };
    let [pre, post] = optional_hooks(forced, |name| Ok(Some(name))).unwrap();
    assert_eq!(
        scripts(pre, post).collect::<Vec<_>>(),
        [
            Script::Before("prerm.sh"),
            Script::Required,
            Script::After("postrm.sh")
        ]
    );
}

#[test]
fn first_stop_preserves_completed_versions_and_never_visits_later_versions() {
    let raw = "@qa/tool";
    let inventory = ["@qa/tool@1.0.0", "@qa/tool@2.0.0", "@qa/tool@3.0.0"].map(package);
    let blockers = [
        RemovalStop::MissingScript {
            package: "@qa/tool@2.0.0".into(),
        },
        RemovalStop::Dependents {
            package: "@qa/tool@2.0.0".into(),
            packages: BTreeSet::from(["@qa/app@1.0.0".into()]),
        },
        RemovalStop::Rejected {
            package: "@qa/tool@2.0.0".into(),
            reason: "已取消设备脚本执行".into(),
        },
        RemovalStop::Unconfirmed {
            package: "@qa/tool@2.0.0".into(),
            reason: "未收到回执".into(),
        },
    ];
    for blocker in blockers {
        let expected = serde_json::to_value(&blocker).unwrap();
        let mut blocker = Some(blocker);
        let outcome = remove_targets(
            &target(raw).unwrap(),
            raw,
            &inventory,
            |_, exact| match exact {
                "@qa/tool@1.0.0" => Ok(()),
                "@qa/tool@2.0.0" => Err(blocker.take().unwrap()),
                _ => panic!("unexpected next version: {exact}"),
            },
        );
        assert_eq!(
            serde_json::to_value(outcome).unwrap(),
            json!({
                "completed": ["@qa/tool@1.0.0"],
                "stopped": expected,
            })
        );
    }
}
