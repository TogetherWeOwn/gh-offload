# Run independent public checks in a batch

On Unix, `gh-offload batch` schedules independent commands on the existing public Actions workflow. Each repository needs the [reviewed workflow and access required by public dispatch](cli.md). Use only published commits and commands whose arguments, logs and outputs can all be public. Each task must be disposable, with no secrets, lasting changes or private recovery needs.

## Preview a manifest

Save a UTF-8 JSON file such as `checks.json`. Replace the example repositories and commits with your own. Choose a fresh random request ID once for each intended execution and keep it in the file.

```json
{
  "schema_version": 1,
  "tasks": [
    {
      "request_id": "req_4b41580ca533468ea754839180c93528",
      "repo": "example/parser",
      "sha": "0123456789abcdef0123456789abcdef01234567",
      "argv": ["cargo", "test", "--locked"]
    },
    {
      "request_id": "req_ee62b0d1174745ca855bb20cb296a616",
      "repo": "example/tools",
      "sha": "abcdef0123456789abcdef0123456789abcdef01",
      "argv": ["printf", "%s\n", "spaces and $(literal)", ""]
    }
  ]
}
```

```sh
gh-offload batch --manifest checks.json --public --disposable \
  --ceiling 2 --headroom 1 --dry-run --json
```

The preview checks the entire file and local journal without writing claims, reading credentials or contacting GitHub. Here one new task is `ready` and the other stays `pending`. Existing bindings consume slots until checked online. An unbound claim requires recovery and holds new work. The preview cannot establish public visibility, permissions, workflow readiness or available GitHub quota.

* The file may contain 1 to 500 tasks and at most 4 MiB. Use exactly the fields shown. Unknown, duplicate and missing fields are errors.
* IDs are 32 hexadecimal digits with an optional `req_` prefix. IDs must be unique across the batch, including after normalizing case and prefix.
* Each task supplies its own GitHub.com `OWNER/PROJECT` and full 40-digit hexadecimal commit SHA.
* `argv` contains 1 to 64 literal strings, each at most 4096 UTF-8 bytes with no NUL. The executable must be nonempty and cannot start with `-`. The compact JSON array may use at most 7168 bytes to leave room for workflow metadata. There is no implicit shell. Batch reports omit the arguments.

## Submit and reconnect

Remove `--dry-run` only after reviewing every task. Both acknowledgements are required even for previews. `--offline` is accepted only with `--dry-run`.

```sh
gh-offload batch --manifest checks.json --public --disposable \
  --ceiling 2 --headroom 1 --timeout 900 --json
```

Set `--ceiling` to 1 through 500 and `--headroom` to a smaller nonnegative number (default 0). The difference limits outstanding runs for this invocation across all listed repositories. Allow room for other callers and CI. This local limit cannot reserve GitHub capacity or coordinate other invocations. The 500-task limit is an input bound. Live throughput is unverified.

Batch checks saved requests before admitting new work. It submits in manifest order and makes one API request at a time. GitHub may queue runs. Only terminal evidence for the bound attempt frees a slot. A failed command allows later independent work to proceed. Remote eligibility checks happen at each dispatch, so some checks can start before a later repository refuses a request.

An uncertain submission or unresolved observation holds new work. Batch can still collect other bound attempts. Before a task's first verified timeline, a missing run or jobs page gets up to three more reads after delays of 1, 2 and 4 seconds. A rate limit stops polling and submission, including when a successful response uses the last available API request. Check `stop_reason` for `rate_limited`. A terminal task keeps its verified outcome even if GitHub has no capacity left for further requests. Honor GitHub's retry delay before reconnecting. Ctrl-C or the local timeout (1 to 3600 seconds, default 300) detaches without cancelling runs. In-flight requests and recovery reads may finish after the deadline.

Repeat the command with the **same manifest, IDs and local journal**. Saved claims are reconciled without a second dispatch. Changing a claimed task's repository, SHA or arguments conflicts with the original request. Keep the journal intact. A different machine or data directory cannot deduplicate the original work. Use `gh-offload status REQUEST_ID` for a lost reply and `gh-offload wait REQUEST_ID` for a bound run.

## Read the result

`--json` writes one versioned report with capacity, counts and a `tasks` array in input order. `counts.admitted` includes all rows with a remote binding, including completed attempts. Each row gives the request ID, repository, SHA, scheduler state, remote attempt when known, outcome, collection status and exit code. A completed workflow alone cannot establish success. Look for `collection.state` equal to `verified` and inspect each `exit_code`. A missing numeric exit is `null`. A verified child exit of 130 is distinct from interrupting the local batch.

| Batch exit | Meaning |
| --- | --- |
| 0 | Preview succeeded or every task has a verified zero exit |
| 1 | All receipts verified and at least one task failed |
| 2 | Usage, manifest or dispatch refusal |
| 3 | Unresolved, incomplete or locally timed out |
| 130 | Local interrupt |
