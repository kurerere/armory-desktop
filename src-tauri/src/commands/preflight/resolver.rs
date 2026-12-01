use super::{choose_online_release, dependency_range, name, Plan, Snapshot, Spec};
use crate::commands::{catalog, installed_specs, ConfiguredRepo};
use indexmap::IndexMap;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    future::Future,
};

const TAG_ENCODING: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Edge {
    namespace: String,
    name: String,
    version: String,
    version_range_expression: Option<String>,
}

impl Edge {
    fn id(&self) -> Result<String, String> {
        let id = format!("{}@{}", name(&self.namespace, &self.name), self.version);
        let parsed = Spec::parse(&id)?;
        if parsed.name != self.name
            || parsed.namespace != self.namespace
            || parsed.version != Some(&self.version)
            || dependency_range::version(&self.version).is_none()
        {
            return Err("镜像返回了无效的依赖记录".into());
        }
        Ok(id)
    }
}

trait Mirror: Sync {
    fn request<T: DeserializeOwned + Send>(
        &self,
        route: &str,
        params: &[(&str, &str)],
    ) -> impl Future<Output = Result<T, String>> + Send;
}

impl Mirror for ConfiguredRepo {
    async fn request<T: DeserializeOwned + Send>(
        &self,
        route: &str,
        params: &[(&str, &str)],
    ) -> Result<T, String> {
        catalog::fetch(catalog::get(self, route, params).await?).await
    }
}

#[derive(Default)]
struct Node {
    parents: IndexMap<String, String>,
    installed: BTreeSet<String>,
}

struct Resolver<'a, M> {
    mirror: &'a M,
    device: &'a Snapshot,
    root: String,
    installed: HashSet<String>,
    nodes: IndexMap<String, Node>,
    include_pre: Option<bool>,
    traversals: usize,
}

impl<M: Mirror> Resolver<'_, M> {
    async fn direct(&mut self, parent: &str) -> Result<Vec<Edge>, String> {
        self.traversals += 1;
        if self.traversals > 1024 {
            return Err("依赖版本无法收敛".into());
        }
        let spec = Spec::parse(parent)?;
        self.mirror
            .request(
                "direct-dependencies",
                &[
                    ("namespace", spec.namespace),
                    ("name", spec.name),
                    ("version", spec.version.ok_or("未选择精确版本")?),
                ],
            )
            .await
    }

    async fn include_pre(&mut self) -> Result<bool, String> {
        if let Some(include) = self.include_pre {
            return Ok(include);
        }
        let config: Value = self.mirror.request("config", &[]).await?;
        let include = config["includePrerelease"].as_bool().unwrap_or(false);
        self.include_pre = Some(include);
        Ok(include)
    }

    async fn conflict<'a>(
        &mut self,
        edge: &Edge,
        requirements: impl Iterator<Item = &'a str> + Send,
    ) -> Result<String, String> {
        let (ranges, tags): (Vec<_>, Vec<_>) = requirements
            .partition(|expression| dependency_range::Range::parse(expression, false).is_some());
        let mut tagged = None;
        for tag in tags {
            if matches!(tag, "." | "..") {
                return Err(format!("无效的依赖标签：{tag}"));
            }
            let encoded = utf8_percent_encode(tag, TAG_ENCODING);
            let route = format!(
                "packages/@{}/{}/versions/t/{encoded}",
                edge.namespace, edge.name
            );
            let data: Value = self.mirror.request(&route, &[]).await?;
            let version = data["version"]
                .as_str()
                .filter(|v| dependency_range::version(v).is_some())
                .ok_or_else(|| format!("依赖标签未解析到精确版本：{tag}"))?;
            if tagged.as_deref().is_some_and(|found| found != version) {
                return Err("依赖标签未指向同一版本".into());
            }
            tagged = Some(version.to_owned());
        }
        if ranges.is_empty() {
            return tagged.ok_or_else(|| "缺少依赖版本约束".into());
        }
        let include = self.include_pre().await?;
        let route = format!(
            "versions/@{}/{}/p/{}/a/{}",
            edge.namespace, edge.name, self.device.platform, self.device.arch
        );
        let versions: Vec<String> = self.mirror.request(&route, &[]).await?;
        let range = dependency_range::Range::parse(&ranges.join(" "), include)
            .ok_or("无法解释合并后的依赖版本约束")?;
        if let Some(v) = tagged {
            return if dependency_range::version(&v).is_some_and(|v| range.satisfies(&v)) {
                Ok(v)
            } else {
                Err("标签指向的版本不满足依赖范围".into())
            };
        }
        let mut best = None::<(semver::Version, String)>;
        for candidate in versions {
            if let Some(v) = dependency_range::version(&candidate) {
                if range.satisfies(&v)
                    && best
                        .as_ref()
                        .is_none_or(|(prev, _)| v.cmp_precedence(prev).is_gt())
                {
                    best = Some((v, candidate));
                }
            }
        }
        best.map(|(_, candidate)| candidate)
            .ok_or_else(|| "找不到同时满足所有依赖约束的版本".into())
    }

    async fn visit(&mut self, parent: &str, direct: Vec<Edge>) -> Result<(), String> {
        let mut pending = vec![(parent.to_owned(), direct.into_iter())];
        while let Some((parent, direct)) = pending.last_mut() {
            let parent = parent.as_str();
            let Some(edge) = direct.next().filter(|_| self.nodes.contains_key(parent)) else {
                pending.pop();
                continue;
            };
            let original = edge.id()?;
            if self.installed.contains(&original) {
                self.nodes[parent].installed.insert(original);
                continue;
            }
            let expression = edge
                .version_range_expression
                .as_deref()
                .filter(|expr| !expr.is_empty())
                .ok_or_else(|| format!("镜像缺少依赖约束：{parent} → {original}"))?;
            if let Some(node) = self.nodes.get_mut(&original) {
                node.parents
                    .entry(parent.into())
                    .or_insert_with(|| expression.into());
                continue;
            }
            let package = name(&edge.namespace, &edge.name);
            let old = self
                .nodes
                .keys()
                .find(|id| {
                    id.rsplit_once('@')
                        .is_some_and(|(existing, _)| existing == package)
                })
                .cloned();
            let next = if let Some(old) = old {
                let prior = self.nodes[&old]
                    .parents
                    .values()
                    .cloned()
                    .collect::<Vec<_>>();
                let requirements =
                    std::iter::once(expression).chain(prior.iter().map(String::as_str));
                let v = self.conflict(&edge, requirements).await?;
                let next = format!("{package}@{v}");
                self.nodes[&old]
                    .parents
                    .entry(parent.into())
                    .or_insert_with(|| expression.into());
                if next == old {
                    continue;
                }
                if old == self.root {
                    return Err("依赖要求与所选精确版本冲突".into());
                }
                let node = self.nodes.shift_remove(&old).expect("collected dependency");
                self.nodes.insert(
                    next.clone(),
                    Node {
                        parents: node.parents,
                        installed: BTreeSet::new(),
                    },
                );
                let previous = Spec::parse(&old)?;
                let descendants: Vec<String> = self
                    .mirror
                    .request(
                        "dependencies",
                        &[
                            ("namespace", previous.namespace),
                            ("name", previous.name),
                            ("version", previous.version.ok_or("旧依赖版本缺失")?),
                        ],
                    )
                    .await?;
                for id in descendants {
                    if self.nodes.get(&id).is_some_and(|node| {
                        node.parents.len() == 1 && node.parents.contains_key(&old)
                    }) {
                        self.nodes.shift_remove(&id);
                    }
                }
                next
            } else {
                if self.nodes.len() >= 256 {
                    return Err("依赖数量超出预检限制".into());
                }
                self.nodes.insert(
                    original.clone(),
                    Node {
                        parents: IndexMap::from([(parent.into(), expression.into())]),
                        installed: BTreeSet::new(),
                    },
                );
                original
            };
            if self.nodes.contains_key(&next) {
                let direct = self.direct(&next).await?;
                pending.push((next, direct.into_iter()));
            }
        }
        Ok(())
    }

    fn finish(self) -> Plan {
        let decision_order: Vec<_> = self.nodes.keys().skip(1).cloned().collect();
        let mut resolved = self
            .nodes
            .iter()
            .map(|(id, node)| (id.clone(), node.installed.clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        for (id, node) in self.nodes {
            for parent in node.parents.into_keys() {
                if let Some(parent) = resolved.get_mut(&parent) {
                    parent.insert(id.clone());
                }
            }
        }
        Plan {
            already_installed: self.installed.contains(&self.root),
            dependencies: decision_order.iter().rev().cloned().collect(),
            decision_order,
            resolved,
            online_releases: Default::default(),
        }
    }
}

pub(super) async fn build(
    mirror: &ConfiguredRepo,
    spec: &Spec<'_>,
    device: &Snapshot,
    release: &Value,
) -> Result<Plan, String> {
    build_from(mirror, spec, device, release).await
}

async fn build_from(
    mirror: &impl Mirror,
    spec: &Spec<'_>,
    device: &Snapshot,
    release: &Value,
) -> Result<Plan, String> {
    let pv = spec.exact(release)?;
    let selected = choose_online_release(pv, device)?;
    let root = format!(
        "{}@{}",
        name(spec.namespace, spec.name),
        spec.version.ok_or("预检需要精确版本")?
    );
    let mut resolver = Resolver {
        mirror,
        device,
        root: root.clone(),
        installed: installed_specs(&device.installed),
        nodes: IndexMap::from([(root.clone(), Node::default())]),
        include_pre: None,
        traversals: 0,
    };
    let direct = resolver.direct(&root).await?;
    resolver.visit(&root, direct).await?;
    let mut plan = resolver.finish();
    plan.online_releases.insert(root, selected);
    Ok(plan)
}

#[cfg(test)]
mod tests;
