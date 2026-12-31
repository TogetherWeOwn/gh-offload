//! Local pre-mutation claims and run bindings.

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
        use std::fs::{DirBuilder, File};
        use std::io::ErrorKind;
        use std::os::unix::fs::DirBuilderExt;

        let root = std::path::absolute(path)?;
        let parent = root.parent().ok_or(ClaimError::UnreadableClaim)?;
        match DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let journal = Self::open_existing(&root)?.ok_or(ClaimError::UnreadableClaim)?;
        File::open(parent)?.sync_all()?;
        Ok(journal)
    }

    /// Open a private journal in a caller-controlled directory, if it exists.
    pub fn open_existing(path: &std::path::Path) -> Result<Option<Self>, ClaimError> {
        use std::fs;
        use std::io::ErrorKind;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let root = std::path::absolute(path)?;
        let metadata = match fs::symlink_metadata(&root) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_dir()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.permissions().mode() & 0o077 != 0
        {
            return Err(ClaimError::UnreadableClaim);
        }
        Ok(Some(Self { root }))
    }

    /// Claim before a mutation. An error never authorizes a submission.
    pub fn claim(&self, claim: Claim) -> Result<ClaimStatus, ClaimError> {
        let name = claim_name(claim.request_id);
        let record = format!("v1 {}\n", claim.intent_id);
        if self.publish(&name, record.as_bytes())? == ClaimStatus::Acquired {
            return Ok(ClaimStatus::Acquired);
        }
        let actual = self.read(&name)?.ok_or(ClaimError::UnreadableClaim)?;
        if actual == record.as_bytes() {
            return Ok(ClaimStatus::Existing);
        }
        match std::str::from_utf8(&actual)
            .ok()
            .and_then(|line| line.strip_prefix("v1 "))
            .and_then(|line| line.strip_suffix('\n'))
        {
            Some(id) if id.parse::<Id>().is_ok() => Err(ClaimError::Conflict),
            _ => Err(ClaimError::UnreadableClaim),
        }
    }

    pub(crate) fn publish(&self, name: &str, record: &[u8]) -> Result<ClaimStatus, ClaimError> {
        use std::fs::File;
        use std::io::{ErrorKind, Write};

        let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
        temp.write_all(record)?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(self.root.join(name)) {
            Ok(_) => {
                File::open(&self.root)?.sync_all()?;
                Ok(ClaimStatus::Acquired)
            }
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
                Ok(ClaimStatus::Existing)
            }
            Err(error) => Err(error.error.into()),
        }
    }

    pub(crate) fn read(&self, name: &str) -> Result<Option<Vec<u8>>, ClaimError> {
        use std::fs::{self, File};
        use std::io::{ErrorKind, Read};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        const MAX_RECORD_BYTES: u64 = 4096;
        let path = self.root.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let root = File::open(&self.root)?;
        let mut bytes = Vec::new();
        if !metadata.is_file()
            || metadata.uid() != root.metadata()?.uid()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.len() > MAX_RECORD_BYTES
        {
            return Err(ClaimError::UnreadableClaim);
        }
        File::open(path)?
            .take(MAX_RECORD_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != metadata.len() {
            return Err(ClaimError::UnreadableClaim);
        }
        root.sync_all()?;
        Ok(Some(bytes))
    }
}

#[cfg(unix)]
pub(crate) fn claim_name(request_id: Id) -> String {
    format!("{request_id}.claim")
}

#[cfg(unix)]
pub(crate) fn request_path() -> Result<std::path::PathBuf, ClaimError> {
    use std::{env, path::PathBuf};

    #[cfg(test)]
    if let Some(path) = crate::github::transport::fixture::journal_path() {
        return Ok(path);
    }

    let base = match env::var_os("GH_OFFLOAD_DATA_DIR") {
        Some(path) => PathBuf::from(path),
        None => directories::BaseDirs::new()
            .ok_or(ClaimError::UnreadableClaim)?
            .data_local_dir()
            .join("gh-offload"),
    };
    if !base.is_absolute() {
        return Err(ClaimError::UnreadableClaim);
    }
    Ok(base.join("journal-v1"))
}
