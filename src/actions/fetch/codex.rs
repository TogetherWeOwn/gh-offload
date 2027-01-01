use std::fs::File;
use std::io::{Read, Seek};
use std::num::NonZeroU64;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::Failure::InvalidOutputArtifact;
use super::{
    FILE_LIMIT, Failure, FileSpec, MANIFEST_LIMIT, OUTPUT_DOWNLOAD, PublicResultBinding,
    artifact_diagnostic, artifacts, checked_archive, destination, invalid_archive, regular_member,
};
use crate::github::transport::artifacts::ArtifactTransport;
use crate::request::CommitSha;
use crate::result::deserialize_object;

mod guidance;
pub(crate) use guidance::Guidance;

const REPLY_LIMIT: u64 = 1024 * 1024;

#[derive(Deserialize)]
struct Receipt {
    job_id: String,
    repo: String,
    run_id: String,
    base_sha: String,
    codex_exit: u8,
}

pub(crate) struct Expected<'a> {
    pub(crate) job_id: &'a str,
    pub(crate) repo: &'a str,
    pub(crate) run_id: NonZeroU64,
    pub(crate) source: Option<CommitSha>,
}

pub(crate) struct Report {
    pub(crate) exit_code: u8,
    pub(crate) reply: String,
    pub(crate) paths: Vec<String>,
    pub(crate) guidance: Option<Guidance>,
}

pub(crate) fn select<'a>(
    binding: &'a PublicResultBinding,
    transport: &ArtifactTransport<'_>,
    job_id: &str,
) -> Result<artifacts::SelectedArtifact<'a>, Failure> {
    let name = format!("codex-result-{job_id}");
    artifacts::select(binding, transport, &name, OUTPUT_DOWNLOAD)
        .map_err(|error| artifact_diagnostic(error).0)
}

pub(crate) fn retrieve(
    selected: &artifacts::SelectedArtifact<'_>,
    transport: &ArtifactTransport<'_>,
    expected: Expected<'_>,
    output: &Path,
    budget: &dyn Fn() -> Result<Duration, Failure>,
) -> Result<Report, Failure> {
    publish(expected, output, budget, |raw| {
        selected
            .download(transport, raw)
            .map_err(|error| artifact_diagnostic(error).0)
    })
}

fn publish(
    expected: Expected<'_>,
    output: &Path,
    budget: &dyn Fn() -> Result<Duration, Failure>,
    download: impl FnOnce(&mut File) -> Result<(), Failure>,
) -> Result<Report, Failure> {
    let destination = destination::Destination::open(output)?;
    let stage = destination.stage()?;
    let mut raw = stage.archive()?;
    download(&mut raw)?;
    raw.rewind().map_err(destination::local_error)?;
    let mut zip = checked_archive(raw, 4..=5)?;
    let has_reply = zip.index_for_name_raw(b"reply.md").is_some();
    if zip.len() != 4 + usize::from(has_reply) {
        return Err(InvalidOutputArtifact);
    }

    let mut files = Vec::new();
    let mut remaining = FILE_LIMIT;
    let mut save = |name: &str, limit: u64| {
        budget()?;
        let entry = regular_member(&mut zip, name)?;
        let size = entry.size();
        if size > limit.min(remaining) {
            return Err(InvalidOutputArtifact);
        }
        remaining -= size;
        let mut bytes = Vec::with_capacity(size as usize);
        entry
            .take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(invalid_archive)?;
        if bytes.len() as u64 != size {
            return Err(InvalidOutputArtifact);
        }
        let spec = FileSpec {
            path: name.to_owned(),
            entry: name.to_owned(),
            size_bytes: size,
            sha256: artifacts::sha256_hex(&Sha256::digest(&bytes)),
        };
        destination::stage_file(stage.files(), &spec, bytes.as_slice(), budget)?;
        files.push(spec);
        Ok(bytes)
    };

    let result = save("result.json", MANIFEST_LIMIT)?;
    let mut decoder = serde_json::Deserializer::from_slice(&result);
    let receipt: Receipt = deserialize_object(&mut decoder).map_err(invalid_archive)?;
    decoder.end().map_err(invalid_archive)?;
    let source = CommitSha::parse(&receipt.base_sha).ok_or(InvalidOutputArtifact)?;
    if receipt.job_id != expected.job_id
        || !receipt.repo.eq_ignore_ascii_case(expected.repo)
        || receipt.run_id != expected.run_id.to_string()
        || expected
            .source
            .is_some_and(|sha| !sha.matches(source.as_str()))
        || (receipt.codex_exit == 0 && !has_reply)
    {
        return Err(InvalidOutputArtifact);
    }
    let reply = if has_reply {
        String::from_utf8(save("reply.md", REPLY_LIMIT)?).map_err(invalid_archive)?
    } else {
        String::new()
    };
    let patch_available = !save("changes.patch", FILE_LIMIT)?.is_empty();
    save("transcript.txt", FILE_LIMIT)?;
    let stderr = save("stderr.txt", FILE_LIMIT)?;
    let guidance = Guidance::from_exit(receipt.codex_exit, &stderr, patch_available);
    stage.verify_layout(&files, budget)?;
    budget()?;
    if !destination.publish(&stage)? {
        destination.verify(&files, budget)?;
    }
    Ok(Report {
        exit_code: receipt.codex_exit,
        guidance,
        reply,
        paths: files
            .iter()
            .map(|file| output.join(&file.path).display().to_string())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Write};

    use super::*;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    const RESULT: &str = r#"{"job_id":"fixture1","run_id":"42","repo":"owner/project","base_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","codex_exit":17}"#;

    fn archive(result: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new_stream(Vec::new());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in [
            ("result.json", result.as_bytes()),
            ("changes.patch", b"patch"),
            ("transcript.txt", b""),
            ("stderr.txt", b"diagnostic"),
        ]
        .into_iter()
        .chain(extra.iter().copied())
        {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn save(zip: &[u8], output: &Path) -> Result<Report, Failure> {
        publish(
            Expected {
                job_id: "fixture1",
                repo: "owner/project",
                run_id: NonZeroU64::new(42).unwrap(),
                source: CommitSha::parse(&"a".repeat(40)),
            },
            output,
            &|| Ok(Duration::from_secs(10)),
            |file| file.write_all(zip).map_err(destination::local_error),
        )
    }

    #[test]
    fn publishes_the_complete_reply_and_exact_file_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("result");
        let result = RESULT.replace("17", "0");
        let reply = "Done ✓\r\n";
        let zip = archive(&result, &[("reply.md", reply.as_bytes())]);
        let report = save(&zip, &output).ok().unwrap();
        assert_eq!(report.exit_code, 0);
        assert_eq!(report.reply, reply);
        assert_eq!(report.paths.len(), 5);
        for (name, bytes) in [
            ("reply.md", reply.as_bytes()),
            ("result.json", result.as_bytes()),
            ("changes.patch", b"patch"),
            ("transcript.txt", b""),
            ("stderr.txt", b"diagnostic"),
        ] {
            let path = output.join(name);
            assert!(report.paths.contains(&path.display().to_string()));
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn deflated_failure_preserves_diagnostics_without_inventing_a_reply() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("result");
        let zip = archive(RESULT, &[]);
        for _ in 0..2 {
            let report = save(&zip, &output).ok().unwrap();
            assert_eq!(report.exit_code, 17);
            assert!(report.reply.is_empty());
            assert_eq!(report.paths.len(), 4);
            assert!(!output.join("reply.md").exists());
            assert_eq!(fs::read(output.join("stderr.txt")).unwrap(), b"diagnostic");
        }
        let patch = output.join("changes.patch");
        fs::write(&patch, b"local").unwrap();
        assert!(matches!(
            save(&zip, &output),
            Err(Failure::OutputDestinationOccupied)
        ));
        assert_eq!(fs::read(&patch).unwrap(), b"local");
    }

    #[test]
    fn invalid_receipts_and_missing_success_reply_publish_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("result");
        for receipt in [
            RESULT.replace("fixture1", "fixture2"),
            RESULT.replace("42", "43"),
            RESULT.replace("aaaa", "bbbb"),
            RESULT.replace("aaaa", "bad"),
            RESULT.replace("owner", "other"),
            RESULT.replace("17", "256"),
            RESULT.replace("17", "0"),
            RESULT.replace("17", r#"0,"codex_exit":17"#),
        ] {
            assert!(matches!(
                save(&archive(&receipt, &[]), &output),
                Err(InvalidOutputArtifact)
            ));
            assert!(!output.exists());
        }
    }

    #[test]
    fn rejects_escape_duplicate_link_and_oversize_members_without_writing() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("result");
        let mut duplicate = archive(RESULT, &[("second.txt", b"duplicate")]);
        while let Some(pos) = duplicate.windows(10).position(|name| name == b"second.txt") {
            duplicate[pos..pos + 10].copy_from_slice(b"stderr.txt");
        }
        let mut link = archive(RESULT, &[("reply.md", b"../escape")]);
        let header = link
            .windows(4)
            .rposition(|sig| sig == b"PK\x01\x02")
            .unwrap();
        link[header + 40..header + 42].copy_from_slice(&0o120777_u16.to_le_bytes());
        for zip in [
            archive(RESULT, &[("../escape", b"escape")]),
            duplicate,
            link,
            archive(
                RESULT,
                &[("reply.md", &vec![b'x'; REPLY_LIMIT as usize + 1])],
            ),
        ] {
            assert!(matches!(save(&zip, &output), Err(InvalidOutputArtifact)));
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
        }
    }
}
