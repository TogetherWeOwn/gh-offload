# P0 checkpoint recovery

A failed task can leave a usable checkpoint without publishing its output. The [standalone Rust probe](../../experiments/recovery/) tests that claim with synthetic files in a temporary local store on Linux. The base, `a400234dcb6b577818ac2bb612d376fb6b25a0b5`, had no recovery executable to compare. This experiment takes no timing or cost measurements.

## What the probe checks

One generation contains a full copy of two fixture files and a completion record with their checksums. The writer reserves a new directory, writes both files, verifies their bytes, and renames the completion record into place last. A duplicate save cannot replace a generation. The restore checks the completion record and both files before creating a fresh destination. The source workspace has already been removed.

| Fixture | Expected private recovery result |
| --- | --- |
| Baseline and ordinary task failure | Generation 1 restores the baseline note and binary report. Generation 3 restores the final edits to both files after the child exits 17. |
| Interrupted save | Generation 3 contains a partial write and lacks a completion record. Generation 2 restores the milestone note and prior report. |
| Store outage | The save and restore both fail while the store is offline. Recovery creates no destination. After reconnect, generation 2 restores with a gap. |
| Corrupt or missing bytes | The newest completion record exists. A same-length binary edit fails the checksum, and a missing binary fails the read. Generation 2 restores in each case. |
| Unsaved final edits | Generation 3 was never written. Generation 2 restores. The final note and changed report are lost in this fixture. |

The failed and skipped saves leave the same recovery gap after the milestone. The private result records the restored generation and the rejected generation numbers and errors. The test supplies the expected final generation number separately from the store contents, so an absent generation can still be reported. The generation numbers express order. A real time gap needs a trusted attempt record and timestamps.

Process tests compare the entire public stdout and stderr. The task emits synthetic markers to both captured streams, including an annotation-shaped stderr line. Injected errors carry a separate synthetic marker. Stdout has only fixed task and recovery statuses, stderr is empty, and child exit 17 remains the process result in every task scenario. Invalid input returns only `probe_failed` and exits 1. The probe holds child output and errors in memory for assertions.

## Reproduce

Run the standalone suite from the checkout root through the router. No dependencies or network access are needed by the probe.

```sh
t3-route run recovery-test --task 1 --public -- cargo test --offline --locked --manifest-path experiments/recovery/Cargo.toml
```

The test suite runs the public executable for every scenario and reads the actual restored files for the private assertions. On probe commit `e6c4e75ff65365511d5127af243d06ee310280f0`, the router selected a local build slot. It returned exit 0 with four unit tests and one executable integration test passed, zero failures, and zero missing results. The integration test exercised eight invocations, including invalid input. Router log ID is `6772414a878c4d2c`.

## What needs live evidence

The local completion record uses a filesystem rename and a non-cryptographic checksum for accidental corruption. A live test must verify object-store conditional creation, interrupted multipart uploads, read-back integrity, attempts to access another request, and retention of the previous verified generation. The probe uses one writer, two fixed filenames, and a synthetic outage switch. It does not test power-loss durability, a hostile storage writer, or general workspace capture.

Use an approved fixture to stop a runner during a save and restore on a fresh runner with the caller offline. Verify exact run and attempt binding, the observed gap, and retry behavior after a real outage. Inspect public logs, debug logs, annotations, artifacts, and summaries as an ordinary reader. Verify authorized access separately. Compare the same cases on Cloudflare R2 and Amazon S3 before choosing a service.
