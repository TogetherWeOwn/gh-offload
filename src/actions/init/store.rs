use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::submission::Reviewed;
use crate::request::{CommitSha, GitHubId};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Claim {
    pub(super) review: Reviewed,
    pub(super) marker: String,
}

pub(super) struct Store {
    root: PathBuf,
    key: GitHubId,
}

impl Store {
    pub(super) fn new(home: &Path, key: GitHubId) -> Self {
        Self {
            root: home.join(".gh-offload-setup-v1"),
            key,
        }
    }

    pub(super) fn load(&self) -> io::Result<Option<Claim>> {
        self.read("claim")?
            .map(|bytes| {
                let claim: Claim = serde_json::from_slice(&bytes).map_err(invalid)?;
                claim
                    .marker
                    .parse::<crate::journal::Id>()
                    .map_err(invalid)?;
                Ok(claim)
            })
            .transpose()
    }

    pub(super) fn claim(&self, claim: &Claim) -> io::Result<bool> {
        self.publish("claim", &serde_json::to_vec(claim).map_err(invalid)?)
    }

    pub(super) fn save_head(&self, head: &CommitSha) -> io::Result<()> {
        self.publish("head", head.as_str().as_bytes())?
            .then_some(())
            .ok_or_else(|| invalid(()))
    }

    pub(super) fn load_head(&self) -> io::Result<Option<CommitSha>> {
        self.read("head")?
            .map(|bytes| {
                std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(CommitSha::parse)
                    .ok_or_else(|| invalid(()))
            })
            .transpose()
    }

    pub(super) fn drifted(&self) -> io::Result<bool> {
        Ok(self.read("drift")?.is_some())
    }

    pub(super) fn mark_drift(&self) -> io::Result<()> {
        self.publish("drift", b"v1").map(|_| ())
    }

    fn path(&self, suffix: &str) -> PathBuf {
        self.root.join(format!("{}.{suffix}", self.key))
    }

    fn read(&self, suffix: &str) -> io::Result<Option<Vec<u8>>> {
        let path = self.path(suffix);
        let meta = match fs::symlink_metadata(&self.root) {
            Ok(meta) if meta.is_dir() && private(&meta) => fs::symlink_metadata(&path),
            Ok(_) => return Err(invalid(())),
            Err(error) => Err(error),
        };
        match meta {
            Ok(meta) if meta.is_file() && private(&meta) && meta.len() <= 4096 => {
                let mut bytes = Vec::new();
                File::open(path)?.take(4097).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != meta.len() {
                    return Err(invalid(()));
                }
                Ok(Some(bytes))
            }
            Ok(_) => Err(invalid(())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    #[cfg(unix)]
    fn publish(&self, suffix: &str, bytes: &[u8]) -> io::Result<bool> {
        use std::io::Write;
        use std::os::unix::fs::DirBuilderExt;

        match fs::DirBuilder::new().mode(0o700).create(&self.root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let meta = fs::symlink_metadata(&self.root)?;
        if !meta.is_dir() || !private(&meta) {
            return Err(invalid(()));
        }
        File::open(self.root.parent().ok_or_else(|| invalid(()))?)?.sync_all()?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(self.path(suffix)) {
            Ok(_) => {
                File::open(&self.root)?.sync_all()?;
                Ok(true)
            }
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error.error),
        }
    }

    #[cfg(not(unix))]
    fn publish(&self, _suffix: &str, _bytes: &[u8]) -> io::Result<bool> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

#[cfg(unix)]
fn private(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn private(_metadata: &fs::Metadata) -> bool {
    false
}

fn invalid(_: impl Sized) -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}
