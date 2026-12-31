use super::*;
use crate::{
    request::{CommitSha, Repository},
    snapshot,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cap_std::{ambient_authority, fs::Dir};
use std::collections::BTreeSet;

const LIMIT: usize = 1024 * 1024;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    repo: String,
    sha: String,
    argv: Vec<String>,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    #[serde(default)]
    restore_from: Option<String>,
    timeout_seconds: u16,
}
#[derive(Serialize)]
pub(super) struct Task {
    version: u8,
    pub repo: String,
    pub sha: String,
    argv: Vec<String>,
    pub files: Vec<Value>,
    pub outputs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_patch: Option<String>,
    pub timeout_seconds: u16,
}

fn paths(list: &[String]) -> Result<()> {
    let mut names = BTreeSet::new();
    if list.len() > 8 {
        return Err(INVALID);
    }
    for path in list {
        let lower = path.to_ascii_lowercase();
        if !super::super::public_outputs::valid_path(path)
            || snapshot::validate_path(path).is_err()
            || matches!(
                lower.split('/').next(),
                Some("receipt.json" | "changes.patch")
            )
            || !names.insert(lower)
        {
            return Err(INVALID);
        }
    }
    for name in &names {
        if name
            .match_indices('/')
            .any(|(i, _)| names.contains(&name[..i]))
        {
            return Err(INVALID);
        }
    }
    Ok(())
}

fn read_patch(
    root: &Dir,
    directory: &str,
    repo: &str,
    sha: &str,
    remaining: &mut usize,
) -> Result<String> {
    let receipt =
        snapshot::read_input(root, &format!("{directory}/receipt.json"), &mut (16 * 1024))
            .map_err(|_| "invalid_local_input")?;
    let manifest: Value = serde_json::from_slice(&receipt).map_err(|_| INVALID)?;
    if manifest["version"] != 1 || manifest["repo"] != repo || manifest["sha"] != sha {
        return Err(INVALID);
    }
    let entries = manifest["files"].as_array().ok_or(INVALID)?;
    let mut patches = entries
        .iter()
        .filter(|item| item["name"] == "changes.patch");
    let entry = patches.next().ok_or(INVALID)?;
    let bytes = snapshot::read_input(root, &format!("{directory}/changes.patch"), remaining)
        .map_err(|_| "invalid_local_input")?;
    if patches.next().is_some()
        || entry["path"] != "changes.patch"
        || entry["size"] != bytes.len()
        || entry["sha256"] != sha256_hex(&Sha256::digest(&bytes))
    {
        return Err(INVALID);
    }
    Ok(STANDARD.encode(bytes))
}

impl Task {
    pub fn read(input: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        input
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() > LIMIT {
            return Err(INVALID);
        }
        let mut decoder = serde_json::Deserializer::from_slice(&bytes);
        let m: Manifest = crate::result::deserialize_object(&mut decoder).map_err(|_| INVALID)?;
        decoder.end().map_err(|_| INVALID)?;
        if m.version != 1
            || Repository::parse(&m.repo).is_err()
            || !CommitSha::parse(&m.sha).is_some_and(|s| s.as_str() == m.sha)
            || !(1..=900).contains(&m.timeout_seconds)
            || m.argv.first().is_none_or(String::is_empty)
            || m.argv.iter().any(|s| s.contains('\0') || s.len() > 131071)
        {
            return Err(INVALID);
        }
        paths(&m.files)?;
        paths(&m.outputs)?;
        let mut files = Vec::new();
        let mut remaining = LIMIT;
        let root =
            Dir::open_ambient_dir(".", ambient_authority()).map_err(|_| "invalid_local_input")?;
        let restore_patch = m
            .restore_from
            .as_deref()
            .map(|directory| read_patch(&root, directory, &m.repo, &m.sha, &mut remaining))
            .transpose()?;
        for path in m.files {
            let bytes = snapshot::read_input(&root, &path, &mut remaining)
                .map_err(|_| "invalid_local_input")?;
            files.push(json!({"path":path,"data":STANDARD.encode(bytes)}));
        }
        Ok(Self {
            version: 1,
            repo: m.repo,
            sha: m.sha,
            argv: m.argv,
            files,
            outputs: m.outputs,
            restore_patch,
            timeout_seconds: m.timeout_seconds,
        })
    }
    pub fn approval(&self, id: Id, origin: &str) -> Result<String> {
        let encoded = serde_json::to_vec(self).map_err(|_| INVALID)?;
        if encoded.len() > LIMIT {
            return Err(INVALID);
        }
        let mut hash = Sha256::new();
        hash.update(format!("gh-offload-private-v1\n{id}\n{origin}\n"));
        hash.update(encoded);
        Ok(sha256_hex(&hash.finalize()))
    }
}
