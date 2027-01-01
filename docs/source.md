# Check what a clean checkout would miss

Run this command inside a **trusted local Git worktree**, including from a subdirectory. Trust the Git executable, local configuration and any nested submodules. Supply the exact 40-hex commit SHA you intend to run. The commit and HEAD must already exist locally.

```sh
gh-offload source inspect --sha FULL_SHA
gh-offload source inspect --sha FULL_SHA --json
```

Inspection runs offline. It sends nothing, makes no source selection and never starts a job. It cannot verify that GitHub has the commit, determine a remote branch tip or tell whether anyone pushed a commit.

## Read the comparison

The first two lines identify the requested commit and local HEAD. The counts show how many commits each can reach that the other cannot reach in the local graph. A clean working tree can still have HEAD-only commits. These could include unpushed work. Shallow history can make the counts incomplete.

| Group in `source` | What it shows |
| --- | --- |
| `committed` | Changes from the requested tree to HEAD. A deletion here means the requested checkout still has that path. |
| `staged` | Changes from HEAD to the index. |
| `unstaged` | Changes from the index to the working tree. |
| `conflicts` | Unmerged paths that still need resolution. |
| `untracked` | Nonignored paths outside the index. |

Read the groups in order. A file can appear in several groups, and a later edit can undo an earlier one. Git reports exact renames with both names. A moved and edited file can appear as a deletion and an addition. A move outside the index can appear as a deletion and an untracked path. A changed submodule appears at its own path without a list of nested files.

If the commits differ or a group has entries, pause before running and choose one of the following.

1. Use GitHub's copy at the exact SHA, the default.
2. Include only reviewed files privately if an approved private transfer path is available. This command offers no transfer.
3. Stop.

For automation, exit 0 means the comparison completed. Check `source.decision_required` and `source.choices` in the versioned JSON result before proceeding. Exit 2 means inspection was refused or failed. Check `error.code` and `error.message`. A failure provides no usable comparison.

## Privacy and limits

Paths are repository-relative **display strings**. Control and non-ASCII bytes are escaped, including invalid UTF-8 bytes such as `\xff`. A literal backslash displays as `\\`. Treat the report as private if names are sensitive. It excludes file bodies, patches, symlink targets, commit messages, remote URLs and raw Git diagnostics. Git can read tracked files to determine whether they changed. The inspector only requests metadata and checks untracked file types without following final symlinks.

Use a stable checkout. Inspection rechecks HEAD but takes no locks to freeze concurrent edits. It follows Git status semantics, including sparse checkouts and assume-unchanged flags. It uses the worktree discovered from the current directory and disables optional index writes, Git transports, lazy fetches, prompts, hooks and filesystem monitors. System and global Git configuration and environment overrides such as `GIT_INDEX_FILE` are excluded. This can change the effect of custom global ignore rules and filters. Local clean or process filters configured in the inspected repository cause a refusal. Git can inspect dirty submodules using their own local configuration. Only use this with repositories whose configuration is safe to run offline.

Each Git stdout stream is limited to 1 MiB, each path to 4,096 bytes and each of the committed diff and local status to 4,096 records. Exceeding a limit fails the entire inspection. These bounds cover metadata read by the CLI. Git's own work depends on the size of the repository.
