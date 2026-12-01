use super::{
    fingerprint::Fingerprint,
    lease::Lease,
    ownership::Record,
    store::{Files, PlanDirectory},
    transaction::{Failure, Node, Store},
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) trait InspectFiles: Store {
    fn inspect_for_plan(&mut self, path: &str, _dir: &mut PlanDirectory) -> Result<Node, Failure> {
        self.inspect(path)
    }
    fn matches(&mut self, path: &str, expected: &Fingerprint) -> Result<bool, Failure>;
}

impl InspectFiles for Lease {
    fn inspect_for_plan(&mut self, path: &str, dir: &mut PlanDirectory) -> Result<Node, Failure> {
        dir.inspect(&mut Files(&mut self.connection), path)
    }
    fn matches(&mut self, path: &str, expected: &Fingerprint) -> Result<bool, Failure> {
        Files(&mut self.connection).matches_fingerprint(path, expected)
    }
}

#[derive(Default)]
struct Claims<'a> {
    previous: Vec<&'a Record>,
    remaining: bool,
    incoming: Option<&'a Record>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action<'a> {
    Publish { writer: String, backup: bool },
    Remove(&'a Fingerprint),
    LeaveShared,
    Retain,
    Absent,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct FilePlan<'a> {
    pub paths: BTreeMap<&'a str, Action<'a>>,
    overwrite: Vec<&'a str>,
}

impl<'a> Claims<'a> {
    fn exclusively_owned_by(&self, writer: &Record) -> bool {
        !self.remaining
            && matches!(self.previous.as_slice(), [old] if old.mismatched_identity.is_none()
                && old.namespace == writer.namespace && old.name == writer.name)
    }

    fn dropped(&self, store: &mut impl InspectFiles, path: &str) -> Result<Action<'a>, Failure> {
        if self.remaining {
            return Ok(Action::LeaveShared);
        }
        Ok(match store.inspect(path)? {
            Node::Missing => Action::Absent,
            Node::Directory => Action::Retain,
            Node::Leaf => {
                let fp = self.previous.first().and_then(|r| r.fingerprints.get(path));
                match fp {
                    Some(fp)
                        if self.previous.iter().all(|r| {
                            r.mismatched_identity.is_none() && r.fingerprints.get(path) == Some(fp)
                        }) && store.matches(path, fp)? =>
                    {
                        Action::Remove(fp)
                    }
                    _ => Action::Retain,
                }
            }
        })
    }
}

impl<'a> FilePlan<'a> {
    #[cfg(test)]
    pub(super) fn build(
        store: &mut impl InspectFiles,
        before: &'a [Record],
        changes: &[(Option<&'a Record>, Option<&'a Record>)],
    ) -> Result<Self, Failure> {
        Self::build_impl(store, before, changes, false, |_, _| {})
    }

    pub(super) fn for_install(
        store: &mut impl InspectFiles,
        before: &'a [Record],
        changes: &[(Option<&'a Record>, Option<&'a Record>)],
        ownership_incomplete: bool,
        progress: impl FnMut(usize, usize),
    ) -> Result<Self, Failure> {
        let mut plan = Self::build_impl(store, before, changes, true, progress)?;
        if ownership_incomplete {
            plan.overwrite = plan
                .paths
                .iter()
                .filter_map(|(&path, action)| {
                    matches!(action, Action::Publish { backup: true, .. }).then_some(path)
                })
                .collect();
        }
        Ok(plan)
    }

    fn build_impl(
        store: &mut impl InspectFiles,
        before: &'a [Record],
        changes: &[(Option<&'a Record>, Option<&'a Record>)],
        retain_obsolete: bool,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Self, Failure> {
        let mut claims = BTreeMap::<&str, Claims>::new();
        let mut leaving = BTreeSet::new();
        for &(old, new) in changes {
            if let Some(old) = old {
                leaving.insert(old.spec());
                for path in &old.files {
                    claims.entry(path).or_default();
                }
            }
            if let Some(new) = new {
                for path in &new.files {
                    if let Some(first) = claims.entry(path).or_default().incoming.replace(new) {
                        return Err(Failure::Rejected(format!(
                            "安装计划中的 {} 和 {} 同时发布文件 {path}，未修改设备",
                            first.spec(),
                            new.spec()
                        )));
                    }
                }
            }
        }
        for owner in before {
            let remains = !leaving.contains(&owner.spec());
            for path in &owner.files {
                if let Some(c) = claims.get_mut(path.as_str()) {
                    c.previous.push(owner);
                    c.remaining |= remains;
                }
            }
        }
        let mut plan = Self::default();
        let mut dir = PlanDirectory::default();
        let total = claims.len();
        for (completed, (path, c)) in claims.into_iter().enumerate() {
            progress(completed, total);
            let action = if let Some(writer) = c.incoming {
                if !writer.fingerprints.contains_key(path) {
                    return Err(Failure::Rejected(format!("安装载荷缺少文件指纹：{path}")));
                }
                let backup = match store.inspect_for_plan(path, &mut dir)? {
                    Node::Directory => {
                        return Err(Failure::Rejected(format!(
                            "目标路径是目录，不能用文件覆盖：{path}"
                        )))
                    }
                    Node::Leaf => true,
                    Node::Missing => false,
                };
                if backup && !c.exclusively_owned_by(writer) {
                    plan.overwrite.push(path);
                }
                Action::Publish {
                    writer: writer.spec(),
                    backup,
                }
            } else if retain_obsolete {
                if store.inspect_for_plan(path, &mut dir)? == Node::Missing {
                    Action::Absent
                } else {
                    Action::Retain
                }
            } else {
                c.dropped(store, path)?
            };
            plan.paths.insert(path, action);
        }
        progress(total, total);
        Ok(plan)
    }

    pub(super) fn overwrite_paths(&self) -> Vec<String> {
        self.overwrite.iter().map(|&p| p.to_owned()).collect()
    }

    #[cfg(test)]
    pub(super) fn protect_from_hooks(&self, has_hooks: bool) -> Result<(), Failure> {
        if has_hooks
            && self
                .paths
                .values()
                .any(|a| matches!(a, Action::LeaveShared | Action::Retain))
        {
            return Err(Failure::Rejected(
                "本次操作含共享或需保留的文件，无法保证生命周期脚本不会修改它们，未执行部署".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn retained(&self) -> Vec<String> {
        self.paths
            .iter()
            .filter(|(_, action)| matches!(action, Action::Retain))
            .map(|(p, _)| (*p).to_owned())
            .collect()
    }
}
