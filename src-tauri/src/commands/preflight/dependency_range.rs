use semver::{BuildMetadata, Prerelease, Version};
use std::cmp::Ordering;

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

pub(in crate::commands) fn version(value: &str) -> Option<Version> {
    if value.len() > 256 {
        return None;
    }
    let value = value.trim();
    let v = Version::parse(value.strip_prefix('v').unwrap_or(value)).ok()?;
    ([v.major, v.minor, v.patch].into_iter().max()? <= MAX_SAFE_INTEGER).then_some(v)
}

#[derive(Clone, Copy)]
enum Op {
    Eq,
    Ge,
    Gt,
    Le,
    Lt,
    Tilde,
    Caret,
}

struct Partial {
    core: [u64; 3],
    width: usize,
    pre: Prerelease,
}

impl Partial {
    fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let (text, build) = match text.split_once('+') {
            Some((_, "")) => return None,
            Some(pair) => pair,
            None => (text, ""),
        };
        let (core, pre) = text.split_once('-').unwrap_or((text, ""));
        let mut parts = core.split('.');
        let mut result = Self {
            core: [0; 3],
            width: 0,
            pre: Prerelease::new(pre).ok()?,
        };
        for (i, part) in parts.by_ref().take(3).enumerate() {
            if matches!(part, "*" | "x" | "X") {
                continue;
            }
            if !part.bytes().all(|b| b.is_ascii_digit())
                || (part.len() > 1 && part.starts_with('0'))
            {
                return None;
            }
            let n = part
                .parse::<u64>()
                .ok()
                .filter(|n| *n <= MAX_SAFE_INTEGER)?;
            if result.width == i {
                result.core[i] = n;
                result.width += 1;
            }
        }
        if parts.next().is_some()
            || (text.contains('-') && pre.is_empty())
            || (!pre.is_empty() && core.split('.').count() != 3)
            || BuildMetadata::new(build).is_err()
        {
            return None;
        }
        Some(result)
    }

    fn lower(&self, with_zero: bool) -> Version {
        let [major, minor, patch] = self.core;
        let mut v = Version::new(major, minor, patch);
        if self.width == 3 && !self.pre.is_empty() {
            v.pre = self.pre.clone();
        } else if with_zero {
            v.pre = zero();
        }
        v
    }

    fn next(&self, index: usize, with_zero: bool) -> Option<Version> {
        let mut core = self.core;
        core[index] += 1;
        if core[index] > MAX_SAFE_INTEGER {
            return None;
        }
        core[index + 1..].fill(0);
        let [major, minor, patch] = core;
        let mut v = Version::new(major, minor, patch);
        if with_zero {
            v.pre = zero();
        }
        Some(v)
    }
}

fn zero() -> Prerelease {
    Prerelease::new("0").expect("valid SemVer prerelease")
}

type Comparator = (Op, Version);

fn append(set: &mut Vec<Comparator>, op: Op, value: Partial, include_pre: bool) -> Option<()> {
    use Op::*;
    // npm expands shorthand ranges differently when includePrerelease is enabled.
    let width = value.width;
    if width == 0 {
        if matches!(op, Lt | Gt) {
            let mut none = Version::new(0, 0, 0);
            none.pre = zero();
            set.push((Lt, none));
        }
        return Some(());
    }
    match op {
        Tilde => {
            set.push((Ge, value.lower(false)));
            set.push((Lt, value.next(usize::from(width > 1), true)?));
        }
        Caret => {
            let upper = (0..width)
                .find(|&i| value.core[i] != 0)
                .unwrap_or(width - 1);
            set.push((
                Ge,
                value.lower(include_pre && (width < 3 || value.core[0] == 0)),
            ));
            set.push((Lt, value.next(upper, true)?));
        }
        _ if width == 3 => set.push((op, value.lower(false))),
        Eq => {
            set.push((Ge, value.lower(include_pre)));
            set.push((Lt, value.next(width - 1, true)?));
        }
        Ge => set.push((Ge, value.lower(include_pre))),
        Gt => set.push((Ge, value.next(width - 1, include_pre)?)),
        Lt => set.push((Lt, value.lower(true))),
        Le => set.push((Lt, value.next(width - 1, true)?)),
    }
    Some(())
}

fn clause(raw: &str, include_pre: bool) -> Option<Vec<Comparator>> {
    use Op::*;
    let parts: Vec<_> = raw.split_whitespace().collect();
    let mut set = Vec::new();
    if let [lower, "-", upper] = parts.as_slice() {
        let from = Partial::parse(lower)?;
        let to = Partial::parse(upper)?;
        if from.width > 0 {
            set.push((Ge, from.lower(include_pre)));
        }
        match to.width {
            0 => (),
            3 if !include_pre || !to.pre.is_empty() => set.push((Le, to.lower(false))),
            n => set.push((Lt, to.next(n - 1, true)?)),
        }
    } else {
        let mut parts = parts.into_iter();
        while let Some(term) = parts.next() {
            let (op, value) = [
                (">=", Ge),
                ("<=", Le),
                ("~>", Tilde),
                (">", Gt),
                ("<", Lt),
                ("=", Eq),
                ("~", Tilde),
                ("^", Caret),
            ]
            .into_iter()
            .find_map(|(prefix, op)| term.strip_prefix(prefix).map(|part| (op, part)))
            .unwrap_or((Eq, term));
            let value = if value.is_empty() {
                parts.next()?
            } else {
                value
            };
            append(&mut set, op, Partial::parse(value)?, include_pre)?;
        }
    }
    set.retain(|(op, v)| {
        !(matches!(op, Ge)
            && (v.major, v.minor, v.patch) == (0, 0, 0)
            && if include_pre {
                v.pre.as_str() == "0"
            } else {
                v.pre.is_empty()
            })
    });
    Some(set)
}

// Keep each comparator: collapsing bounds loses npm's prerelease anchors.
pub(in crate::commands) struct Range {
    alternatives: Vec<Vec<Comparator>>,
    include_pre: bool,
}

impl Range {
    pub(in crate::commands) fn parse(raw: &str, include_pre: bool) -> Option<Self> {
        let mut alternatives = raw
            .split("||")
            .map(|set| clause(set, include_pre))
            .collect::<Option<Vec<_>>>()?;
        if alternatives.iter().any(Vec::is_empty) {
            alternatives = vec![Vec::new()];
        }
        Some(Self {
            alternatives,
            include_pre,
        })
    }

    pub(in crate::commands) fn satisfies(&self, version: &Version) -> bool {
        self.alternatives.iter().any(|set| {
            set.iter().all(|(op, bound)| {
                let cmp = version.cmp_precedence(bound);
                match op {
                    Op::Eq => cmp == Ordering::Equal,
                    Op::Ge => !cmp.is_lt(),
                    Op::Gt => cmp.is_gt(),
                    Op::Le => !cmp.is_gt(),
                    Op::Lt => cmp.is_lt(),
                    Op::Tilde | Op::Caret => unreachable!(),
                }
            }) && (self.include_pre
                || version.pre.is_empty()
                || set.iter().any(|(_, bound)| {
                    !bound.pre.is_empty()
                        && (bound.major, bound.minor, bound.patch)
                            == (version.major, version.minor, version.patch)
                }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_range_and_prerelease_cases() {
        for (expression, candidate, without_prerelease, with_prerelease) in [
            ("^1.2.3", "1.3.0-beta.1", false, true),
            ("^1.2.3", "1.2.3-beta.1", false, false),
            ("^0.2.3", "0.2.3-beta.1", false, true),
            ("^1.2.3-rc.1", "1.2.3-rc.2", true, true),
            ("^1.2.3-rc.1", "2.0.0-rc.1", false, false),
            ("^1.2.3-rc.1 >=1.2.3-rc.2", "1.2.3-rc.2", true, true),
            ("1.2 - 2.3", "2.3.4", true, true),
            (">= 1 <= 2.3", "2.3.4", true, true),
            ("1.2.3+original", "1.2.3+changed", true, true),
            ("^2 || ^4 ^4", "2.5.0", true, true),
            (">2 <2", "3.0.0", false, false),
        ] {
            let candidate = version(candidate).unwrap();
            for (include, expected) in [(false, without_prerelease), (true, with_prerelease)] {
                assert_eq!(
                    Range::parse(expression, include)
                        .unwrap()
                        .satisfies(&candidate),
                    expected,
                    "{expression}, {candidate}, includePrerelease={include}"
                );
            }
        }
        for tag in ["stable", "release-beta", "1.2.3 stable", "01.2.3", "1.2.3+"] {
            assert!(Range::parse(tag, false).is_none(), "{tag}");
        }
    }
}
