use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

mod changes;
pub(super) use changes::Change;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_RECORDS: usize = 4096;

#[derive(Debug, PartialEq)]
pub(super) struct Failure(pub &'static str, pub &'static str);

const WORKTREE: Failure = Failure(
    "worktree_required",
    "Run source inspect inside a trusted local Git worktree.",
);
const HEAD: Failure = Failure("head_required", "The worktree needs a local HEAD commit.");
const MISSING: Failure = Failure(
    "local_commit_required",
    "The requested SHA must identify a commit available locally. Check the full SHA.",
);
const GIT: Failure = Failure(
    "git_failed",
    "Git could not complete the offline comparison. Check local objects and worktree access.",
);
const INVALID: Failure = Failure(
    "invalid_git_metadata",
    "Could not safely interpret Git metadata. Inspection is incomplete.",
);
const LIMIT: Failure = Failure(
    "inspection_too_large",
    "Git metadata exceeds the inspection limit. No partial comparison is available.",
);

// Never forward Git diagnostics, repository overrides, tracing or credentials.
// The checkout (including local Git configuration and submodules) must be trusted.
fn git(args: &[&str], on_failure: Failure) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new("git");
    command.env_clear();
    for key in ["PATH", "SystemRoot", "HOME", "XDG_CONFIG_HOME"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "--no-pager",
            "-c",
            "credential.helper=",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.untrackedCache=false",
            // The status flag alone does not reach Git's submodule processes.
            "-c",
            "status.showUntrackedFiles=all",
            "-c",
            "diff.relative=false",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            Failure(
                "git_unavailable",
                "Could not start Git. Check the local Git installation.",
            )
        })?;

    let data = bounded(child.stdout.take().unwrap());
    if let Err(failure) = data {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failure);
    }
    if !child.wait().map_err(|_| GIT)?.success() {
        return Err(on_failure);
    }
    data
}

fn bounded(reader: impl Read) -> Result<Vec<u8>, Failure> {
    let mut data = Vec::new();
    reader
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| GIT)?;
    if data.len() > MAX_BYTES {
        return Err(LIMIT);
    }
    Ok(data)
}

fn head() -> Result<String, Failure> {
    let bytes = git(&["rev-parse", "--verify", "HEAD^{commit}"], HEAD)?;
    let hash = bytes.strip_suffix(b"\n").ok_or(INVALID)?;
    if hash.len() != 40 || !hash.iter().all(u8::is_ascii_hexdigit) {
        return Err(Failure(
            "unsupported_object_format",
            "Inspection requires a SHA-1 worktree.",
        ));
    }
    String::from_utf8(hash.to_vec()).map_err(|_| INVALID)
}

#[derive(Default)]
pub(super) struct Changes {
    pub committed: Vec<Change>,
    pub staged: Vec<Change>,
    pub unstaged: Vec<Change>,
    pub conflicts: Vec<Change>,
    pub untracked: Vec<Change>,
}

pub(super) struct Report {
    pub head: String,
    pub head_only: u64,
    pub base_only: u64,
    pub shallow: bool,
    pub changes: Changes,
}

pub(super) fn inspect(base: &str) -> Result<Report, Failure> {
    let context = git(
        &[
            "rev-parse",
            "--is-inside-work-tree",
            "--is-shallow-repository",
            "--show-cdup",
        ],
        WORKTREE,
    )?;
    let mut lines = std::str::from_utf8(&context).map_err(|_| INVALID)?.lines();
    if lines.next() != Some("true") {
        return Err(WORKTREE);
    }
    let shallow = lines.next().and_then(|s| s.parse().ok()).ok_or(INVALID)?;
    let root = Path::new(lines.next().ok_or(INVALID)?);
    let head_sha = head()?;
    // Check the actual object type. Peeling an annotated tag would silently
    // change the requested source identity.
    if git(&["cat-file", "-t", base], MISSING)? != b"commit\n" {
        return Err(MISSING);
    }
    // Even porcelain status may run a clean filter to refresh a stat entry.
    // Avoid executing one or silently changing how Git compares filtered files.
    let keys = git(&["config", "--null", "--name-only", "--list"], GIT)?;
    if keys.split(|&b| b == 0).any(|key| {
        key.starts_with(b"filter.") && (key.ends_with(b".clean") || key.ends_with(b".process"))
    }) {
        return Err(Failure(
            "external_filter",
            "Cannot inspect offline with a configured Git clean or process filter.",
        ));
    }

    let mut changes = Changes::default();
    let (base_only, head_only) = if base == head_sha {
        (0, 0)
    } else {
        let counts = git(
            &[
                "rev-list",
                "--left-right",
                "--count",
                &format!("{base}...{head_sha}"),
                "--",
            ],
            GIT,
        )?;
        let (left, right) = std::str::from_utf8(&counts)
            .map_err(|_| INVALID)?
            .trim_end()
            .split_once('\t')
            .ok_or(INVALID)?;
        let diff = git(
            &[
                "diff-tree",
                "-r",
                "--raw",
                "-z",
                "--no-commit-id",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=none",
                "-M100%",
                base,
                &head_sha,
                "--",
            ],
            GIT,
        )?;
        changes.committed = changes::committed(&diff)?;
        (
            left.parse().map_err(|_| INVALID)?,
            right.parse().map_err(|_| INVALID)?,
        )
    };

    let status = git(
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--no-branch",
            "--no-show-stash",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--find-renames=100%",
            "--",
        ],
        GIT,
    )?;
    changes::local(&status, root, &mut changes)?;
    if head()? != head_sha {
        return Err(Failure(
            "head_changed",
            "HEAD changed during inspection. Retry with a stable worktree.",
        ));
    }
    Ok(Report {
        head: head_sha,
        head_only,
        base_only,
        shallow,
        changes,
    })
}

pub(super) const CHOICES: [&str; 3] = [
    "Use GitHub's copy at the exact SHA (default).",
    "Include only reviewed files privately through an approved private path, if available.",
    "Stop.",
];

impl Report {
    pub fn decision_required(&self, base: &str) -> bool {
        self.head != base || self.groups().iter().any(|(_, entries)| !entries.is_empty())
    }

    fn groups(&self) -> [(&'static str, &[Change]); 5] {
        let changes = &self.changes;
        [
            ("Committed (requested SHA to HEAD)", &changes.committed),
            ("Staged (HEAD to index)", &changes.staged),
            ("Unstaged (index to working tree)", &changes.unstaged),
            ("Unresolved conflicts", &changes.conflicts),
            ("Nonignored untracked paths", &changes.untracked),
        ]
    }

    pub fn write(&self, base: &str, out: &mut impl Write) -> io::Result<()> {
        writeln!(out, "Requested GitHub checkout  {base}")?;
        writeln!(out, "Local HEAD                 {}", self.head)?;
        writeln!(
            out,
            "Offline. Remote branches, availability and push state are unknown."
        )?;
        writeln!(
            out,
            "Commits only on HEAD  {}    Commits only on the requested revision  {}",
            self.head_only, self.base_only
        )?;
        if self.shallow {
            writeln!(
                out,
                "Shallow history. Counts reflect only the available local graph."
            )?;
        }
        if !self.decision_required(base) {
            return writeln!(
                out,
                "HEAD matches the requested SHA. Git reports no local changes."
            );
        }
        if self.base_only > 0 {
            writeln!(
                out,
                "The requested history also includes commits outside local HEAD."
            )?;
        }
        writeln!(
            out,
            "A clean checkout at the requested SHA skips local edits and HEAD-only commits."
        )?;
        writeln!(out, "Changes by layer (later edits can undo earlier ones)")?;
        for (label, entries) in self.groups() {
            if !entries.is_empty() {
                writeln!(out, "{label} ({})", entries.len())?;
                for entry in entries {
                    write!(out, "  {} ", entry.status)?;
                    if let Some(old) = &entry.previous_path {
                        write!(out, "\"{old}\" -> ")?;
                    }
                    writeln!(out, "\"{}\" ({})", entry.path, entry.kind)?;
                }
            }
        }
        writeln!(out, "Choose before running. Inspection sends nothing.")?;
        for (index, choice) in CHOICES.iter().enumerate() {
            writeln!(out, "  {}. {choice}", index + 1)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_one_byte_past_the_limit() {
        let mut input = io::Cursor::new(vec![b'x'; MAX_BYTES + 32]);
        assert_eq!(bounded(&mut input), Err(LIMIT));
        assert_eq!(input.position(), MAX_BYTES as u64 + 1);
        assert_eq!(
            bounded(&input.get_ref()[..MAX_BYTES]).unwrap().len(),
            MAX_BYTES
        );
    }

    #[test]
    fn empty_commit_still_needs_a_decision() {
        let report = Report {
            head: "a".repeat(40),
            head_only: 1,
            base_only: 0,
            shallow: false,
            changes: Changes::default(),
        };
        assert!(report.decision_required(&"b".repeat(40)));
    }
}
