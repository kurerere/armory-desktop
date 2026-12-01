#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Node {
    Missing,
    Leaf,
    Directory,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Rejected(String),
    Unconfirmed(String),
}

impl From<crate::commands::device::ssh::files::FileFailure> for Failure {
    fn from(error: crate::commands::device::ssh::files::FileFailure) -> Self {
        use crate::commands::device::ssh::files::FileFailure;
        match error {
            FileFailure::Rejected(message) => Self::Rejected(message),
            FileFailure::Unconfirmed(message) => Self::Unconfirmed(message),
        }
    }
}

/// The adapter holds the device package lock. Renames may not overwrite a destination.
/// A transport error after a request was sent is Unconfirmed, not Rejected.
pub(super) trait Store {
    fn inspect(&mut self, path: &str) -> Result<Node, Failure>;
    fn rename_new(&mut self, from: &str, to: &str) -> Result<(), Failure>;
}

pub(super) struct StagedPath(String);

impl StagedPath {
    pub(super) fn new(path: String) -> Self {
        Self(path)
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

pub(super) fn rejected(reason: &str) -> Failure {
    Failure::Rejected(reason.into())
}

#[cfg(test)]
mod tests;
