use super::*;
use crate::commands::InstalledPackage;
use serde_json::json;
use std::{collections::VecDeque, sync::Mutex};

struct Fixture(Mutex<VecDeque<(String, Value)>>);

impl Mirror for Fixture {
    async fn request<T: DeserializeOwned + Send>(
        &self,
        route: &str,
        query: &[(&str, &str)],
    ) -> Result<T, String> {
        let (expected, response) = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        let params = query
            .iter()
            .map(|(_, value)| *value)
            .collect::<Vec<_>>()
            .join("/");
        let actual = if params.is_empty() {
            route.into()
        } else {
            format!("{route}/{params}")
        };
        assert_eq!(expected, actual);
        serde_json::from_value(response).map_err(|e| e.to_string())
    }
}

fn response(route: &str, data: Value) -> (String, Value) {
    (route.into(), data)
}

fn dependencies(package: &str, version: &str, deps: &[Value]) -> (String, Value) {
    response(
        &format!("direct-dependencies/qa/{package}/{version}"),
        json!(deps),
    )
}

fn dep(name: &str, version: &str, range: &str) -> Value {
    json!({"namespace":"qa","name":name,"version":version,"versionRangeExpression":range})
}

fn installed(name: &str, version: &str) -> InstalledPackage {
    InstalledPackage {
        namespace: "qa".into(),
        name: name.into(),
        version: version.into(),
        description: None,
    }
}

async fn plan(
    installed: Vec<InstalledPackage>,
    calls: Vec<(String, Value)>,
) -> Result<Plan, String> {
    let mirror = Fixture(Mutex::new(calls.into()));
    let spec = Spec::parse("@qa/root@1.0.0").unwrap();
    let device = Snapshot {
        platform: "SylixOS".into(),
        arch: "ARM64_GENERIC".into(),
        release: "3.9.0".into(),
        installed,
    };
    let release = json!({"namespace":"qa","name":"root","versions":[{"version":"1.0.0","installable":true,"releases":[{"platform":"Generic","architecture":"noarch"}]}]});
    let result = build_from(&mirror, &spec, &device, &release).await;
    assert!(mirror.0.lock().unwrap().is_empty());
    result
}

#[tokio::test]
async fn exact_installed_edges_do_not_add_constraints_or_walk_installed_subtrees() {
    let plan = plan(
        vec![installed("shared", "1.0.0"), installed("root", "1.0.0")],
        vec![
            dependencies(
                "root",
                "1.0.0",
                &[dep("left", "1.0.0", "^1"), dep("right", "1.0.0", "^1")],
            ),
            dependencies(
                "left",
                "1.0.0",
                &[json!({"namespace":"qa", "name":"shared", "version":"1.0.0"})],
            ),
            dependencies("right", "1.0.0", &[dep("shared", "2.0.0", "^2")]),
            dependencies("shared", "2.0.0", &[]),
        ],
    )
    .await
    .unwrap();
    assert!(plan.already_installed);
    assert_eq!(
        plan.decision_order,
        ["@qa/left@1.0.0", "@qa/right@1.0.0", "@qa/shared@2.0.0"]
    );
    assert_eq!(
        plan.dependencies,
        ["@qa/shared@2.0.0", "@qa/right@1.0.0", "@qa/left@1.0.0"]
    );
    assert_eq!(
        plan.resolved["@qa/left@1.0.0"],
        BTreeSet::from(["@qa/shared@1.0.0".into()])
    );
    assert_eq!(
        plan.resolved["@qa/right@1.0.0"],
        BTreeSet::from(["@qa/shared@2.0.0".into()])
    );
    assert!(!plan.resolved.contains_key("@qa/shared@1.0.0"));
}

#[tokio::test]
async fn replacement_removes_only_old_direct_exclusive_dependencies() {
    let plan = plan(
        vec![],
        vec![
            dependencies(
                "root",
                "1.0.0",
                &[dep("left", "1.0.0", "^1"), dep("right", "1.0.0", "^1")],
            ),
            dependencies("left", "1.0.0", &[dep("library", "1.0.0", "^1")]),
            dependencies(
                "library",
                "1.0.0",
                &[dep("orphan", "1.0.0", "^1"), dep("common", "1.0.0", "^1")],
            ),
            dependencies("orphan", "1.0.0", &[dep("deep", "1.0.0", "^1")]),
            dependencies("deep", "1.0.0", &[]),
            dependencies("common", "1.0.0", &[]),
            dependencies(
                "right",
                "1.0.0",
                &[
                    dep("common", "1.0.0", "^1"),
                    dep("library", "2.0.0", "release-beta"),
                ],
            ),
            response(
                "packages/@qa/library/versions/t/release-beta",
                json!({"version":"1.7.0-rc.1"}),
            ),
            response("config", json!({"includePrerelease":true})),
            response("versions/@qa/library/p/SylixOS/a/ARM64_GENERIC", json!([])),
            response(
                "dependencies/qa/library/1.0.0",
                json!(["@qa/orphan@1.0.0", "@qa/deep@1.0.0", "@qa/common@1.0.0"]),
            ),
            dependencies("library", "1.7.0-rc.1", &[dep("fresh", "1.0.0", "^1")]),
            dependencies("fresh", "1.0.0", &[]),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        plan.decision_order,
        [
            "@qa/left@1.0.0",
            "@qa/deep@1.0.0",
            "@qa/common@1.0.0",
            "@qa/right@1.0.0",
            "@qa/library@1.7.0-rc.1",
            "@qa/fresh@1.0.0"
        ]
    );
    assert_eq!(
        plan.resolved["@qa/left@1.0.0"],
        BTreeSet::from(["@qa/library@1.7.0-rc.1".into()])
    );
    assert_eq!(
        plan.resolved["@qa/right@1.0.0"],
        BTreeSet::from(["@qa/library@1.7.0-rc.1".into(), "@qa/common@1.0.0".into()])
    );
    assert_eq!(
        plan.resolved["@qa/library@1.7.0-rc.1"],
        BTreeSet::from(["@qa/fresh@1.0.0".into()])
    );
    assert!(plan.resolved.contains_key("@qa/deep@1.0.0"));
}

#[tokio::test]
async fn different_server_versions_trigger_highest_combined_range_even_if_old_matches() {
    for (flag, expected) in [(true, "1.9.0-rc.1"), (false, "1.8.0")] {
        let plan = plan(
            vec![],
            vec![
                dependencies(
                    "root",
                    "1.0.0",
                    &[dep("lib", "1.1.0", "^1"), dep("right", "1.0.0", "^1")],
                ),
                dependencies("lib", "1.1.0", &[]),
                dependencies("right", "1.0.0", &[dep("lib", "1.4.0", ">=1.1 <2")]),
                response("config", json!({"includePrerelease":flag})),
                response(
                    "versions/@qa/lib/p/SylixOS/a/ARM64_GENERIC",
                    json!(["10.0.0", "1.9.0-rc.1", "1.8.0", "1.2.0"]),
                ),
                response("dependencies/qa/lib/1.1.0", json!([])),
                dependencies("lib", expected, &[]),
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            plan.decision_order,
            ["@qa/right@1.0.0".into(), format!("@qa/lib@{expected}")]
        );
    }
}

#[tokio::test]
async fn conflicting_tags_must_resolve_to_one_exact_version() {
    let error = plan(
        vec![],
        vec![
            dependencies(
                "root",
                "1.0.0",
                &[dep("lib", "1.0.0", "stable"), dep("right", "1.0.0", "^1")],
            ),
            dependencies("lib", "1.0.0", &[]),
            dependencies("right", "1.0.0", &[dep("lib", "2.0.0", "production")]),
            response(
                "packages/@qa/lib/versions/t/production",
                json!({"version":"2.0.0"}),
            ),
            response(
                "packages/@qa/lib/versions/t/stable",
                json!({"version":"1.0.0"}),
            ),
        ],
    )
    .await
    .err()
    .unwrap();
    assert!(error.contains("同一版本"));
}

#[tokio::test]
async fn equal_server_versions_keep_first_discovery_and_do_not_query_ranges_or_tags() {
    let plan = plan(
        vec![],
        vec![
            dependencies(
                "root",
                "1.0.0",
                &[dep("lib", "1.0.0", "stable"), dep("right", "1.0.0", "^1")],
            ),
            dependencies("lib", "1.0.0", &[]),
            dependencies("right", "1.0.0", &[dep("lib", "1.0.0", "^2")]),
        ],
    )
    .await
    .unwrap();
    assert_eq!(plan.decision_order, ["@qa/lib@1.0.0", "@qa/right@1.0.0"]);
    assert_eq!(plan.dependencies, ["@qa/right@1.0.0", "@qa/lib@1.0.0"]);
    assert_eq!(
        plan.resolved["@qa/right@1.0.0"],
        BTreeSet::from(["@qa/lib@1.0.0".into()])
    );
}
