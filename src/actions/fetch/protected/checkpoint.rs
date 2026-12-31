use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    request_id: String,
    repo: String,
    sha: String,
    generation: u8,
    captured_at: u64,
    files: Vec<Object<Output>>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Point {
    generation: u8,
    captured_at: u64,
    missing_outputs: usize,
    rejected_generations: Vec<u8>,
}

pub(crate) fn checkpoint(
    id: &str,
    repo: &str,
    sha: &str,
    selected: &[String],
    output: &Path,
    names: &[String],
    mut load: impl FnMut(&str, usize) -> Option<Vec<u8>>,
) -> Result<Point, Failure> {
    let mut candidates = BTreeMap::new();
    for name in names {
        let Some(key) = name.strip_prefix("save-") else {
            continue;
        };
        let (number, hash) = key.split_once('-').ok_or(InvalidOutputArtifact)?;
        let n = number.parse::<u8>().map_err(|_| InvalidOutputArtifact)?;
        if !(1..=16).contains(&n)
            || number != format!("{n:02}")
            || !lower_hex(hash, 64)
            || candidates.insert(n, (name, hash)).is_some()
        {
            return Err(InvalidOutputArtifact);
        }
    }

    let mut rejected = Vec::new();
    for (generation, (name, hash)) in candidates.into_iter().rev() {
        let mut attempt = || {
            let bytes = load(name, MANIFEST_LIMIT as usize).ok_or(OutputDownloadFailed)?;
            if bytes.len() > MANIFEST_LIMIT as usize
                || artifacts::sha256_hex(&Sha256::digest(&bytes)) != hash
            {
                return Err(InvalidOutputArtifact);
            }
            let Object(manifest): Object<Manifest> =
                serde_json::from_slice(&bytes).map_err(|_| InvalidOutputArtifact)?;
            if manifest.version != 1
                || manifest.request_id != id
                || !lower_hex(id, 32)
                || manifest.repo != repo
                || manifest.sha != sha
                || !lower_hex(sha, 40)
                || manifest.generation != generation
                || manifest.captured_at == 0
                || selected.len() > MAX_FILES
                || !(1..=selected.len() + 1).contains(&manifest.files.len())
            {
                return Err(InvalidOutputArtifact);
            }
            let missing_outputs = selected.len() + 1 - manifest.files.len();
            let mut files = validate_files(&bytes, manifest.files, selected)?;
            for file in &mut files[1..] {
                file.entry = format!("blob-{}", file.sha256);
            }
            publish(output, &bytes, &files, &mut load)?;
            Ok((manifest.captured_at, missing_outputs))
        };
        match attempt() {
            Ok((captured_at, missing_outputs)) => {
                return Ok(Point {
                    generation,
                    captured_at,
                    missing_outputs,
                    rejected_generations: rejected,
                });
            }
            Err(InvalidOutputArtifact | OutputDownloadFailed) => rejected.push(generation),
            Err(other) => return Err(other),
        }
    }
    Err(Failure::OutputArtifactMissing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn hash(bytes: &[u8]) -> String {
        artifacts::sha256_hex(&Sha256::digest(bytes))
    }

    fn saved(generation: u8, id: &str, data: &[u8]) -> (String, Vec<u8>) {
        let bytes = serde_json::to_vec(&json!({
            "version":1,"request_id":id,"repo":"Example/Private","sha":SHA,"generation":generation,"captured_at":100,
            "files":[{"name":PATCH,"path":PATCH,"size":data.len(),"sha256":hash(data)}]
        }))
        .unwrap();
        (format!("save-{generation:02}-{}", hash(&bytes)), bytes)
    }

    #[test]
    fn incomplete_or_damaged_generations_never_replace_verified_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("point");
        let (first, a) = saved(1, ID, b"base");
        let (second, b) = saved(2, ID, b"lost");
        let (third, c) = saved(3, &"a".repeat(32), b"bad");
        let (fourth, _) = saved(4, ID, b"invalid");
        let pending = format!("blob-{}", hash(b"orphan"));
        let keys = [
            third.clone(),
            first.clone(),
            pending,
            second.clone(),
            fourth.clone(),
        ];
        let root = format!("blob-{}", hash(b"base"));
        let corrupt = format!("blob-{}", hash(b"lost"));
        let load = |name: &str, _: usize| match name {
            n if n == first => Some(a.clone()),
            n if n == second => Some(b.clone()),
            n if n == third => Some(c.clone()),
            n if n == fourth => Some(b.clone()),
            n if n == root => Some(b"base".to_vec()),
            n if n == corrupt => Some(b"bad!".to_vec()),
            _ => panic!("unexpected object"),
        };
        let report = checkpoint(ID, "Example/Private", SHA, &[], &out, &keys, load)
            .unwrap_or_else(|_| panic!("missing baseline"));
        assert_eq!(report.generation, 1);
        assert_eq!(report.rejected_generations, [4, 3, 2]);
        assert_eq!(std::fs::read(out.join(PATCH)).unwrap(), b"base");
        assert!(checkpoint(ID, "Example/Private", SHA, &[], &out, &keys[1..2], load).is_ok());
        std::fs::write(out.join(PATCH), b"local").unwrap();
        assert!(checkpoint(ID, "Example/Private", SHA, &[], &out, &keys, load).is_err());
        assert_eq!(std::fs::read(out.join(PATCH)).unwrap(), b"local");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn rejects_ambiguous_generation_numbers_before_download() {
        let dir = tempfile::tempdir().unwrap();
        let names = [saved(1, ID, b"one").0, saved(1, ID, b"two").0];
        let out = dir.path().join("output");
        assert!(
            checkpoint(
                ID,
                "Example/Private",
                SHA,
                &[],
                &out,
                &names,
                |_, _| panic!()
            )
            .is_err()
        );
        assert!(!out.exists());
    }
}
