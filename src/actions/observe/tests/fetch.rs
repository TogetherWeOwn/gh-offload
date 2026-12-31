use std::io::Cursor;
use std::path::Path;
use std::sync::mpsc;

use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::verified_wait::completed_with_outputs;
#[cfg(target_os = "linux")]
use super::verified_wait::transfer;
use super::*;

const LIST: &str = "/repos/example/checks/actions/runs/421/artifacts?per_page=20&page=1";
const ZIP: &str = "/repos/example/checks/actions/artifacts/732/zip";
const STORAGE: &str = "/fixture/output.zip?sig=synthetic-output-location";
const NAME: &str = "gh-offload-outputs-v1-421-1.zip";
pub(super) const BINARY: &[u8] = b"\x7fELF\0\xff\0";
pub(super) const REPORT: &[u8] = b"public synthetic report contents\n";

pub(super) fn output_fixture() -> (Value, Reply, Reply) {
    let bytes = archive(&manifest(), None, false);
    (metadata(&bytes), redirect(), download(&bytes))
}

fn outputs() -> PublicOutputs {
    PublicOutputs::new(vec!["report.xml".into(), "build/tool".into()]).unwrap()
}

fn timeline() -> Vec<Reply> {
    completed_with_outputs(
        "failure",
        "failure",
        Some(("success", "success", "skipped")),
    )
}

fn manifest() -> Value {
    let files: Vec<_> = outputs()
        .paths()
        .iter()
        .zip([BINARY, REPORT])
        .enumerate()
        .map(|(index, (path, bytes))| {
            json!({
                "path": path, "entry": format!("file-{:02}", index + 1),
                "size_bytes": bytes.len(), "sha256": sha(bytes),
            })
        })
        .collect();
    json!({
        "schema_version": 1, "request_id": format!("req_{ID}"), "repository_id": "11",
        "actor_id": "22", "run_id": "421", "attempt": 1, "job": "public-check",
        "workflow_ref": format!("{REPO}/{WORKFLOW_PATH}@refs/heads/main"),
        "workflow_sha": SHA, "source_sha": SOURCE_SHA, "files": files,
    })
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn archive(manifest: &Value, extra: Option<&str>, symlink: bool) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    if symlink {
        zip.add_symlink("file-01", "outside", options).unwrap();
    } else {
        zip.start_file("file-01", options.unix_permissions(0o755))
            .unwrap();
        zip.write_all(BINARY).unwrap();
    }
    zip.start_file("file-02", options).unwrap();
    zip.write_all(REPORT).unwrap();
    zip.start_file("manifest.json", options).unwrap();
    serde_json::to_writer(&mut zip, manifest).unwrap();
    if let Some(extra) = extra {
        zip.start_file(extra, options).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn metadata(bytes: &[u8]) -> Value {
    json!({
        "id": 732, "name": NAME, "expired": false, "expires_at": "2049-01-01T00:00:00Z",
        "size_in_bytes": bytes.len(), "digest": format!("sha256:{}", sha(bytes)),
        "workflow_run": { "id": 421, "repository_id": 11, "head_repository_id": 11, "head_sha": SHA }
    })
}

fn listing(item: Value) -> Reply {
    Reply::json(LIST, json!({"total_count": 1, "artifacts": [item]}))
}

fn redirect() -> Reply {
    Reply::new(
        ZIP,
        302,
        &format!("Location: https://{}{STORAGE}\r\n", fixture::STORAGE_HOST),
        REDACT,
    )
}

fn download(bytes: &[u8]) -> Reply {
    Reply::new(STORAGE, 200, "", bytes.to_vec())
}

fn storage_server(
    replies: Vec<Reply>,
    before_serve: impl Fn(usize) + Sync,
    test: impl FnOnce(std::net::SocketAddr),
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let done = AtomicBool::new(false);
    let tls = Arc::new(fixture::storage_tls());
    thread::scope(|scope| {
        let done = &done;
        let before_serve = &before_serve;
        scope.spawn(move || {
            let mut replies = replies.into_iter();
            for (index, socket) in listener.incoming().enumerate() {
                let socket = socket.unwrap();
                if done.load(Ordering::Acquire) {
                    break;
                }
                let reply = replies.next().expect("unexpected storage GET");
                let tls = tls.clone();
                scope.spawn(move || {
                    before_serve(index);
                    serve(socket, tls, reply, fixture::STORAGE_HOST, None);
                });
            }
            assert!(replies.next().is_none(), "expected more storage GETs");
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(address)));
        done.store(true, Ordering::Release);
        let _ = TcpStream::connect(address);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
}

fn fetch(id: &str, path: &Path, format: &str, code: u8) -> String {
    let args = ["fetch", id, "--output", path.to_str().unwrap()];
    let args: Vec<_> = args
        .into_iter()
        .chain((!format.is_empty()).then_some(format))
        .collect();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let result =
        crate::run_with_progress(args.into_iter().map(Into::into), &mut stdout, &mut stderr)
            .unwrap();
    let stdout = String::from_utf8(stdout).unwrap();
    assert_eq!(result, code, "{stdout}");
    assert!(stderr.is_empty());
    for secret in [
        TOKEN,
        REDACT,
        STORAGE,
        fixture::STORAGE_HOST,
        std::str::from_utf8(REPORT).unwrap().trim(),
    ] {
        assert!(!stdout.contains(secret));
    }
    stdout
}

fn result(path: &Path, code: u8) -> Value {
    serde_json::from_str(&fetch(ID, path, "--json", code)).unwrap()
}

fn failed(value: Value, reason: &str) {
    assert_eq!(value["phase"], "fetch");
    assert_eq!(value["error"]["code"], reason);
    assert!(value["exit_code"].is_null());
    assert!(value["retrieval"].is_null());
    assert!(value["next_action"].is_string());
}

#[cfg(target_os = "linux")]
pub(in crate::actions) fn round_trip(
    endpoint: &Endpoint,
    id: &str,
    bytes: &[u8],
    receipt: &[u8],
    expected: &[(&str, &[u8], &str)],
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint {
        address: listener.local_addr().unwrap(),
        ..endpoint.clone()
    };
    let claim: Value =
        serde_json::from_slice(&fs::read(endpoint.journal.join(format!("{id}.claim"))).unwrap())
            .unwrap();
    let claimed = time::OffsetDateTime::from_unix_timestamp(claim["claimed_at"].as_i64().unwrap())
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let completed = || {
        let mut replies = timeline();
        let mut run: Value = serde_json::from_slice(&replies[0].body).unwrap();
        run["display_title"] = json!(format!("gh-offload {id}"));
        run["created_at"] = json!(claimed);
        replies[0] = Reply::json(RUN, run);
        replies
    };
    let (receipt_api, receipt_storage) = transfer(&serde_json::from_slice(receipt).unwrap());
    let replies: Vec<_> = completed()
        .into_iter()
        .chain(receipt_api)
        .chain(completed())
        .chain([listing(metadata(bytes)), redirect()])
        .chain(completed())
        .collect();
    serve_api(&endpoint, listener, replies, |endpoint| {
        let destination = endpoint.setup_home.join("public-results");
        storage_server(
            vec![receipt_storage, download(bytes)],
            |_| {},
            |address| {
                fixture::storage_scope(address, || {
                    let wait = || {
                        let output = invoke(&["wait", id, "--json"], 17);
                        let value: Value = serde_json::from_str(&output).unwrap();
                        assert_eq!(value["exit_code"], 17);
                        assert_eq!(value["collection"]["state"], "verified");
                    };
                    wait();
                    let before = journal_files(endpoint);
                    let value: Value =
                        serde_json::from_str(&fetch(id, &destination, "--jsonl", 0)).unwrap();
                    assert_eq!(value["phase"], "fetch");
                    assert_eq!(value["event"], "result");
                    assert_eq!(value["sequence"], 1);
                    assert_eq!(value["outcome"], "fetched");
                    assert!(value["exit_code"].is_null());
                    assert_eq!(value["retrieval"]["state"], "published");
                    assert_eq!(value["retrieval"]["artifact"]["name"], NAME);
                    for (path, contents, _) in expected {
                        let file = destination.join(path);
                        assert_eq!(fs::read(&file).unwrap(), *contents);
                        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
                    }
                    assert!(fetch(id, &destination, "", 0).contains("already at the destination"));
                    wait();
                    let mut after = journal_files(endpoint);
                    assert!(
                        after
                            .remove(std::ffi::OsStr::new(&format!("{id}.outputs")))
                            .is_some()
                    );
                    assert_eq!(before, after);
                });
            },
        );
    });
}

#[test]
fn fetch_rejects_unverified_jobs_or_artifact_metadata_before_transfer() {
    with_api_claim(false, vec![], None, Some(&outputs()), |endpoint| {
        failed(
            result(&endpoint.setup_home.join("out"), 3),
            "refresh_needs_binding",
        );
    });
    with_api(true, vec![], None, |endpoint| {
        failed(
            result(&endpoint.setup_home.join("out"), 3),
            "no_public_outputs",
        );
    });
    let incomplete = completed_with_outputs(
        "failure",
        "failure",
        Some(("success", "skipped", "failure")),
    );
    with_api_claim(
        true,
        incomplete,
        Some(TOKEN),
        Some(&outputs()),
        |endpoint| {
            failed(
                result(&endpoint.setup_home.join("out"), 3),
                "unverified_output_upload",
            );
        },
    );
    let bytes = archive(&manifest(), None, false);
    for (field, invalid, reason) in [
        ("expired", json!(true), "output_artifact_expired"),
        (
            "name",
            json!("gh-offload-outputs-v1-421-2.zip"),
            "output_artifact_missing",
        ),
        (
            "size_in_bytes",
            json!(65 * 1024 * 1024),
            "invalid_output_artifact",
        ),
        (
            "workflow_run",
            json!({
                "id": 422, "repository_id": 11, "head_repository_id": 11, "head_sha": SHA
            }),
            "invalid_output_artifact",
        ),
    ] {
        let mut item = metadata(&bytes);
        item[field] = invalid;
        let replies = timeline().into_iter().chain([listing(item)]).collect();
        with_api_claim(true, replies, Some(TOKEN), Some(&outputs()), |endpoint| {
            let destination = endpoint.setup_home.join("out");
            failed(result(&destination, 3), reason);
            assert!(!destination.exists());
        });
    }
    let limited = Reply::new(LIST, 429, "Retry-After: 30\r\n", REDACT);
    let replies = timeline().into_iter().chain([limited]).collect();
    with_api_claim(true, replies, Some(TOKEN), Some(&outputs()), |endpoint| {
        let response = result(&endpoint.setup_home.join("out"), 3);
        assert_eq!(response["error"]["retry_after_seconds"], 30);
        failed(response, "output_rate_limited");
    });
}

#[test]
fn fetch_rejects_invalid_transfers_and_manifest_members_without_publication() {
    let good = archive(&manifest(), None, false);
    let bad_digests = {
        let mut item = metadata(&good);
        item["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
        (item, good.clone())
    };
    let mut candidates = vec![bad_digests];
    let mutated = [
        ("/actor_id", json!("23")),
        ("/source_sha", json!(SHA)),
        (
            "/workflow_ref",
            json!(format!("{REPO}/{WORKFLOW_PATH}@refs/heads/other")),
        ),
        ("/schema_version", json!(2)),
        ("/files/0/path", json!("../escape")),
        ("/files/0/path", json!("/elsewhere")),
        ("/files/0/path", json!("build/unselected")),
        ("/files/0/entry", json!("file-02")),
        ("/files/0/sha256", json!("0".repeat(64))),
        ("/files/0/size_bytes", json!(64 * 1024 * 1024)),
    ];
    for (pointer, value) in mutated {
        let mut invalid = manifest();
        *invalid.pointer_mut(pointer).unwrap() = value;
        let bytes = archive(&invalid, None, false);
        candidates.push((metadata(&bytes), bytes));
    }
    let mut extra = manifest();
    extra["raw"] = json!(REDACT);
    let mut out_of_order = manifest();
    out_of_order["files"].as_array_mut().unwrap().swap(0, 1);
    let mut array_file = manifest();
    array_file["files"][0] = json!(["build/tool", "file-01", BINARY.len(), sha(BINARY)]);
    let mut duplicate_member = archive(&manifest(), Some("file-03"), false);
    for index in 0..duplicate_member.len() - 6 {
        if &duplicate_member[index..index + 7] == b"file-03" {
            duplicate_member[index + 6] = b'2';
        }
    }
    for bytes in [
        archive(&extra, None, false),
        archive(&out_of_order, None, false),
        archive(&array_file, None, false),
        archive(&manifest(), Some("../escape"), false),
        archive(&manifest(), None, true),
        duplicate_member,
    ] {
        candidates.push((metadata(&bytes), bytes));
    }
    for (item, bytes) in candidates {
        let replies = timeline()
            .into_iter()
            .chain([listing(item), redirect()])
            .collect();
        with_api_claim(true, replies, Some(TOKEN), Some(&outputs()), |endpoint| {
            let destination = endpoint.setup_home.join("out");
            let journal_before = journal_files(endpoint);
            storage_server(
                vec![download(&bytes)],
                |_| {},
                |address| {
                    fixture::storage_scope(address, || {
                        failed(result(&destination, 3), "invalid_output_artifact");
                    });
                },
            );
            assert!(!destination.exists());
            assert!(!endpoint.setup_home.join("escape").exists());
            assert_eq!(fs::read_dir(&endpoint.setup_home).unwrap().count(), 1);
            assert_eq!(journal_before, journal_files(endpoint));
        });
    }
}

#[test]
fn fetch_retries_a_partial_download_and_preserves_existing_destinations() {
    let bytes = archive(&manifest(), None, false);
    let replies = || {
        timeline()
            .into_iter()
            .chain([listing(metadata(&bytes)), redirect()])
    };
    with_api_claim(
        true,
        replies().chain(replies()).collect(),
        Some(TOKEN),
        Some(&outputs()),
        |endpoint| {
            let destination = endpoint.setup_home.join("out");
            fs::create_dir(&destination).unwrap();
            failed(result(&destination, 3), "output_destination_occupied");
            assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
            fs::remove_dir(&destination).unwrap();
            let mut interrupted = download(&bytes[..bytes.len() / 2]);
            interrupted.declared_length = Some(bytes.len());
            let before = journal_files(endpoint);
            storage_server(
                vec![interrupted, download(&bytes)],
                |_| {},
                |address| {
                    fixture::storage_scope(address, || {
                        failed(result(&destination, 3), "output_download_failed");
                        assert!(!destination.exists());
                        assert_eq!(journal_files(endpoint), before);
                        assert_eq!(result(&destination, 0)["retrieval"]["state"], "published");
                    });
                },
            );
            let after = journal_files(endpoint);
            fs::write(destination.join("report.xml"), "changed").unwrap();
            failed(result(&destination, 3), "output_destination_occupied");
            assert_eq!(
                fs::read(destination.join("report.xml")).unwrap(),
                b"changed"
            );
            assert_eq!(journal_files(endpoint), after);
            let sibling = endpoint.setup_home.join("linked");
            std::os::unix::fs::symlink(&destination, &sibling).unwrap();
            failed(result(&sibling, 3), "output_destination_occupied");
            assert!(sibling.symlink_metadata().unwrap().is_symlink());
            fs::write(destination.join("report.xml"), REPORT).unwrap();
            fs::write(destination.join("unrelated"), "keep").unwrap();
            failed(result(&destination, 3), "output_destination_occupied");
            assert_eq!(fs::read(destination.join("unrelated")).unwrap(), b"keep");
            fs::remove_file(destination.join("unrelated")).unwrap();
            assert_eq!(
                result(&destination, 0)["retrieval"]["state"],
                "already_verified"
            );
        },
    );
}

#[test]
fn concurrent_fetch_publishes_one_complete_destination() {
    let bytes = archive(&manifest(), None, false);
    let replies = || {
        timeline()
            .into_iter()
            .chain([listing(metadata(&bytes)), redirect()])
    };
    with_api_claim(
        true,
        replies().chain(replies()).collect(),
        Some(TOKEN),
        Some(&outputs()),
        |endpoint| {
            let destination = endpoint.setup_home.join("out");
            let (first_get, started) = mpsc::channel();
            let (second_get, arrived) = mpsc::channel();
            let arrived = std::sync::Mutex::new(arrived);
            storage_server(
                vec![download(&bytes), download(&bytes)],
                |index| {
                    if index == 0 {
                        first_get.send(()).unwrap();
                        arrived
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(8))
                            .unwrap();
                    } else {
                        second_get.send(()).unwrap();
                    }
                },
                |address| {
                    thread::scope(|scope| {
                        let launch = || {
                            endpoint.scope(|| {
                                fixture::storage_scope(address, || result(&destination, 0))
                            })
                        };
                        let first = scope.spawn(launch);
                        started.recv_timeout(Duration::from_secs(8)).unwrap();
                        assert!(!destination.exists());
                        let second = scope.spawn(launch);
                        let one = first.join().unwrap();
                        let two = second.join().unwrap();
                        let states = [
                            one["retrieval"]["state"].as_str(),
                            two["retrieval"]["state"].as_str(),
                        ];
                        assert!(states.contains(&Some("published")));
                        assert!(states.contains(&Some("already_verified")));
                    });
                },
            );
            assert_eq!(fs::read(destination.join("build/tool")).unwrap(), BINARY);
            assert_eq!(fs::read(destination.join("report.xml")).unwrap(), REPORT);
            assert_eq!(
                result(&destination, 0)["retrieval"]["state"],
                "already_verified"
            );
        },
    );
}

#[test]
fn fetch_preserves_a_destination_created_during_transfer_and_saved_evidence() {
    let bytes = archive(&manifest(), None, false);
    let mut different = metadata(&bytes);
    different["id"] = json!(999);
    let replies = timeline()
        .into_iter()
        .chain([listing(metadata(&bytes)), redirect()])
        .chain(timeline())
        .chain([listing(different)])
        .collect();
    with_api_claim(true, replies, Some(TOKEN), Some(&outputs()), |endpoint| {
        let late_destination = endpoint.setup_home.join("out");
        storage_server(
            vec![download(&bytes)],
            |_| {
                fs::create_dir(&late_destination).unwrap();
                fs::write(late_destination.join("unrelated"), "keep").unwrap();
            },
            |address| {
                fixture::storage_scope(address, || {
                    failed(result(&late_destination, 3), "output_destination_occupied");
                });
            },
        );
        assert_eq!(
            fs::read(late_destination.join("unrelated")).unwrap(),
            b"keep"
        );
        assert_eq!(fs::read_dir(&late_destination).unwrap().count(), 1);
        let prior = journal_files(endpoint);
        let other = endpoint.setup_home.join("other");
        failed(result(&other, 3), "output_evidence_conflict");
        assert!(!other.exists());
        assert_eq!(journal_files(endpoint), prior);
    });
}

#[test]
fn fetch_handles_sigint_during_storage_read() {
    const CHILD: &str = "GH_OFFLOAD_FETCH_SIGNAL_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "actions::observe::tests::fetch::fetch_handles_sigint_during_storage_read",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("running 1 test"));
        return;
    }
    let bytes = archive(&manifest(), None, false);
    let replies = timeline()
        .into_iter()
        .chain([listing(metadata(&bytes)), redirect()])
        .collect();
    with_api_claim(true, replies, Some(TOKEN), Some(&outputs()), |endpoint| {
        let path = endpoint.setup_home.join("out");
        let before = journal_files(endpoint);
        let mut reply = download(&bytes);
        reply.close = true;
        storage_server(
            vec![reply],
            |_| assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0),
            |address| {
                fixture::storage_scope(address, || {
                    let output = fetch(ID, &path, "--json", 130);
                    failed(serde_json::from_str(&output).unwrap(), "fetch_interrupted");
                });
            },
        );
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&endpoint.setup_home).unwrap().count(), 1);
        assert_eq!(journal_files(endpoint), before);
    });
}
