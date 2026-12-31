use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, MetadataExt as _},
};
use rustix::fs::{RenameFlags, renameat_with};
use tempfile::TempDir;

use super::{Failure, FileSpec, copy_checked};

pub(super) struct Destination {
    directory: Dir,
    parent: PathBuf,
    name: OsString,
}

pub(super) struct Stage {
    temporary: TempDir,
    files: PathBuf,
}

impl Destination {
    pub(super) fn open(path: &Path) -> Result<Self, Failure> {
        let Some(Component::Normal(name)) = path.components().next_back() else {
            return Err(Failure::OutputDestinationUnavailable);
        };
        let name = name.to_owned();
        let parent = path.parent().ok_or(Failure::OutputDestinationUnavailable)?;
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let parent = parent.canonicalize().map_err(local_error)?;
        let directory = Dir::open_ambient_dir(&parent, ambient_authority()).map_err(local_error)?;
        Ok(Self {
            directory,
            parent,
            name,
        })
    }

    pub(super) fn exists(&self) -> Result<bool, Failure> {
        match self.directory.symlink_metadata(&self.name) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(local_error(error)),
        }
    }

    pub(super) fn stage(&self) -> Result<Stage, Failure> {
        let temporary = tempfile::Builder::new()
            .prefix(".gh-offload-fetch-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(&self.parent)
            .map_err(local_error)?;
        let files = temporary.path().join("files");
        DirBuilder::new()
            .mode(0o700)
            .create(&files)
            .map_err(local_error)?;
        Ok(Stage { temporary, files })
    }

    pub(super) fn publish(&self, stage: &Stage) -> Result<bool, Failure> {
        let staging = Dir::open_ambient_dir(stage.temporary.path(), ambient_authority())
            .map_err(local_error)?;
        match renameat_with(
            &staging,
            "files",
            &self.directory,
            &self.name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {
                self.sync()?;
                Ok(true)
            }
            Err(rustix::io::Errno::EXIST) => Ok(false),
            Err(_) => Err(Failure::OutputDestinationUnavailable),
        }
    }

    pub(super) fn verify(
        &self,
        expected: &[FileSpec],
        budget: &dyn Fn() -> Result<Duration, Failure>,
    ) -> Result<(), Failure> {
        let directory = self
            .directory
            .open_dir_nofollow(&self.name)
            .map_err(occupied)?;
        let before = directory.dir_metadata().map_err(occupied)?;
        verify_tree(&directory, "", expected, budget, &|dir, name, file| {
            verify_file(dir, name, file, budget)
        })?;
        let current = self
            .directory
            .symlink_metadata(&self.name)
            .map_err(occupied)?;
        if !current.is_dir() || current.ino() != before.ino() || current.dev() != before.dev() {
            return Err(Failure::OutputDestinationOccupied);
        }
        self.sync()
    }

    fn sync(&self) -> Result<(), Failure> {
        self.directory
            .open(".")
            .and_then(|parent| parent.sync_all())
            .map_err(local_error)
    }
}

impl Stage {
    pub(super) fn archive(&self) -> Result<File, Failure> {
        tempfile::tempfile_in(self.temporary.path()).map_err(local_error)
    }

    pub(super) fn files(&self) -> &Path {
        &self.files
    }

    pub(super) fn verify_layout(
        &self,
        expected: &[FileSpec],
        budget: &dyn Fn() -> Result<Duration, Failure>,
    ) -> Result<(), Failure> {
        let directory =
            Dir::open_ambient_dir(&self.files, ambient_authority()).map_err(local_error)?;
        verify_tree(&directory, "", expected, budget, &|dir, name, _| {
            let metadata = dir.symlink_metadata(name).map_err(occupied)?;
            if metadata.is_file() {
                Ok(())
            } else {
                Err(Failure::OutputDestinationOccupied)
            }
        })
        .map_err(|error| match error {
            Failure::OutputDestinationOccupied => Failure::InvalidOutputArtifact,
            other => other,
        })
    }
}

pub(super) fn stage_file(
    root: &Path,
    file: &FileSpec,
    reader: impl Read,
    budget: &dyn Fn() -> Result<Duration, Failure>,
) -> Result<(), Failure> {
    let path = root.join(&file.path);
    let parent = path.parent().ok_or(Failure::InvalidOutputArtifact)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(local_error)?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(local_error)?;
    copy_checked(
        reader,
        &mut target,
        file,
        budget,
        Failure::InvalidOutputArtifact,
    )?;
    target.sync_all().map_err(local_error)?;
    for directory in parent.ancestors() {
        File::open(directory)
            .and_then(|dir| dir.sync_all())
            .map_err(local_error)?;
        if directory == root {
            break;
        }
    }
    Ok(())
}

fn verify_tree(
    directory: &Dir,
    prefix: &str,
    files: &[FileSpec],
    budget: &dyn Fn() -> Result<Duration, Failure>,
    file_check: &impl Fn(&Dir, &str, &FileSpec) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let changed = Failure::OutputDestinationOccupied;
    let before = directory.dir_metadata().map_err(occupied)?;
    let mut children = BTreeMap::new();
    for file in files {
        if let Some(path) = file.path.strip_prefix(prefix) {
            if let Some((head, _)) = path.split_once('/') {
                children.insert(head, None);
            } else {
                children.insert(path, Some(file));
            }
        }
    }
    for entry in directory.entries().map_err(occupied)? {
        budget()?;
        let name = entry.map_err(occupied)?.file_name();
        let text = name.to_str().ok_or(changed)?;
        match children.remove(text).ok_or(changed)? {
            Some(file) => file_check(directory, text, file)?,
            None => {
                let child = directory.open_dir_nofollow(&name).map_err(occupied)?;
                verify_tree(
                    &child,
                    &format!("{prefix}{text}/"),
                    files,
                    budget,
                    file_check,
                )?;
            }
        }
    }
    let after = directory.dir_metadata().map_err(occupied)?;
    if !children.is_empty()
        || (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
    {
        return Err(changed);
    }
    Ok(())
}

fn verify_file(
    directory: &Dir,
    name: &str,
    file: &FileSpec,
    budget: &dyn Fn() -> Result<Duration, Failure>,
) -> Result<(), Failure> {
    let changed = Failure::OutputDestinationOccupied;
    if !directory
        .symlink_metadata(name)
        .map_err(occupied)?
        .is_file()
    {
        return Err(changed);
    }
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let source = directory
        .open_with(name, &options)
        .map_err(occupied)?
        .into_std();
    let before = source.metadata().map_err(occupied)?;
    if !before.is_file()
        || before.nlink() != 1
        || before.mode() & 0o111 != 0
        || before.len() != file.size_bytes
    {
        return Err(changed);
    }
    copy_checked(&source, io::sink(), file, budget, changed)?;
    let after = source.metadata().map_err(occupied)?;
    let current = directory.symlink_metadata(name).map_err(occupied)?;
    if before.ctime() != after.ctime()
        || before.ctime_nsec() != after.ctime_nsec()
        || current.ino() != before.ino()
        || current.dev() != before.dev()
    {
        return Err(changed);
    }
    Ok(())
}

pub(super) fn local_error(_: io::Error) -> Failure {
    Failure::OutputDestinationUnavailable
}

fn occupied(_: io::Error) -> Failure {
    Failure::OutputDestinationOccupied
}
