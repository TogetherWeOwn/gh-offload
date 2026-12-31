use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use super::{Alias, Digest, Error, Name, Resolved, Scope, Selection, Selector};

const REVISION_LIMIT: usize = 2 * 1024 * 1024;

pub(super) struct Store {
    root: PathBuf,
}

impl Store {
    pub(super) fn locate() -> Result<Self, Error> {
        #[cfg(all(test, unix))]
        if let Some(base) = crate::github::transport::fixture::setup_home() {
            return Ok(Self {
                root: base.join("snapshots-v1"),
            });
        }
        let base = match std::env::var_os("GH_OFFLOAD_DATA_DIR") {
            Some(path) => PathBuf::from(path),
            None => directories::BaseDirs::new()
                .ok_or(Error::SnapshotStoreUnavailable)?
                .data_local_dir()
                .join("gh-offload"),
        };
        if !base.is_absolute() {
            return Err(Error::SnapshotStoreUnavailable);
        }
        Ok(Self {
            root: base.join("snapshots-v1"),
        })
    }

    pub(super) fn save(&self, alias: Alias, recipe: &Resolved) -> Result<Selection, Error> {
        let bytes = serde_json::to_vec(recipe).map_err(|_| Error::InvalidRecipe)?;
        if bytes.len() > REVISION_LIMIT {
            return Err(Error::RecipeTooLarge);
        }
        let digest = Digest::of(&bytes);
        let revisions = self.create_dir("revisions")?;
        let path = revisions.join(digest.hex());
        let file = stage(&revisions, &bytes)?;
        match file.persist_noclobber(&path) {
            Ok(_) => {}
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
                if read_private(&path, REVISION_LIMIT)?.as_deref() != Some(&bytes) {
                    return Err(Error::SnapshotStoreCorrupt);
                }
            }
            Err(_) => return Err(Error::SnapshotStoreUnavailable),
        }
        sync_dir(&revisions)?;

        let aliases = self.create_dir(&scope_dir(&alias.scope))?;
        let file = stage(&aliases, digest.0.as_bytes())?;
        publish_alias(file, &aliases.join(alias_filename(&alias.name)))
            .map_err(|_| Error::SnapshotStoreUnavailable)?;
        sync_dir(&aliases)?;
        Ok(Selection {
            alias: Some(alias),
            digest,
        })
    }

    pub(super) fn resolve(
        &self,
        selector: Selector,
        scope: Scope,
    ) -> Result<(Selection, Resolved), Error> {
        let selection = match selector {
            Selector::Revision(digest) => Selection {
                alias: None,
                digest,
            },
            Selector::Alias(name) => {
                let mut alias = Alias { name, scope };
                let digest = match self.read_alias(&alias)? {
                    Some(digest) => digest,
                    None if matches!(alias.scope, Scope::Repository { .. }) => {
                        alias.scope = Scope::Shared;
                        self.read_alias(&alias)?.ok_or(Error::SnapshotNotFound)?
                    }
                    None => return Err(Error::SnapshotNotFound),
                };
                Selection {
                    alias: Some(alias),
                    digest,
                }
            }
        };
        let missing = if selection.alias.is_some() {
            Error::SnapshotStoreCorrupt
        } else {
            Error::SnapshotNotFound
        };
        let revisions = self.read_dir("revisions")?.ok_or(missing)?;
        let bytes = read_private(&revisions.join(selection.digest.hex()), REVISION_LIMIT)?
            .ok_or(missing)?;
        if Digest::of(&bytes) != selection.digest {
            return Err(Error::SnapshotStoreCorrupt);
        }
        let recipe = serde_json::from_slice(&bytes).map_err(|_| Error::SnapshotStoreCorrupt)?;
        Ok((selection, recipe))
    }

    pub(super) fn list(&self, scope: &Scope) -> Result<Vec<Selection>, Error> {
        let mut entries = BTreeMap::new();
        self.collect(&Scope::Shared, &mut entries)?;
        if matches!(scope, Scope::Repository { .. }) {
            self.collect(scope, &mut entries)?;
        }
        Ok(entries.into_values().collect())
    }

    pub(super) fn remove(&self, alias: &Alias) -> Result<(), Error> {
        let dir = self
            .read_dir(&scope_dir(&alias.scope))?
            .ok_or(Error::SnapshotNotFound)?;
        fs::remove_file(dir.join(alias_filename(&alias.name))).map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                Error::SnapshotNotFound
            } else {
                Error::SnapshotStoreUnavailable
            }
        })?;
        sync_dir(&dir)
    }

    fn collect(&self, scope: &Scope, entries: &mut BTreeMap<Name, Selection>) -> Result<(), Error> {
        let Some(dir) = self.read_dir(&scope_dir(scope))? else {
            return Ok(());
        };
        for entry in fs::read_dir(dir).map_err(|_| Error::SnapshotStoreUnavailable)? {
            let path = entry.map_err(|_| Error::SnapshotStoreUnavailable)?.path();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix("alias-"))
                .and_then(|name| name.strip_suffix(".ref"))
                .and_then(|name| Name::parse(name).ok());
            if let Some(name) = name
                && let Some(digest) = read_pointer(&path)?
            {
                let alias = Alias {
                    name: name.clone(),
                    scope: scope.clone(),
                };
                entries.insert(
                    name,
                    Selection {
                        alias: Some(alias),
                        digest,
                    },
                );
            }
        }
        Ok(())
    }

    fn read_alias(&self, alias: &Alias) -> Result<Option<Digest>, Error> {
        match self.read_dir(&scope_dir(&alias.scope))? {
            Some(dir) => read_pointer(&dir.join(alias_filename(&alias.name))),
            None => Ok(None),
        }
    }

    fn create_dir(&self, subdir: &str) -> Result<PathBuf, Error> {
        fs::create_dir_all(self.root.parent().ok_or(Error::SnapshotStoreUnavailable)?)
            .map_err(|_| Error::SnapshotStoreUnavailable)?;
        ensure_private_dir(&self.root)?;
        let dir = self.root.join(subdir);
        ensure_private_dir(&dir)?;
        Ok(dir)
    }

    fn read_dir(&self, subdir: &str) -> Result<Option<PathBuf>, Error> {
        if !private_dir_exists(&self.root)? {
            return Ok(None);
        }
        let dir = self.root.join(subdir);
        Ok(private_dir_exists(&dir)?.then_some(dir))
    }
}

fn scope_dir(scope: &Scope) -> String {
    match scope {
        Scope::Shared => "shared".to_owned(),
        Scope::Repository { repo } => format!("repo-{}", Digest::of(repo.as_bytes()).hex()),
    }
}

fn alias_filename(name: &Name) -> String {
    format!("alias-{}.ref", name.0)
}

fn read_pointer(path: &Path) -> Result<Option<Digest>, Error> {
    read_private(path, 71)?
        .map(|bytes| {
            std::str::from_utf8(&bytes)
                .ok()
                .and_then(Digest::parse)
                .ok_or(Error::SnapshotStoreCorrupt)
        })
        .transpose()
}

fn stage(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, Error> {
    let store_error = |_| Error::SnapshotStoreUnavailable;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(store_error)?;
    file.write_all(bytes).map_err(store_error)?;
    file.as_file().sync_all().map_err(store_error)?;
    Ok(file)
}

#[cfg(unix)]
fn publish_alias(file: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    file.persist(path)?;
    Ok(())
}

#[cfg(windows)]
fn publish_alias(file: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    // Close the staged handle and clear FILE_ATTRIBUTE_TEMPORARY before renaming.
    let staged = file.into_temp_path().keep()?;
    // Rust's FileRenameInfoEx fallback can replace an alias while a reader holds it open.
    let result = fs::rename(&staged, path);
    if result.is_err() {
        let _ = fs::remove_file(staged);
    }
    result
}

fn read_private(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, Error> {
    let Some(metadata) = metadata(path)? else {
        return Ok(None);
    };
    if !metadata.is_file() || !private(&metadata) {
        return Err(Error::SnapshotStoreCorrupt);
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::SnapshotStoreUnavailable),
    };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::SnapshotStoreUnavailable)?;
    if bytes.len() > limit {
        return Err(Error::SnapshotStoreCorrupt);
    }
    Ok(Some(bytes))
}

fn metadata(path: &Path) -> Result<Option<Metadata>, Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::SnapshotStoreUnavailable),
    }
}

fn private_dir_exists(path: &Path) -> Result<bool, Error> {
    match metadata(path)? {
        None => Ok(false),
        Some(meta) if meta.is_dir() && private(&meta) => Ok(true),
        Some(_) => Err(Error::SnapshotStoreUnavailable),
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), Error> {
    match create_private_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(_) => return Err(Error::SnapshotStoreUnavailable),
    }
    if !private_dir_exists(path)? {
        return Err(Error::SnapshotStoreUnavailable);
    }
    sync_dir(path.parent().ok_or(Error::SnapshotStoreUnavailable)?)
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(windows)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;

    let parent = fs::canonicalize(path.parent().ok_or(ErrorKind::InvalidInput)?)?;
    let path: Vec<u16> = parent
        .join(path.file_name().ok_or(ErrorKind::InvalidInput)?)
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let acl: Vec<u16> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = ptr::null_mut();
    // Windows allocates the descriptor, which CreateDirectoryW borrows until it returns.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = if CreateDirectoryW(path.as_ptr(), &attributes) == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        LocalFree(descriptor);
        result
    }
}

#[cfg(unix)]
fn private(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o077 == 0
}

#[cfg(windows)]
fn private(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<(), Error> {
    File::open(dir)
        .and_then(|fd| fd.sync_all())
        .map_err(|_| Error::SnapshotStoreUnavailable)
}

#[cfg(windows)]
fn sync_dir(_dir: &Path) -> Result<(), Error> {
    Ok(())
}
