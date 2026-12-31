use std::ffi::OsString;
use std::fmt;
use std::num::NonZeroU64;

use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct GitHubId(NonZeroU64);

impl GitHubId {
    pub(crate) fn new(value: u64) -> Option<Self> {
        NonZeroU64::new(value).map(Self)
    }

    pub(crate) fn nonzero(self) -> NonZeroU64 {
        self.0
    }
}

impl fmt::Display for GitHubId {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(out)
    }
}

#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct Repository(String);

#[derive(Debug)]
pub(crate) enum RepositoryError {
    UnsupportedHost,
    InvalidName,
}

impl Repository {
    pub(crate) fn parse(text: &str) -> Result<Self, RepositoryError> {
        if text.contains("://") || text.contains([':', '@']) || text.matches('/').count() > 1 {
            return Err(RepositoryError::UnsupportedHost);
        }
        let (owner, project) = text.split_once('/').ok_or(RepositoryError::InvalidName)?;
        let valid_owner = (1..=39).contains(&owner.len())
            && !owner.starts_with('-')
            && !owner.ends_with('-')
            && owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-');
        let valid_project = (1..=100).contains(&project.len())
            && !matches!(project, "." | "..")
            && project
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'));
        if valid_owner && valid_project {
            Ok(Self(text.to_owned()))
        } else {
            Err(RepositoryError::InvalidName)
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn matches(&self, other: &str) -> bool {
        self.0.eq_ignore_ascii_case(other)
    }
}

#[derive(PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct CommitSha(String);

impl CommitSha {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        (text.len() == 40 && text.bytes().all(|c| c.is_ascii_hexdigit()))
            .then(|| Self(text.to_ascii_lowercase()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn matches(&self, other: &str) -> bool {
        self.0.eq_ignore_ascii_case(other)
    }
}

pub(crate) struct Target {
    pub(crate) repo: Repository,
    pub(crate) sha: Option<CommitSha>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Visibility {
    Public,
    Private,
    Internal,
}

impl fmt::Display for Visibility {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Internal => "internal",
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Provider {
    Codex,
    ClaudeCode,
    Antigravity,
}

impl Provider {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "codex" => Some(Self::Codex),
            "claude-code" => Some(Self::ClaudeCode),
            "antigravity" => Some(Self::Antigravity),
            _ => None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct CommandSummary {
    executable: &'static str,
    argument_count: usize,
}

pub(crate) struct Argv(Vec<OsString>);

impl Argv {
    pub(crate) fn new(args: Vec<OsString>) -> Option<Self> {
        args.first()
            .filter(|executable| !executable.is_empty())
            .map(|_| ())?;
        Some(Self(args))
    }

    pub(crate) fn summary(&self) -> CommandSummary {
        CommandSummary {
            executable: "redacted",
            argument_count: self.0.len() - 1,
        }
    }

    #[cfg(unix)]
    pub(crate) fn into_utf8(self) -> Option<Vec<String>> {
        self.0
            .into_iter()
            .map(|arg| arg.into_string().ok())
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Publication {
    Protected,
    PublicAcknowledged,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadMode {
    Online,
    Offline,
}

pub(crate) enum Operation {
    Doctor(Option<Target>),
    Run {
        repo: Repository,
        sha: CommitSha,
        argv: Argv,
        publication: Publication,
        snapshot: Option<crate::snapshot::Selector>,
        public_outputs: Option<crate::actions::PublicOutputs>,
    },
    Agent {
        target: Target,
        provider: Provider,
        publication: Publication,
    },
}

pub(crate) struct Request {
    pub(crate) mode: ReadMode,
    pub(crate) operation: Operation,
}

impl Provider {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
        }
    }
}

impl CommandSummary {
    pub(crate) fn argument_count(&self) -> usize {
        self.argument_count
    }
}
