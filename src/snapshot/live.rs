use crate::request::Repository;

use super::{Digest, Error, Resolved, Scope, Selector, Store};

pub(crate) fn resolve(
    repo: &Repository,
    selector: Selector,
    approval: &Digest,
) -> Result<Vec<String>, Error> {
    let (selection, recipe) = Store::locate()?.resolve(selector, Scope::repository(repo))?;
    if &selection.digest != approval {
        return Err(Error::SnapshotApprovalRequired);
    }
    bootstrap(&recipe, approval)
}

fn bootstrap(recipe: &Resolved, digest: &Digest) -> Result<Vec<String>, Error> {
    let runtime = recipe.validate_live()?;
    // Send exactly the canonical bytes reviewed locally. No alias, local paths
    // to the store, file bodies or caller environment cross this boundary.
    let json = serde_json::to_string(recipe).map_err(|_| Error::SnapshotStoreCorrupt)?;
    if Digest::of(json.as_bytes()) != *digest {
        return Err(Error::SnapshotStoreCorrupt);
    }
    let mut argv = vec!["python3".into(), "-I".into(), "-c".into()];
    if runtime == super::recipe::Runtime::Container {
        // Keep each script in its own bounded workflow argument.
        argv.push(include_str!("container.py").replace("\r\n", "\n"));
    }
    argv.extend([
        include_str!("bootstrap.py").replace("\r\n", "\n"),
        digest.to_string(),
        json,
    ]);
    Ok(argv)
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "../../tests/parity/snapshots.rs"]
mod tests;
