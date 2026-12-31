use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::process::Command;

use zip::ZipArchive;

use super::*;
use crate::result::{ExpectedReceipt, TaskOutcome};

#[path = "../../../../tests/support/actions_runner.rs"]
mod runner;

const BINARY: (&str, &[u8], &str) = (
    "build/tool",
    b"\x7fELF\0\xff\0",
    "23dcfeb9e4510174d251eb1dc34b7ff52be032e3eac3f590278920bfd00b6d0e",
);
const REPORT: (&str, &[u8], &str) = (
    "report.xml",
    b"<testsuite failures=\"1\"/>\n",
    "e2b04f4d3e7e8172fcea9c7225daa1fe05a4944852b6e12b5fbed3ad4027005f",
);
const PREPARE: &str = r#"
import os
from pathlib import Path
assert Path("source.txt").read_text() == "public fixture"
assert set(os.environ) == {"CI", "HOME", "LANG", "PATH"}
Path("build").mkdir()
Path("build/tool").write_bytes(b"\x7fELF\0\xff\0")
Path("report.xml").write_bytes(b'<testsuite failures="1"/>\n')
Path(".hidden").write_bytes(b"unselected fixture")
outside = Path.home() / "outside"
outside.mkdir()
(outside / "report.xml").write_text("outside fixture")
Path("outside").symlink_to(outside, target_is_directory=True)
Path("linked.xml").symlink_to(outside / "report.xml")
os.link("source.txt", "hardlink")
os.mkfifo("pipe")
with open("large.bin", "wb") as file:
    file.truncate(64 * 1024 * 1024 + 1)
"#;

fn git(path: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

fn command(source: &str, paths: &[&str], script: &str, offline: bool) -> Vec<String> {
    let mut args = args(source, &[]);
    args.truncate(args.len() - 4);
    for path in paths {
        args.extend(["--public-output".to_owned(), (*path).to_owned()]);
    }
    if offline {
        args.push("--offline".to_owned());
    }
    args.extend(["--", "python3", "-c", script].map(str::to_owned));
    args
}

fn assert_archive(bytes: &[u8], source: &str, entries: &[(&str, &[u8], &str)]) {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(zip.len(), 1 + entries.len());
    let manifest: Value = serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    let files: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(index, (path, contents, sha256))| {
            let entry = format!("file-{:02}", index + 1);
            let mut file = zip.by_name(&entry).unwrap();
            let mut actual = Vec::new();
            file.read_to_end(&mut actual).unwrap();
            assert_eq!(actual, *contents);
            assert!(file.is_file());
            json!({
                "path": path, "entry": entry, "size_bytes": contents.len(),
                "sha256": sha256
            })
        })
        .collect();
    assert_eq!(
        manifest,
        json!({
            "schema_version": 1, "request_id": format!("req_{ID}"),
            "repository_id": "11", "actor_id": "22", "run_id": "421", "attempt": 1,
            "job": "public-check", "workflow_ref": format!("{REPO}/{WORKFLOW_PATH}@refs/heads/main"),
            "workflow_sha": SHA, "source_sha": source, "files": files
        })
    );

    if std::env::var_os("GH_OFFLOAD_CHECK_OUTPUT_SCHEMA").is_some() {
        let validator = Command::new("python3")
            .args([
                "-c",
                "import json, sys; from jsonschema import Draft202012Validator as V; \
                schema = json.load(open(sys.argv[1])); V.check_schema(schema); V(schema).validate(json.loads(sys.argv[2]))",
                "schema/public-outputs-v1.json",
                &manifest.to_string(),
            ])
            .output()
            .unwrap();
        assert!(validator.status.success(), "{validator:?}");
    }
}

#[test]
fn cli_public_outputs_reach_the_rendered_runner() {
    let scratch = tempfile::tempdir().unwrap();
    let repo_path = scratch.path().join("repo");
    fs::create_dir(&repo_path).unwrap();
    git(&repo_path, &["init", "-q", "--template="]);
    fs::write(repo_path.join("source.txt"), "public fixture").unwrap();
    git(&repo_path, &["add", "source.txt"]);
    git(
        &repo_path,
        &["commit", "-qm", "Synthetic public output source"],
    );
    let source = git(&repo_path, &["rev-parse", "HEAD"]);
    let workflow = WorkflowPolicy::new(
        REPO,
        11.try_into().unwrap(),
        22.try_into().unwrap(),
        "main",
        Some(&source),
    )
    .unwrap()
    .render();
    let rendered = runner::Source {
        parent: scratch.path(),
        source_repo: &repo_path,
        approved_sha: &source,
        fetched_sha: &source,
        workflow_sha: SHA,
        run_id: "421",
    };
    let expected = ExpectedReceipt {
        request_id: ID.parse().unwrap(),
        repository_id: 11.try_into().unwrap(),
        actor_id: 22.try_into().unwrap(),
        run_id: 421.try_into().unwrap(),
        attempt: 1.try_into().unwrap(),
        workflow_sha: SHA,
        source_sha: &source,
    };
    for (paths, exit, suffix, entries, failed) in [
        (
            &["report.xml", "build/tool"][..],
            0,
            "",
            &[BINARY, REPORT][..],
            false,
        ),
        (
            &["report.xml", "build/tool"][..],
            17,
            "",
            &[BINARY, REPORT][..],
            false,
        ),
        (&["report.xml"][..], 17, "", &[REPORT][..], false),
        (&[][..], 0, "", &[][..], false),
        (&["build/tool", "missing.xml"][..], 17, "", &[][..], true),
        (&["build"][..], 0, "", &[][..], true),
        (&["linked.xml"][..], 0, "", &[][..], true),
        (&["outside/report.xml"][..], 0, "", &[][..], true),
        (&["hardlink"][..], 0, "", &[][..], true),
        (&["pipe"][..], 0, "", &[][..], true),
        (&["large.bin"][..], 0, "", &[][..], true),
        (
            &["a.bin", "z.bin"][..],
            0,
            "with open('a.bin', 'wb') as f: f.truncate(32 * 1024 * 1024)\n\
             with open('z.bin', 'wb') as f: f.truncate(32 * 1024 * 1024 + 1)\n",
            &[][..],
            true,
        ),
        (
            &["build/tool"][..],
            0,
            "cwd = Path.cwd(); cwd.rename(cwd.with_name('moved')); cwd.mkdir()\n",
            &[][..],
            true,
        ),
    ] {
        let script = format!("{PREPARE}{suffix}raise SystemExit({exit})");
        let post = Mutex::new(None);
        loopback(
            |_, path, count, body| {
                if path == POST {
                    assert_eq!(count, 1);
                    assert_eq!(body["ref"], "main");
                    assert_eq!(body["inputs"]["marker"], ID);
                    *post.lock().unwrap() = Some(body["inputs"].clone());
                    ack(421)
                } else if path == format!("/repos/{REPO}/git/blobs/{BLOB}") {
                    Reply::Http(200, String::new(), workflow.as_bytes().into())
                } else if path == format!("/repos/{REPO}/commits/{source}") {
                    Reply::Http(200, String::new(), source.as_bytes().into())
                } else {
                    metadata(path, false)
                }
            },
            |endpoint| {
                assert_bound(
                    run_cli(endpoint, command(&source, paths, &script, false)),
                    "421",
                );
                let inputs = post.lock().unwrap().take().unwrap();
                let wire: Value =
                    serde_json::from_str(inputs["request"].as_str().unwrap()).unwrap();
                let mut ordered = paths.to_vec();
                ordered.sort_unstable();
                if paths.is_empty() {
                    assert!(wire.get("public_outputs").is_none());
                } else {
                    assert_eq!(wire["public_outputs"], json!(ordered));
                }
                assert_bound(
                    run_cli(endpoint, command(&source, &ordered, &script, true)),
                    "421",
                );
                let (code, conflict) = run_cli(
                    endpoint,
                    command(&source, &["different.txt"], &script, true),
                );
                assert_eq!(code, 3);
                assert_eq!(conflict["error"]["code"], "submission_conflict");
                if !paths.is_empty() {
                    let (code, conflict) = run_cli(endpoint, command(&source, &[], &script, true));
                    assert_eq!(code, 3);
                    assert_eq!(conflict["error"]["code"], "submission_conflict");
                }
                let saved =
                    fs::read_to_string(endpoint.journal.join(format!("{ID}.claim"))).unwrap();
                for path in paths {
                    assert!(!saved.contains(path));
                }
                let event = json!({"repository": repo(), "inputs": inputs});
                let run = rendered.run(&event, &[], &workflow);
                assert_eq!(run.output.status.code(), Some(exit), "{:?}", run.output);
                assert_eq!(run.collection_failed, failed);
                let receipt = run.receipt.unwrap();
                assert_eq!(
                    expected.validate(&receipt),
                    Ok(TaskOutcome::Exited {
                        exit_code: exit.try_into().unwrap()
                    })
                );
                if entries.is_empty() {
                    assert!(run.archive.is_none());
                } else {
                    let archive = run.archive.unwrap();
                    assert_archive(&archive, &source, entries);
                    if exit == 17 && entries == [BINARY, REPORT] {
                        crate::actions::observe::tests::fetch::round_trip(
                            endpoint, ID, &archive, &receipt, entries,
                        );
                    }
                }
            },
        );
    }
}
