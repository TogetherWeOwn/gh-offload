# Schedule independent public commands

Apply the public checks guide to each task. Use published commits and the reviewed public workflow. Keep agent work, snapshots and dependent tasks out of this manifest. Review the cost and ceiling across all callers. This scheduler limits one invocation.

Create a private local JSON file with one to 500 entries. Generate a fresh 32-digit hexadecimal request ID per intended execution, then retain it. Replace the sample repository, SHA, and ID before use.

```json
{"schema_version":1,"tasks":[{"request_id":"req_0123456789abcdef0123456789abcdef","repo":"OWNER/NAME","sha":"FULL_SHA","argv":["cargo","test","--locked"]}]}
```

```sh
gh-offload batch --manifest checks.json --public --disposable \
  --ceiling 2 --headroom 1 --dry-run --json
```

The example leaves one slot for other work. Preview validates the file locally. Check workflow eligibility separately. With authorization for every task, remove `--dry-run` to submit. Preserve the journal and rerun the same manifest to reconnect after interruption. Never resubmit an uncertain task with a fresh ID. Respect rate limits. Check each row's collection state and exit code before reporting success.
