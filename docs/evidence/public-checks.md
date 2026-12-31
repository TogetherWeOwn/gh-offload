# Public trials on GitHub Actions

These trials used synthetic commands in [the public fixture](https://github.com/TogetherWeOwn/boat-offload-canary) and public coding assignments in this project. They establish the results below for the tested commits. They do not measure throughput, cost, cache reuse, private recovery or subscription isolation.

## Snapshot and selected files

[Run 52951103587](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52951103587) used commit `d1217917dd0069afe0de573369d619f5f3badb67` and native snapshot `sha256:f04d85a7c8e84bc3263cac6f815e520928007ced23eab6352259e43115faf424`.

Setup wrote `fixture ready` and a check read it back. The command appended bytes 0 and 255 to the text in a selected output. The receipt verified exit 0. The downloaded file contained the expected 15 bytes with SHA-256 `735c5de880d9c873c767d1f77ea1a4d93ec84c5fbc537f5466e7cf6782fab174`. Fetching to the same destination again returned `already_verified`.

Repeating the exact request returned the same run. Immediately after dispatch, the first wait could not see the attempt. A later wait with the same request ID found it. Keep the local journal and reconnect when a read fails.

## Cancellation and batches

These trials used commit `889ec39ef62bfe949f9ef05ff6b52c7fd454c1ec`.

- [Cancellation](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52954994248) exposed a flag placement mistake. Appending `--dry-run` after `--` passed it to Python and submitted the authorized sleep command. Reusing the ID with different arguments returned `submission_conflict`. Reconnecting found the original run. After an explicit run cancellation, wait returned 130 and `cancelled` with no known child exit.
- A batch used a ceiling of three and reserved one slot. The [first task](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52955825759) checked a literal wildcard and empty argument and exited 0. The [second task](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52955840262) intentionally exited 17. Both receipts verified. The batch exited 1. Repeating the manifest with the same journal returned both original run IDs and exit codes.

For a new trial, put `--dry-run` before the command delimiter, verify the preview and review all public inputs. Follow the [command guide](../cli.md) or [batch guide](../batch.md). A batch ceiling applies to one invocation. Two completed tasks do not demonstrate 500 concurrent runners.

## Public Codex assignments

The [source inspection](https://github.com/TogetherWeOwn/gh-offload/actions/runs/52948043590) and [container setup](https://github.com/TogetherWeOwn/gh-offload/actions/runs/52952566676) assignments returned patches. A [separate assignment](https://github.com/TogetherWeOwn/gh-offload/actions/runs/52945084029) returned a 15-file patch. Fetching it again outside the project produced identical files, and the patch passed `git apply --check` against its base. Review the patch and run the relevant tests before using it. A command requiring approval can fail in a noninteractive session. Check the reply and diagnostics for omitted steps even after a zero exit.
