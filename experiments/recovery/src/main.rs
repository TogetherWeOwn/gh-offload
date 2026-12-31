use std::fs::{self, DirBuilder};
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const FILES: [&str; 2] = ["synthetic-private-note", "report.bin"];
const ERROR_MARKER: &str = "SYNTHETIC_PRIVATE_ERROR";
const BASELINE: u32 = 1;
const MILESTONE: u32 = 2;
const EXIT_CHECKPOINT: u32 = 3;

struct Snapshot([Vec<u8>; 2]);

impl Snapshot {
    fn read(path: &Path) -> io::Result<Self> {
        Ok(Self([
            fs::read(path.join(FILES[0]))?,
            fs::read(path.join(FILES[1]))?,
        ]))
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        for (name, bytes) in FILES.into_iter().zip(&self.0) {
            fs::write(path.join(name), bytes)?;
        }
        Ok(())
    }

    fn completion(&self) -> Vec<u8> {
        self.0
            .iter()
            .flat_map(|bytes| checksum(bytes).to_le_bytes())
            .collect()
    }
}

// FNV-1a is enough to detect the injected accidental corruption in this fixture.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

struct Store {
    root: PathBuf,
    offline: bool,
}

impl Store {
    fn generation(&self, version: u32) -> io::Result<PathBuf> {
        if self.offline {
            return Err(io::Error::other(ERROR_MARKER));
        }
        Ok(self.root.join(version.to_string()))
    }

    fn save(&self, version: u32, work: &Path, interrupt: bool) -> io::Result<()> {
        let path = self.generation(version)?;
        let snapshot = Snapshot::read(work)?;
        fs::create_dir(&path)?;
        if interrupt {
            fs::write(path.join(FILES[0]), &snapshot.0[0][..1])?;
            return Err(io::Error::new(ErrorKind::Interrupted, ERROR_MARKER));
        }
        snapshot.write(&path)?;
        if Snapshot::read(&path)?.0 != snapshot.0 {
            return Err(io::Error::new(ErrorKind::InvalidData, ERROR_MARKER));
        }
        fs::write(path.join("completion.tmp"), snapshot.completion())?;
        fs::rename(path.join("completion.tmp"), path.join("complete"))
    }

    fn verified(&self, version: u32) -> io::Result<Snapshot> {
        let path = self.generation(version)?;
        let completion = match fs::read(path.join("complete")) {
            Err(error) if error.kind() == ErrorKind::NotFound && path.try_exists()? => {
                return Err(io::Error::new(ErrorKind::Interrupted, error));
            }
            result => result?,
        };
        let snapshot = Snapshot::read(&path).map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                io::Error::new(ErrorKind::UnexpectedEof, error)
            } else {
                error
            }
        })?;
        if snapshot.completion() != completion {
            return Err(io::Error::new(ErrorKind::InvalidData, ERROR_MARKER));
        }
        Ok(snapshot)
    }

    fn restore(&self, latest: u32, destination: &Path) -> io::Result<Recovery> {
        let mut rejected = Vec::new();
        for version in (BASELINE..=latest).rev() {
            match self.verified(version) {
                Ok(snapshot) => {
                    fs::create_dir(destination)?;
                    snapshot.write(destination)?;
                    return Ok(Recovery {
                        restored: Some(version),
                        rejected,
                    });
                }
                Err(error) => rejected.push((version, error)),
            }
        }
        Ok(Recovery {
            restored: None,
            rejected,
        })
    }
}

struct Recovery {
    restored: Option<u32>,
    rejected: Vec<(u32, io::Error)>,
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let path = std::env::temp_dir().join(format!(
            "recovery-probe-{}-{}",
            std::process::id(),
            now.as_nanos()
        ));
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
enum Scenario {
    Saved,
    Interrupted,
    Offline,
    OfflineRetry,
    Corrupt,
    Missing,
    Gap,
}

struct Attempt {
    task: Output,
    save_error: Option<io::Error>,
}

fn prepare(root: &Path) -> io::Result<(Store, PathBuf)> {
    let store = Store {
        root: root.join("store"),
        offline: false,
    };
    fs::create_dir(&store.root)?;
    let work = root.join("work");
    fs::create_dir(&work)?;
    Snapshot([b"baseline\n".to_vec(), vec![0, 1, 255]]).write(&work)?;
    store.save(BASELINE, &work, false)?;
    fs::write(work.join(FILES[0]), b"milestone\n")?;
    store.save(MILESTONE, &work, false)?;
    Ok((store, work))
}

fn run_task(store: &mut Store, work: &Path, scenario: Scenario) -> io::Result<Attempt> {
    let task = Command::new("sh")
        .args([
            "-c",
            r#"printf 'final edit\n' > "$1" &&
               printf '\000\002\377' > "$2" || exit 1
               printf 'SYNTHETIC_PRIVATE_STDOUT\n'
               printf '::error::SYNTHETIC_PRIVATE_STDERR\n' >&2
               exit 17"#,
            "fixture",
            FILES[0],
            FILES[1],
        ])
        .current_dir(work)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()?;
    if task.status.code() != Some(17) {
        return Err(io::Error::other(ERROR_MARKER));
    }

    store.offline = matches!(scenario, Scenario::Offline | Scenario::OfflineRetry);
    let save_error = match scenario {
        Scenario::Gap => None,
        Scenario::Interrupted | Scenario::Offline | Scenario::OfflineRetry => store
            .save(
                EXIT_CHECKPOINT,
                work,
                matches!(scenario, Scenario::Interrupted),
            )
            .err(),
        _ => {
            store.save(EXIT_CHECKPOINT, work, false)?;
            None
        }
    };
    store.offline = matches!(scenario, Scenario::Offline);

    // Fault injector changes store contents outside the immutable save interface.
    match scenario {
        Scenario::Corrupt => fs::write(
            store.generation(EXIT_CHECKPOINT)?.join(FILES[1]),
            [0, 9, 255],
        )?,
        Scenario::Missing => fs::remove_file(store.generation(EXIT_CHECKPOINT)?.join(FILES[1]))?,
        _ => {}
    }
    fs::remove_dir_all(work)?;
    Ok(Attempt { task, save_error })
}

enum PublicStatus {
    Recovered,
    RecoveryGap,
    Unavailable,
    ProbeFailed,
}

impl PublicStatus {
    fn line(self) -> &'static str {
        match self {
            Self::Recovered => "task_failed\nrecovered",
            Self::RecoveryGap => "task_failed\nrecovery_gap",
            Self::Unavailable => "task_failed\nrecovery_unavailable",
            Self::ProbeFailed => "probe_failed",
        }
    }
}

fn probe(scenario: Scenario) -> io::Result<(u8, PublicStatus)> {
    let scratch = Scratch::new()?;
    let (mut store, work) = prepare(&scratch.0)?;
    let Attempt { task, save_error } = run_task(&mut store, &work, scenario)?;
    drop(save_error);
    let recovery = store.restore(EXIT_CHECKPOINT, &scratch.0.join("restored"))?;
    let status = match recovery.restored {
        Some(EXIT_CHECKPOINT) if recovery.rejected.is_empty() => PublicStatus::Recovered,
        Some(_) => PublicStatus::RecoveryGap,
        None => PublicStatus::Unavailable,
    };
    Ok((task.status.code().unwrap_or(1) as u8, status))
}

fn main() -> ExitCode {
    let scenario = match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|arg| arg.to_str())
    {
        Some("saved") => Some(Scenario::Saved),
        Some("interrupted") => Some(Scenario::Interrupted),
        Some("offline") => Some(Scenario::Offline),
        Some("offline-retry") => Some(Scenario::OfflineRetry),
        Some("corrupt") => Some(Scenario::Corrupt),
        Some("missing") => Some(Scenario::Missing),
        Some("gap") => Some(Scenario::Gap),
        _ => None,
    };
    let (exit, status) = scenario
        .and_then(|scenario| probe(scenario).ok())
        .unwrap_or((1, PublicStatus::ProbeFailed));
    println!("{}", status.line());
    ExitCode::from(exit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_files(destination: &Path, note: &[u8], report: &[u8]) {
        assert_eq!(
            fs::read(destination.join("synthetic-private-note")).unwrap(),
            note
        );
        assert_eq!(fs::read(destination.join("report.bin")).unwrap(), report);
        assert_eq!(fs::read_dir(destination).unwrap().count(), 2);
    }

    #[test]
    fn restores_baseline_and_final_bytes_without_original_workspace() {
        let scratch = Scratch::new().unwrap();
        let (mut store, work) = prepare(&scratch.0).unwrap();
        let attempt = run_task(&mut store, &work, Scenario::Saved).unwrap();
        assert_eq!(attempt.task.status.code(), Some(17));
        assert_eq!(attempt.task.stdout, b"SYNTHETIC_PRIVATE_STDOUT\n");
        assert_eq!(attempt.task.stderr, b"::error::SYNTHETIC_PRIVATE_STDERR\n");
        assert!(attempt.save_error.is_none());
        assert!(!work.exists());

        let baseline = scratch.0.join("baseline");
        let final_restore = scratch.0.join("final");
        let recovered = store.restore(1, &baseline).unwrap();
        assert_eq!(recovered.restored, Some(1));
        assert!(recovered.rejected.is_empty());
        assert_files(&baseline, b"baseline\n", &[0, 1, 255]);
        let recovered = store.restore(3, &final_restore).unwrap();
        assert_eq!(recovered.restored, Some(3));
        assert!(recovered.rejected.is_empty());
        assert_files(&final_restore, b"final edit\n", &[0, 2, 255]);
    }

    #[test]
    fn partial_corrupt_missing_and_unsaved_generations_report_the_gap() {
        for (scenario, reason) in [
            (Scenario::Interrupted, ErrorKind::Interrupted),
            (Scenario::Corrupt, ErrorKind::InvalidData),
            (Scenario::Missing, ErrorKind::UnexpectedEof),
            (Scenario::Gap, ErrorKind::NotFound),
        ] {
            let scratch = Scratch::new().unwrap();
            let (mut store, work) = prepare(&scratch.0).unwrap();
            let attempt = run_task(&mut store, &work, scenario).unwrap();
            if matches!(scenario, Scenario::Interrupted) {
                let error = attempt.save_error.unwrap();
                assert_eq!(error.kind(), ErrorKind::Interrupted);
                assert_eq!(error.to_string(), ERROR_MARKER);
            }

            let destination = scratch.0.join("restored");
            let recovered = store.restore(3, &destination).unwrap();
            assert_eq!(recovered.restored, Some(2));
            assert_eq!(recovered.rejected.len(), 1);
            assert_eq!(recovered.rejected[0].0, 3);
            assert_eq!(recovered.rejected[0].1.kind(), reason);
            assert_files(&destination, b"milestone\n", &[0, 1, 255]);
        }
    }

    #[test]
    fn outage_refuses_restore_then_recovers_prior_work_on_reconnect() {
        let scratch = Scratch::new().unwrap();
        let (mut store, work) = prepare(&scratch.0).unwrap();
        let attempt = run_task(&mut store, &work, Scenario::Offline).unwrap();
        assert_eq!(attempt.save_error.unwrap().to_string(), ERROR_MARKER);
        let destination = scratch.0.join("restored");
        let recovered = store.restore(3, &destination).unwrap();
        assert_eq!(recovered.restored, None);
        assert_eq!(recovered.rejected.len(), 3);
        assert!(recovered
            .rejected
            .iter()
            .all(|(_, cause)| cause.to_string() == ERROR_MARKER));
        assert!(!destination.exists());

        let reconnected = Store {
            offline: false,
            ..store
        };
        let recovered = reconnected.restore(3, &destination).unwrap();
        assert_eq!(recovered.restored, Some(2));
        assert_eq!(recovered.rejected.len(), 1);
        assert_eq!(recovered.rejected[0].0, 3);
        assert_files(&destination, b"milestone\n", &[0, 1, 255]);
    }

    #[test]
    fn completed_generations_cannot_be_replaced() {
        let scratch = Scratch::new().unwrap();
        let (store, work) = prepare(&scratch.0).unwrap();
        let error = store.save(1, &work, false).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        let destination = scratch.0.join("restored");
        store.restore(1, &destination).unwrap();
        assert_files(&destination, b"baseline\n", &[0, 1, 255]);
    }
}
