use std::fs;
use std::path::Path;
#[cfg(not(unix))]
use std::str;

use super::{Changes, Failure, INVALID, LIMIT, MAX_RECORDS};

#[derive(Debug)]
pub(in crate::source) struct Change {
    pub status: &'static str,
    pub path: String,
    pub previous_path: Option<String>,
    pub kind: &'static str,
}

// Git paths are bytes. Escape even literal backslashes so a filename that
// spells an escape can never be confused with the byte it represents.
fn display(path: &[u8]) -> Result<String, Failure> {
    if path.is_empty() {
        return Err(INVALID);
    }
    if path.len() > 4096 {
        return Err(LIMIT);
    }
    Ok(path.escape_ascii().to_string())
}

fn kind(old: &[u8], new: &[u8]) -> Result<&'static str, Failure> {
    match (old, new) {
        (_, b"160000") | (b"160000", _) => Ok("submodule"),
        (_, b"120000") | (b"120000", _) => Ok("symlink"),
        (_, b"100755") | (b"100755", b"000000") => Ok("executable"),
        (_, b"100644") | (b"100644", b"000000") => Ok("file"),
        _ => Err(INVALID),
    }
}

fn untracked_kind(root: &Path, path: &[u8]) -> Result<&'static str, Failure> {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(path))
    };
    #[cfg(not(unix))]
    let path = Path::new(str::from_utf8(path).map_err(|_| INVALID)?);

    if path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(INVALID);
    }
    let metadata = fs::symlink_metadata(root.join(path)).map_err(|_| {
        Failure(
            "path_unavailable",
            "An untracked path is unavailable. Check the worktree and retry.",
        )
    })?;
    Ok(if metadata.is_symlink() {
        "symlink"
    } else if metadata.is_file() {
        "file"
    } else if metadata.is_dir() {
        "directory"
    } else {
        "special"
    })
}

fn status(code: u8) -> Result<&'static str, Failure> {
    match code {
        b'A' => Ok("added"),
        b'D' => Ok("deleted"),
        b'M' => Ok("modified"),
        b'T' => Ok("type_changed"),
        b'R' => Ok("renamed"),
        b'C' => Ok("copied"),
        _ => Err(INVALID),
    }
}

fn records(data: &[u8]) -> Result<impl Iterator<Item = &[u8]>, Failure> {
    if !data.is_empty() && !data.ends_with(&[0]) {
        return Err(INVALID);
    }
    Ok(data
        .split_inclusive(|&b| b == 0)
        .map(|field| &field[..field.len() - 1]))
}

pub(super) fn committed(data: &[u8]) -> Result<Vec<Change>, Failure> {
    let mut fields = records(data)?;
    let mut result = Vec::new();
    while let Some(header) = fields.next() {
        if result.len() >= MAX_RECORDS {
            return Err(LIMIT);
        }
        // --raw -z emits a mode/hash header, then old and new names for renames.
        let parts: Vec<_> = header
            .strip_prefix(b":")
            .ok_or(INVALID)?
            .splitn(5, |&b| b == b' ')
            .collect();
        let [old, new, _, _, code] = parts[..] else {
            return Err(INVALID);
        };
        let code = *code.first().ok_or(INVALID)?;
        let mut next = || display(fields.next().ok_or(INVALID)?);
        result.push(Change {
            status: status(code)?,
            previous_path: matches!(code, b'R' | b'C').then(&mut next).transpose()?,
            path: next()?,
            kind: kind(old, new)?,
        });
    }
    Ok(result)
}

pub(super) fn local(data: &[u8], root: &Path, changes: &mut Changes) -> Result<(), Failure> {
    let mut records = records(data)?;
    let mut count = 0;
    while let Some(record) = records.next() {
        count += 1;
        if count > MAX_RECORDS {
            return Err(LIMIT);
        }
        if let Some(path) = record.strip_prefix(b"? ") {
            changes.untracked.push(Change {
                status: "untracked",
                path: display(path)?,
                previous_path: None,
                kind: untracked_kind(root, path)?,
            });
            continue;
        }
        // Porcelain v2 uses fixed numbers of space-delimited fields. The
        // remainder (including any leading spaces) belongs to the path.
        let n = match record.first() {
            Some(b'1') => 9,
            Some(b'2') => 10,
            Some(b'u') => 11,
            _ => return Err(INVALID),
        };
        let parts: Vec<_> = record.splitn(n, |&b| b == b' ').collect();
        if parts.len() != n {
            return Err(INVALID);
        }
        let path = display(parts[n - 1])?;
        if parts[0] == b"u" {
            changes.conflicts.push(Change {
                status: "unmerged",
                path,
                previous_path: None,
                kind: kind(parts[3], parts[6]).unwrap_or("conflict"),
            });
            continue;
        }
        let [x, y] = *parts[1] else {
            return Err(INVALID);
        };
        // Status reverses the order used in diff-tree: destination first.
        let mut old_path = if parts[0] == b"2" {
            Some(display(records.next().ok_or(INVALID)?)?)
        } else {
            None
        };
        let staged_move = matches!(x, b'R' | b'C');
        let unstaged_move = matches!(y, b'R' | b'C');
        if (staged_move || unstaged_move) != old_path.is_some() || (x, y) == (b'.', b'.') {
            return Err(INVALID);
        }
        if x != b'.' {
            changes.staged.push(Change {
                status: status(x)?,
                path: if unstaged_move {
                    old_path.clone().ok_or(INVALID)?
                } else {
                    path.clone()
                },
                previous_path: if staged_move { old_path.take() } else { None },
                kind: kind(parts[3], parts[4])?,
            });
        }
        if y != b'.' {
            changes.unstaged.push(Change {
                status: status(y)?,
                path,
                previous_path: old_path,
                kind: kind(parts[4], parts[5])?,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_control_bytes_and_preserves_distinct_names() {
        assert_eq!(display(b"\xff\t\n\x1b").unwrap(), r"\xff\t\n\x1b");
        assert_ne!(display(b"\xff"), display(br"\xff"));
        assert_ne!(display(b"\xfe"), display(b"\xff"));
        assert_eq!(display(&[b'a'; 4097]), Err(LIMIT));
    }

    #[test]
    fn rename_order_depends_on_the_git_format() {
        let diff = committed(b":120000 120000 a b R100\0old\0 new\0").unwrap();
        assert_eq!(diff[0].kind, "symlink");
        let mut changes = Changes::default();
        local(
            b"2 RM N... 120000 120000 120000 a b R100  new\0old\0",
            Path::new(""),
            &mut changes,
        )
        .unwrap();
        for change in [&diff[0], &changes.staged[0]] {
            assert_eq!(change.path, " new");
            assert_eq!(change.previous_path.as_deref(), Some("old"));
            assert_eq!(change.status, "renamed");
        }
        assert_eq!(changes.unstaged[0].path, " new");
        assert_eq!(changes.unstaged[0].previous_path, None);
    }

    #[test]
    fn intent_to_add_can_pair_with_an_unstaged_deletion() {
        let mut changes = Changes::default();
        local(
            b"2 .R N... 100644 100644 100644 a b R100 new\0old\0",
            Path::new(""),
            &mut changes,
        )
        .unwrap();
        assert!(changes.staged.is_empty());
        assert_eq!(changes.unstaged[0].previous_path.as_deref(), Some("old"));
        assert_eq!(changes.unstaged[0].path, "new");
    }

    #[test]
    fn conflicts_are_separate_from_staged_changes() {
        let mut changes = Changes::default();
        local(
            b"u UU N... 100644 100644 100644 100644 a b c file\0",
            Path::new(""),
            &mut changes,
        )
        .unwrap();
        assert_eq!(changes.conflicts[0].path, "file");
        assert!(changes.staged.is_empty());
    }

    #[test]
    fn rejects_incomplete_or_excessive_records() {
        for input in [
            &b"1 .M"[..],
            b"2 R. N... 100644 100644 100644 a b R100 new\0",
            b"? \0",
            b"unknown\0",
        ] {
            assert_eq!(
                local(input, Path::new(""), &mut Changes::default()),
                Err(INVALID)
            );
        }
        assert_eq!(
            committed(b":100644 100644 a b R100\0old\0").unwrap_err(),
            INVALID
        );
        let many = b":100644 100644 a b M\0file\0".repeat(MAX_RECORDS + 1);
        assert_eq!(committed(&many).unwrap_err(), LIMIT);
    }
}
