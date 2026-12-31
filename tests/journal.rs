#![cfg(unix)]

use gh_offload::journal::{Claim, ClaimError, ClaimStatus, Id, Journal};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Barrier;
use std::thread;

fn fresh_claim() -> Claim {
    Claim {
        request_id: Id::generate().unwrap(),
        intent_id: Id::generate().unwrap(),
    }
}

#[test]
fn simultaneous_claims_grant_exactly_one_caller_permission() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("requests");
    let claim = fresh_claim();
    let start = Barrier::new(8);
    let statuses = thread::scope(|scope| {
        (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    Journal::open(&path).unwrap().claim(claim).unwrap()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == ClaimStatus::Acquired)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == ClaimStatus::Existing)
            .count(),
        7
    );
    let altered = Claim {
        intent_id: Id::generate().unwrap(),
        ..claim
    };
    assert!(matches!(
        Journal::open(&path).unwrap().claim(altered),
        Err(ClaimError::Conflict)
    ));
    let entries = fs::read_dir(&path)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        entries[0].metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let expected = format!("v1 {}\n", claim.intent_id);
    assert!(fs::read_to_string(entries[0].path()).unwrap() == expected);
}

#[test]
fn abandoned_staging_is_ignored_and_a_claim_survives_abrupt_exit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("requests");
    let claim = fresh_claim();
    Journal::open(&path).unwrap();
    fs::write(path.join(".tmp-interrupted"), b"v1 incomplete").unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .args(["--exact", "claim_then_exit"])
        .env("JOURNAL_FIXTURE_PATH", &path)
        .env("JOURNAL_FIXTURE_REQUEST", claim.request_id.to_string())
        .env("JOURNAL_FIXTURE_INTENT", claim.intent_id.to_string())
        .output()
        .unwrap()
        .status;
    assert_eq!(status.code(), Some(17));
    assert_eq!(
        Journal::open(&path).unwrap().claim(claim).unwrap(),
        ClaimStatus::Existing
    );
}

#[test]
fn claim_then_exit() {
    let Some(path) = std::env::var_os("JOURNAL_FIXTURE_PATH") else {
        return;
    };
    let claim = Claim {
        request_id: std::env::var("JOURNAL_FIXTURE_REQUEST")
            .unwrap()
            .parse()
            .unwrap(),
        intent_id: std::env::var("JOURNAL_FIXTURE_INTENT")
            .unwrap()
            .parse()
            .unwrap(),
    };
    let journal = Journal::open(std::path::Path::new(&path)).unwrap();
    assert_eq!(journal.claim(claim).unwrap(), ClaimStatus::Acquired);
    std::process::exit(17);
}

#[test]
fn damaged_or_linked_claims_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("requests");
    let claim = fresh_claim();
    let journal = Journal::open(&path).unwrap();
    let record_path = path.join(format!("{}.claim", claim.request_id));
    let other_path = dir.path().join("other");
    fs::write(&other_path, b"staged").unwrap();
    std::os::unix::fs::symlink(&other_path, &record_path).unwrap();
    assert!(matches!(
        journal.claim(claim),
        Err(ClaimError::UnreadableClaim)
    ));
    fs::remove_file(&record_path).unwrap();
    fs::write(&record_path, b"v1 incomplete").unwrap();
    fs::set_permissions(&record_path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(
        journal.claim(claim),
        Err(ClaimError::UnreadableClaim)
    ));
}
