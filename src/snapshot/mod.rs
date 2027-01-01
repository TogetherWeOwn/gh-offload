#[cfg(unix)]
pub(crate) mod live;
mod recipe;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use recipe::{read as read_input, validate_path};
mod store;

use std::fmt::{self, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::request::Repository;

pub(crate) use recipe::{Platform, Resolved};
use store::Store;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Error {
    InvalidSnapshotName,
    InvalidSnapshotDigest,
    SnapshotApprovalRequired,
    #[cfg(unix)]
    UnsupportedLiveSnapshot,
    SnapshotNotFound,
    InvalidRecipe,
    UnsupportedRecipeVersion,
    InvalidRecipePin,
    ComponentPinMismatch,
    ComponentCycle,
    RecipeConflict,
    UnsafeRecipePath,
    RecipeInputUnreadable,
    RecipeTooLarge,
    SnapshotStoreUnavailable,
    SnapshotStoreCorrupt,
}

impl Error {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::InvalidSnapshotName => {
                "Use a lowercase snapshot name of up to 64 letters, digits, hyphens, or underscores, starting with a letter or digit."
            }
            Self::InvalidSnapshotDigest => {
                "Select an exact snapshot with sha256: followed by 64 lowercase hexadecimal digits."
            }
            Self::SnapshotApprovalRequired => {
                "Review snapshot show --json and approve publication and execution of that exact recipe with --approve-snapshot sha256:DIGEST."
            }
            #[cfg(unix)]
            Self::UnsupportedLiveSnapshot => {
                "Public runs require a linux/amd64 snapshot without services or agents. Use native setup or a digest-pinned container with python3."
            }
            Self::SnapshotNotFound => {
                "No snapshot matches that name or revision in the local store."
            }
            Self::InvalidRecipe => {
                "The recipe has invalid or unsupported fields or values. See the snapshot v1 schema."
            }
            Self::UnsupportedRecipeVersion => "This CLI supports snapshot recipe version 1.",
            Self::InvalidRecipePin => {
                "Use exact tool versions, image digests, and component SHA-256 pins."
            }
            Self::ComponentPinMismatch => "A component file differs from its declared SHA-256 pin.",
            Self::ComponentCycle => "The recipe includes a cycle of component files.",
            Self::RecipeConflict => "The recipe declares conflicting pins or definitions.",
            Self::UnsafeRecipePath => {
                "Use regular, single-link files and portable paths within the recipe root. Credential paths and links are refused."
            }
            Self::RecipeInputUnreadable => "Could not read the recipe or a declared input file.",
            Self::RecipeTooLarge => "The recipe exceeds the snapshot v1 size or component limit.",
            Self::SnapshotStoreUnavailable => "Could not access a private local snapshot store.",
            Self::SnapshotStoreCorrupt => {
                "A local snapshot record is unreadable or fails its integrity check."
            }
        }
    }

    pub(crate) fn infrastructure(self) -> bool {
        matches!(
            self,
            Self::SnapshotStoreUnavailable | Self::SnapshotStoreCorrupt
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct Digest(String);

impl TryFrom<String> for Digest {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text).ok_or("invalid snapshot digest")
    }
}

impl Digest {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix("sha256:")?;
        (hex.len() == 64 && hex.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| Self(text.to_owned()))
    }

    fn of(bytes: &[u8]) -> Self {
        let mut digest = String::with_capacity(71);
        digest.push_str("sha256:");
        for byte in Sha256::digest(bytes).iter() {
            write!(digest, "{byte:02x}").expect("writing to a String cannot fail");
        }
        Self(digest)
    }

    fn hex(&self) -> &str {
        &self.0[7..]
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(out)
    }
}

#[derive(Clone, Ord, PartialOrd, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub(crate) struct Name(String);

impl Name {
    pub(crate) fn parse(text: &str) -> Result<Self, Error> {
        if slug(text) {
            Ok(Self(text.to_owned()))
        } else {
            Err(Error::InvalidSnapshotName)
        }
    }
}

fn slug(text: &str) -> bool {
    let alphanumeric = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    text.len() <= 64
        && text.bytes().next().is_some_and(alphanumeric)
        && text
            .bytes()
            .all(|c| alphanumeric(c) || matches!(c, b'-' | b'_'))
}

pub(crate) enum Selector {
    Alias(Name),
    Revision(Digest),
}

impl Selector {
    pub(crate) fn parse(text: &str) -> Result<Self, Error> {
        if text.contains(':') {
            Digest::parse(text)
                .map(Self::Revision)
                .ok_or(Error::InvalidSnapshotDigest)
        } else {
            Name::parse(text).map(Self::Alias)
        }
    }
}

pub(crate) enum Operation {
    Create { name: Name, from: PathBuf },
    List,
    Show(Selector),
    Remove(Name),
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Scope {
    Shared,
    Repository { repo: String },
}

impl Scope {
    fn repository(repo: &Repository) -> Self {
        Self::Repository {
            repo: repo.as_str().to_ascii_lowercase(),
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shared => out.write_str("shared"),
            Self::Repository { repo } => out.write_str(repo),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Alias {
    name: Name,
    scope: Scope,
}

#[derive(Serialize)]
pub(crate) struct Selection {
    #[serde(flatten)]
    alias: Option<Alias>,
    pub(crate) digest: Digest,
}

impl fmt::Display for Alias {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} ({})", self.name.0, self.scope)
    }
}

impl fmt::Display for Selection {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(alias) = &self.alias {
            write!(out, "{alias} ")?;
        }
        self.digest.fmt(out)
    }
}

#[derive(Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub(crate) enum Report {
    Create {
        selection: Selection,
        recipe: Resolved,
    },
    List {
        entries: Vec<Selection>,
    },
    Show {
        selection: Selection,
        recipe: Resolved,
    },
    Remove {
        alias: Alias,
    },
    Preview {
        selection: Selection,
        platform: Platform,
        agent: Option<recipe::BlockedAgent>,
    },
}

impl Report {
    pub(crate) fn digest(&self) -> Option<&Digest> {
        match self {
            Self::Create { selection, .. }
            | Self::Show { selection, .. }
            | Self::Preview { selection, .. } => Some(&selection.digest),
            Self::List { .. } | Self::Remove { .. } => None,
        }
    }

    pub(crate) fn terminal(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        match self {
            Self::Create { selection, recipe } => {
                writeln!(out, "Saved snapshot {selection}")?;
                recipe.terminal(out)
            }
            Self::List { entries } if entries.is_empty() => {
                writeln!(out, "No local snapshot aliases.")
            }
            Self::List { entries } => {
                for selection in entries {
                    writeln!(out, "{selection}")?;
                }
                Ok(())
            }
            Self::Show { selection, recipe } => {
                writeln!(out, "Snapshot {selection}")?;
                recipe.terminal(out)
            }
            Self::Remove { alias } => writeln!(
                out,
                "Removed snapshot alias {alias}. Retained revisions are available by digest."
            ),
            Self::Preview {
                selection,
                platform,
                agent,
            } => {
                writeln!(out, "Selected local snapshot {selection} for {platform}")?;
                if let Some(agent) = agent {
                    agent.terminal(out)?;
                }
                Ok(())
            }
        }
    }
}

pub(crate) fn manage(operation: Operation, repo: Option<&Repository>) -> Result<Report, Error> {
    let scope = repo.map_or(Scope::Shared, Scope::repository);
    let store = Store::locate()?;
    match operation {
        Operation::Create { name, from } => {
            let recipe = recipe::resolve(&from)?;
            let selection = store.save(Alias { name, scope }, &recipe)?;
            Ok(Report::Create { selection, recipe })
        }
        Operation::List => Ok(Report::List {
            entries: store.list(&scope)?,
        }),
        Operation::Show(selector) => {
            let (selection, recipe) = store.resolve(selector, scope)?;
            Ok(Report::Show { selection, recipe })
        }
        Operation::Remove(name) => {
            let alias = Alias { name, scope };
            store.remove(&alias)?;
            Ok(Report::Remove { alias })
        }
    }
}

pub(crate) fn preview(selector: Selector, repo: &Repository) -> Result<Report, Error> {
    let (selection, recipe) = Store::locate()?.resolve(selector, Scope::repository(repo))?;
    Ok(Report::Preview {
        selection,
        platform: recipe.platform,
        agent: recipe.agent,
    })
}
