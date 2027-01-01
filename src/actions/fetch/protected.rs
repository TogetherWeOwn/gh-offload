use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Failure::{InvalidOutputArtifact, OutputDownloadFailed};
use super::{
    FILE_LIMIT, Failure, FileSpec, MANIFEST_LIMIT, MAX_FILES, artifacts, destination, valid_path,
};
use crate::result::deserialize_object;

mod checkpoint;
pub(crate) use checkpoint::checkpoint;

const RECEIPT: &str = "receipt.json";
const PATCH: &str = "changes.patch";

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct Object<T>(#[serde(deserialize_with = "deserialize_object")] T);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u8,
    request_id: String,
    repo: Option<String>,
    sha: String,
    exit_code: u8,
    process: Process,
    #[serde(default)]
    delivery_incomplete: bool,
    files: Vec<Object<Output>>,
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy)]
#[serde(
    tag = "kind",
    content = "code",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(crate) enum Process {
    Exited(u8),
    StartFailed(u8),
    Signaled(u8),
    TimedOut(u8),
    Interrupted(u8),
}

impl Process {
    fn code(self) -> Result<u8, Failure> {
        match self {
            Self::Exited(code)
            | Self::Signaled(code @ 129..=192)
            | Self::StartFailed(code @ 127)
            | Self::TimedOut(code @ 124)
            | Self::Interrupted(code @ (130 | 143)) => Ok(code),
            _ => Err(InvalidOutputArtifact),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Recovery {
    pub(crate) process: Process,
    pub(crate) partial: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    name: String,
    path: String,
    sha256: String,
    size: u64,
}

pub(crate) fn selection(paths: &[String]) -> Vec<String> {
    paths.iter().map(|path| path_hash(path)).collect()
}

fn path_hash(path: &str) -> String {
    artifacts::sha256_hex(&Sha256::digest(path.as_bytes()))
}

pub(crate) fn recover(
    id: &str,
    repo: &str,
    sha: &str,
    exit_code: u8,
    selected: &[String],
    output: &Path,
    mut load: impl FnMut(&str, usize) -> Option<Vec<u8>>,
) -> Result<Recovery, Failure> {
    let receipt = load(RECEIPT, MANIFEST_LIMIT as usize).ok_or(OutputDownloadFailed)?;
    let (files, result) = receipt_files(&receipt, id, repo, sha, exit_code, selected)?;
    publish(output, &receipt, &files, &mut load)?;
    Ok(result)
}

fn publish(
    output: &Path,
    receipt: &[u8],
    files: &[FileSpec],
    load: &mut impl FnMut(&str, usize) -> Option<Vec<u8>>,
) -> Result<(), Failure> {
    let destination = destination::Destination::open(output)?;
    let budget = || Ok(Duration::MAX);
    if destination.exists()? {
        destination.verify(files, &budget)?;
        return Ok(());
    }

    let stage = destination.stage()?;
    destination::stage_file(stage.files(), &files[0], receipt, &budget)?;
    for file in &files[1..] {
        let bytes = load(&file.entry, file.size_bytes as usize).ok_or(OutputDownloadFailed)?;
        destination::stage_file(stage.files(), file, bytes.as_slice(), &budget)?;
    }
    stage.verify_layout(files, &budget)?;
    if !destination.publish(&stage)? {
        destination.verify(files, &budget)?;
    }
    Ok(())
}

fn receipt_files(
    bytes: &[u8],
    id: &str,
    repo: &str,
    sha: &str,
    exit_code: u8,
    selected: &[String],
) -> Result<(Vec<FileSpec>, Recovery), Failure> {
    if bytes.len() > MANIFEST_LIMIT as usize {
        return Err(InvalidOutputArtifact);
    }
    let Object(receipt): Object<Receipt> =
        serde_json::from_slice(bytes).map_err(|_| InvalidOutputArtifact)?;
    if receipt.version != 1
        || receipt.request_id != id
        || !lower_hex(id, 32)
        // Pre-checkpoint receipts are still readable, but cannot be restored.
        || receipt.repo.as_deref().is_some_and(|name| name != repo)
        || receipt.sha != sha
        || !lower_hex(sha, 40)
        || receipt.exit_code != exit_code
        || selected.len() > MAX_FILES
        || !(1..=selected.len() + 1).contains(&receipt.files.len())
        || (exit_code == 0 && receipt.files.len() != selected.len() + 1)
    {
        return Err(InvalidOutputArtifact);
    }

    let partial = receipt.delivery_incomplete || receipt.files.len() != selected.len() + 1;
    let process = receipt.process;
    let code = process.code()?;
    if exit_code != if partial && code == 0 { 74 } else { code } {
        return Err(InvalidOutputArtifact);
    }
    let files = validate_files(bytes, receipt.files, selected)?;
    Ok((files, Recovery { process, partial }))
}

fn validate_files(
    bytes: &[u8],
    entries: Vec<Object<Output>>,
    selected: &[String],
) -> Result<Vec<FileSpec>, Failure> {
    let mut files = vec![FileSpec {
        path: RECEIPT.to_owned(),
        entry: RECEIPT.to_owned(),
        size_bytes: bytes.len() as u64,
        sha256: artifacts::sha256_hex(&Sha256::digest(bytes)),
    }];
    let mut remaining = FILE_LIMIT;
    for Object(file) in entries {
        let valid_name = if file.name == PATCH {
            file.path == PATCH
        } else {
            selected.iter().enumerate().any(|(index, expected)| {
                file.name == format!("file-{}", index + 1) && path_hash(&file.path) == *expected
            })
        };
        if !valid_name
            || !valid_path(&file.path)
            || !lower_hex(&file.sha256, 64)
            || file.size > remaining
            || files.iter().any(|other| {
                other.entry == file.name
                    || Path::new(&file.path).starts_with(&other.path)
                    || Path::new(&other.path).starts_with(&file.path)
            })
        {
            return Err(InvalidOutputArtifact);
        }
        remaining -= file.size;
        files.push(FileSpec {
            path: file.path,
            entry: file.name,
            size_bytes: file.size,
            sha256: file.sha256,
        });
    }
    if !files.iter().any(|file| file.entry == PATCH) {
        return Err(InvalidOutputArtifact);
    }
    Ok(files)
}

fn lower_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use serde_json::{Value, json};

    use super::*;

    const ID: &str = "00112233445566778899aabbccddeeff";
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const REPORT: &[u8] = b"fixture\0\n";
    const DIFF: &[u8] = b"synthetic diff\n";

    fn entry(name: &str, path: &str, bytes: &[u8]) -> Value {
        json!({
            "name": name, "path": path, "size": bytes.len(),
            "sha256": artifacts::sha256_hex(&Sha256::digest(bytes)),
        })
    }

    fn expected() -> Vec<String> {
        selection(&["test/results.txt".into()])
    }

    fn receipt() -> Value {
        json!({
            "version": 1, "request_id": ID, "sha": SHA, "exit_code": 0,
            "process": {"kind":"exited", "code":0},
            "files": [
                entry("file-1", "test/results.txt", REPORT),
                entry("changes.patch", "changes.patch", DIFF),
            ],
        })
    }

    fn receipt_only(raw: &[u8]) -> impl FnMut(&str, usize) -> Option<Vec<u8>> {
        move |name, _| {
            assert_eq!(name, "receipt.json");
            Some(raw.to_vec())
        }
    }

    #[test]
    fn interrupted_download_retries_then_verifies_without_fetching_payloads_again() {
        let parent = tempfile::tempdir().unwrap();
        let output = parent.path().join("result");
        let raw = format!("{}\n", receipt()).into_bytes();
        let mut interrupted = true;
        let mut load = |name: &str, limit| match name {
            "receipt.json" => {
                assert_eq!(limit, 16 * 1024);
                Some(raw.clone())
            }
            "file-1" => {
                assert_eq!(limit, REPORT.len());
                Some(REPORT.to_vec())
            }
            "changes.patch" => {
                assert_eq!(limit, DIFF.len());
                if std::mem::take(&mut interrupted) {
                    None
                } else {
                    Some(DIFF.to_vec())
                }
            }
            _ => panic!("unexpected download"),
        };
        assert!(matches!(
            recover(
                ID,
                "Example/Private",
                SHA,
                0,
                &expected(),
                &output,
                &mut load
            ),
            Err(OutputDownloadFailed)
        ));
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
        assert!(recover(ID, "Example/Private", SHA, 0, &expected(), &output, load).is_ok());
        for (path, expected) in [
            ("receipt.json", raw.as_slice()),
            ("test/results.txt", REPORT),
            ("changes.patch", DIFF),
        ] {
            let path = output.join(path);
            assert_eq!(fs::read(&path).unwrap(), expected);
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        for dir in [output.clone(), output.join("test")] {
            assert_eq!(
                fs::metadata(dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let repeat = || {
            recover(
                ID,
                "Example/Private",
                SHA,
                0,
                &expected(),
                &output,
                receipt_only(&raw),
            )
        };
        assert!(repeat().is_ok());
        let changed = receipt().to_string();
        assert!(matches!(
            recover(
                ID,
                "Example/Private",
                SHA,
                0,
                &expected(),
                &output,
                receipt_only(changed.as_bytes())
            ),
            Err(Failure::OutputDestinationOccupied)
        ));
        assert_eq!(fs::read(output.join("receipt.json")).unwrap(), raw);
        let alias = parent.path().join("alias");
        symlink(&output, &alias).unwrap();
        assert!(matches!(
            recover(
                ID,
                "Example/Private",
                SHA,
                0,
                &expected(),
                &alias,
                receipt_only(&raw)
            ),
            Err(Failure::OutputDestinationOccupied)
        ));
        let path = output.join("test/results.txt");
        fs::write(&path, b"tampered!").unwrap();
        assert!(matches!(repeat(), Err(Failure::OutputDestinationOccupied)));
        assert_eq!(fs::read(path).unwrap(), b"tampered!");
    }

    #[test]
    fn lost_delivery_is_partial_even_when_all_selected_files_arrive() {
        let mut data = receipt();
        data["delivery_incomplete"] = json!(true);
        assert!(
            receipt_files(
                &serde_json::to_vec(&data).unwrap(),
                ID,
                "Example/Private",
                SHA,
                0,
                &expected()
            )
            .is_err()
        );
        for (exit, stored) in [(0, 74), (17, 17)] {
            data["process"]["code"] = json!(exit);
            data["exit_code"] = json!(stored);
            let (_, result) = receipt_files(
                &serde_json::to_vec(&data).unwrap(),
                ID,
                "Example/Private",
                SHA,
                stored,
                &expected(),
            )
            .unwrap_or_else(|_| panic!("valid partial delivery"));
            assert!(result.partial);
            assert_eq!(result.process.code().ok(), Some(exit));
        }
    }

    #[test]
    fn failed_tasks_keep_available_outputs_and_an_empty_patch() {
        let parent = tempfile::tempdir().unwrap();
        let mut data = receipt();
        data["exit_code"] = json!(17);
        data["process"]["code"] = json!(17);
        data["files"][0]["name"] = json!("file-8");
        data["files"][1] = entry("changes.patch", "changes.patch", b"");
        let selected = selection(
            &(1..=7)
                .map(|i| format!("missing-{i}"))
                .chain(["test/results.txt".into()])
                .collect::<Vec<_>>(),
        );
        for has_report in [true, false] {
            let output = parent.path().join(has_report.to_string());
            if !has_report {
                data["files"].as_array_mut().unwrap().remove(0);
            }
            let result = recover(
                ID,
                "Example/Private",
                SHA,
                17,
                &selected,
                &output,
                |name, limit| match name {
                    "receipt.json" => Some(data.to_string().into_bytes()),
                    "file-8" if has_report => Some(REPORT.to_vec()),
                    "changes.patch" => {
                        assert_eq!(limit, 0);
                        Some(vec![])
                    }
                    _ => panic!("unexpected download"),
                },
            );
            assert!(result.is_ok());
            assert_eq!(fs::read(output.join("changes.patch")).unwrap(), b"");
            assert_eq!(output.join("test/results.txt").exists(), has_report);
        }
    }

    #[test]
    fn rejects_unbound_or_malformed_receipts_before_payload_download() {
        let parent = tempfile::tempdir().unwrap();
        let output = parent.path().join("result");
        let reject = |id: &str, sha: &str, raw: String| {
            assert!(matches!(
                recover(
                    id,
                    "Example/Private",
                    sha,
                    0,
                    &expected(),
                    &output,
                    receipt_only(raw.as_bytes())
                ),
                Err(InvalidOutputArtifact)
            ));
        };
        let raw = receipt().to_string();
        for bad in [
            raw.replacen('{', r#"{"repo":"other/project","#, 1),
            raw.replace("exited", "start_failed"),
            raw.replace("exited", "timed_out"),
            raw.replace("exited", "interrupted"),
            raw.replace(r#""code":0"#, r#""code":127"#),
            raw.replace(ID, &"f".repeat(32)),
            raw.replace(SHA, &"f".repeat(40)),
            raw.replace(r#""version":1"#, r#""version":2"#),
            raw.replace(r#""exit_code":0"#, r#""exit_code":1"#),
            raw.replace(r#""version":1"#, r#""version":1,"version":1"#),
            raw.replace(r#""version":1"#, r#""version":1,"extra":0"#),
            raw.replace(r#""file-1""#, r#""file-1","name":"file-1""#),
            format!("{raw}{{}}"),
            format!("{raw}{}", " ".repeat(16 * 1024)),
            json!([1, ID, SHA, 0, receipt()["files"]]).to_string(),
        ] {
            reject(ID, SHA, bad);
        }
        for (id, sha) in [
            (ID.to_uppercase(), SHA.to_owned()),
            (ID.to_owned(), SHA.to_uppercase()),
            (format!("req_{ID}"), SHA.to_owned()),
            (ID.to_owned(), "a".repeat(39)),
        ] {
            let mut data = receipt();
            data["request_id"] = json!(id);
            data["sha"] = json!(sha);
            reject(&id, &sha, data.to_string());
        }
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn wrong_hash_or_actual_size_discards_the_whole_staged_download() {
        let parent = tempfile::tempdir().unwrap();
        let output = parent.path().join("result");
        for size in [DIFF.len() - 1, DIFF.len(), DIFF.len() + 1] {
            let mut data = receipt();
            if size == DIFF.len() {
                data["files"][1]["sha256"] = json!("0".repeat(64));
            } else {
                data["files"][1]["size"] = json!(size);
            }
            let result = recover(
                ID,
                "Example/Private",
                SHA,
                0,
                &expected(),
                &output,
                |name, _| match name {
                    "receipt.json" => Some(data.to_string().into_bytes()),
                    "file-1" => Some(REPORT.to_vec()),
                    "changes.patch" => Some(DIFF.to_vec()),
                    _ => panic!("unexpected download"),
                },
            );
            assert!(matches!(result, Err(InvalidOutputArtifact)));
            assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_destination_created_during_download_is_preserved() {
        let parent = tempfile::tempdir().unwrap();
        let output = parent.path().join("result");
        let result = recover(
            ID,
            "Example/Private",
            SHA,
            0,
            &expected(),
            &output,
            |name, _| match name {
                "receipt.json" => Some(receipt().to_string().into_bytes()),
                "file-1" => Some(REPORT.to_vec()),
                "changes.patch" => {
                    fs::create_dir(&output).unwrap();
                    Some(DIFF.to_vec())
                }
                _ => panic!("unexpected download"),
            },
        );
        assert!(matches!(result, Err(Failure::OutputDestinationOccupied)));
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 1);
    }

    #[test]
    fn rejects_unknown_names_overlaps_and_excess_bytes_before_payload_download() {
        let parent = tempfile::tempdir().unwrap();
        let output = parent.path().join("result");
        let reject = |data: Value, code| {
            let raw = data.to_string();
            let result = recover(
                ID,
                "Example/Private",
                SHA,
                code,
                &expected(),
                &output,
                receipt_only(raw.as_bytes()),
            );
            assert!(matches!(result, Err(InvalidOutputArtifact)), "{raw}");
        };
        for (field, value) in [
            ("name", json!("file-0")),
            ("name", json!("file-01")),
            ("name", json!("file-9")),
            ("name", json!("file-2")),
            ("name", json!("../file-1")),
            ("path", json!("other/valid.txt")),
            ("path", json!("../escape")),
            ("path", json!("/absolute")),
            ("path", json!("test/.hidden")),
            ("path", json!("receipt.json")),
            ("path", json!("receipt.json/child")),
            ("path", json!("changes.patch")),
            ("path", json!("changes.patch/child")),
            ("sha256", json!("A".repeat(64))),
            ("sha256", json!("a".repeat(63))),
            ("size", json!(64 * 1024 * 1024)),
            ("size", json!(-1)),
            ("extra", json!(false)),
        ] {
            let mut data = receipt();
            data["files"][0][field] = value;
            reject(data, 0);
        }
        let files = receipt()["files"].clone();
        let report = &files[0];
        let patch = &files[1];
        for bad in [
            json!([]),
            json!([report]),
            json!([patch]),
            json!([patch, patch]),
            json!([report, entry("changes.patch", "other", DIFF)]),
            json!([report, entry("file-1", "other", REPORT), patch]),
            json!([report, entry("file-2", "test/results.txt", REPORT), patch]),
            json!([report, entry("file-2", "test", REPORT), patch]),
            json!([["file-1", "out", report["sha256"], REPORT.len()], patch]),
        ] {
            let mut data = receipt();
            data["files"] = bad;
            reject(data, 0);
        }
        for bad in [
            json!([report]),
            json!([entry("file-1", "other.txt", REPORT), patch]),
            json!([entry("file-9", "out", REPORT), patch]),
        ] {
            let mut data = receipt();
            data["exit_code"] = json!(17);
            data["process"]["code"] = json!(17);
            data["files"] = bad;
            reject(data, 17);
        }
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }
}
