//! Local pre-mutation claims. Preview and doctor do not open a journal.

use std::{fmt, str::FromStr};

/// An opaque random identifier. Never derive one from a command, prompt, or token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Id(u128);

impl Id {
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)?;
        Ok(Self(u128::from_be_bytes(bytes)))
    }
}

impl fmt::Display for Id {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{:032x}", self.0)
    }
}

#[derive(Debug)]
pub struct InvalidId;

impl FromStr for Id {
    type Err = InvalidId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() != 32 || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(InvalidId);
        }
        u128::from_str_radix(text, 16)
            .map(Self)
            .map_err(|_| InvalidId)
    }
}

/// Supply the same intent ID only when continuing the same approved operation.
#[derive(Clone, Copy)]
pub struct Claim {
    pub request_id: Id,
    pub intent_id: Id,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClaimStatus {
    /// This caller created the durable claim.
    Acquired,
    /// Another caller may have already submitted. Reconcile before doing anything else.
    Existing,
}

#[derive(Debug)]
pub enum ClaimError {
    Conflict,
    UnreadableClaim,
    Io(std::io::Error),
}

impl From<std::io::Error> for ClaimError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// A journal on a Unix local filesystem under a caller-controlled parent directory.
#[cfg(unix)]
pub struct Journal {
    root: std::path::PathBuf,
}

#[cfg(unix)]
impl Journal {
    /// Create or open a private directory. The caller must control its parent and all ancestors.
    pub fn open(path: &std::path::Path) -> Result<Self, ClaimError> {
        use std::fs::{self, DirBuilder, File};
        use std::io::ErrorKind;
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let root = std::path::absolute(path)?;
        let parent = root.parent().ok_or(ClaimError::UnreadableClaim)?;
        match DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let metadata = fs::symlink_metadata(&root)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(ClaimError::UnreadableClaim);
        }
        File::open(parent)?.sync_all()?;
        Ok(Self { root })
    }

    /// Claim before a mutation. An error never authorizes a submission.
    pub fn claim(&self, claim: Claim) -> Result<ClaimStatus, ClaimError> {
        use std::fs::File;
        use std::io::{ErrorKind, Write};

        let path = self.root.join(format!("{}.claim", claim.request_id));
        let record = format!("v1 {}\n", claim.intent_id);
        let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
        temp.write_all(record.as_bytes())?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&path) {
            Ok(_) => {
                File::open(&self.root)?.sync_all()?;
                Ok(ClaimStatus::Acquired)
            }
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
                existing(&path, &record)
            }
            Err(error) => Err(error.error.into()),
        }
    }
}

#[cfg(unix)]
fn existing(path: &std::path::Path, expected: &str) -> Result<ClaimStatus, ClaimError> {
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || metadata.permissions().mode() & 0o077 != 0
        || metadata.len() != expected.len() as u64
    {
        return Err(ClaimError::UnreadableClaim);
    }
    let mut actual = String::new();
    File::open(path)?
        .take(expected.len() as u64 + 1)
        .read_to_string(&mut actual)?;
    if actual == expected {
        return Ok(ClaimStatus::Existing);
    }
    match actual
        .strip_prefix("v1 ")
        .and_then(|line| line.strip_suffix('\n'))
    {
        Some(id) if id.parse::<Id>().is_ok() => Err(ClaimError::Conflict),
        _ => Err(ClaimError::UnreadableClaim),
    }
}
