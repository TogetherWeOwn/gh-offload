# Private storage for gh-offload

This optional Cloudflare Worker keeps task input, detailed output events, result files, and request metadata in the owner's private R2 bucket. It never runs commands or contacts a model. Deploying it leaves the existing CLI and workflows unchanged.

## Threat model

This service helps trusted jobs avoid accidental disclosure in public Actions logs. Pass only the random request ID through GitHub. The ID grants no access. GitHub still exposes run metadata. A reviewed launcher must disable tracing and debug output, capture both streams, and keep private data out of annotations, summaries, and artifacts. If private storage fails, stop the task.

This prototype supports a single owner and direct workflow dispatches. Use synthetic data until the launcher and the full disclosure tests pass. Give the OIDC permission only to the reviewed job. GitHub identifies the workflow run and attempt, but cannot distinguish processes inside that job.

## Bind a request to a run

1. As the owner, create the private request with the allowed repository, dispatch actor ID, workflow ref and reviewed commit.
2. Dispatch the reviewed workflow with only the opaque request ID and protocol version. Keep the owner token on the client.
3. Check GitHub's dispatch response against that approval. Bind the returned run ID and attempt 1 with the owner token. If attribution is uncertain, leave the input sealed. Never pick a run based on its title alone.
4. The job can now claim the input. If it arrives before binding, it receives HTTP 409. Retry with a deadline. An identical bind or claim can be retried after a lost response. A different run or a rerun cannot take over.
5. Finish all uploads before reporting completion. If a write is already underway, completion returns HTTP 409 with `upload_in_progress`. Confirm that every upload succeeded before retrying completion. Once completion has reserved the result, it rejects new writes with HTTP 409. Once complete, the job can only repeat that result. The owner can still download the results until expiry.

Each upload and completion creates a temporary empty R2 object before checking for operations of the other type. Uploads also check the request revision again before writing. If both sides register at once, both can receive HTTP 409. Retry the upload first. This relies on [consistent R2 listings](https://developers.cloudflare.com/r2/reference/consistency/) and adds storage operations per write. A hard shutdown or failed cleanup can strand a marker and block uploads or completion. The owner can delete the request after investigating. Use bounded retries for storage errors, including [write rate limits](https://developers.cloudflare.com/r2/platform/limits/).

## Deploy in your Cloudflare account

1. Sign in with Wrangler and open `services/storage/`. Use an account with Workers and R2 enabled.
2. In [wrangler.toml](wrangler.toml), set both comma-separated allow-lists. Empty lists deny access. Use numeric repository IDs and exact workflow refs on protected branches. For example, set `ALLOWED_REPOSITORY_IDS = "123456"` and `ALLOWED_WORKFLOW_REFS = "owner/repo/.github/workflows/offload.yml@refs/heads/main"`. The launcher must run directly in the approved workflow.
3. Generate a long random owner token in your password manager. Give it only to the owner's client and the Worker. Anyone with this token can read and delete every active request. Never send it to a runner or put it in a source file.
4. Run these commands. Enter the token at Wrangler's secret prompt.

```sh
npx wrangler r2 bucket create gh-offload-private
npx wrangler secret put OWNER_TOKEN
npx wrangler deploy
```

5. Use the HTTPS `workers.dev` URL that Wrangler prints. Keep the bucket private. Leave its `r2.dev` endpoint and custom domains disabled. Leave caching and body logging off. Use opaque output names because infrastructure logs can contain URLs.
6. Before sending private data, create a request with synthetic input. Bind it to the returned run, claim it in the trusted workflow, upload a test event and file, read both as the owner, and delete the request. Verify that an unauthenticated read fails and the public run contains no test data.

The default access period is 24 hours. Expiry blocks every request operation, including deletion. It does not erase R2 objects. Delete data through the API before expiry or arrange cleanup in R2. Choose a bucket lifecycle policy that preserves every request for its intended lifetime. Review storage and operation costs before use.

## Authenticate a workflow

Grant the reviewed GitHub-hosted job permission to request an OIDC token.

```yaml
permissions:
  id-token: write
```

In the launcher, request an ID token with the audience `gh-offload-storage`. If you change `OIDC_AUDIENCE`, use the same value here. This Node.js example keeps the token in memory.

```js
async function jobToken() {
  const url = new URL(process.env.ACTIONS_ID_TOKEN_REQUEST_URL);
  url.searchParams.set("audience", "gh-offload-storage");
  const response = await fetch(url, {
    headers: { Authorization: "Bearer " + process.env.ACTIONS_ID_TOKEN_REQUEST_TOKEN },
    redirect: "error",
  });
  if (!response.ok) throw new Error("oidc_unavailable");
  return (await response.json()).value;
}
```

Send the returned token to the Worker as `Authorization: Bearer <JWT>`. Request a fresh token before it expires. Keep both tokens and the claim response out of logs. The Worker verifies GitHub's RS256 signature, issuer, audience, timestamps with 60 seconds of leeway, runner environment, and allow-lists. It checks the [GitHub claims](https://docs.github.com/en/actions/reference/security/oidc) for the dispatch event, actor, branch, workflow, commit, run and attempt. A different reusable workflow cannot claim the input.

## API

All responses use `Cache-Control: no-store`. Use JSON except for file bytes. Errors contain only `{"error":"code"}`. Invalid credentials return 401, a conflicting run or attempt returns 409, expired requests return 410, and oversized payloads return 413.

### Owner

Send `Authorization: Bearer <OWNER_TOKEN>`. Each `<id>` is a random 128-bit value encoded as 32 lowercase hexadecimal digits.

| Method and path | Request and response |
| --- | --- |
| `POST /v1/requests` | Send numeric `repository_id` and `actor_id`, the full `workflow_ref`, a 40-character lowercase hex `workflow_sha`, an `input` object, and optional positive `ttl_hours`. Both allow-lists must match. The encoded input can occupy up to 1 MiB. Returns 201 with `{"request_id":"…"}`. |
| `POST /v1/requests/<id>/bind` | Send `{"run_id":"123456","run_attempt":"1"}`. Returns the saved binding. A different run gets 409. |
| `GET /v1/requests/<id>` | Returns `created_at`, `expires_at`, `repository_id`, `workflow_ref`, `bound`, `state`, `event_count`, and `outputs` (file names). The state starts as `pending`, becomes `bound` on owner approval and `running` on claim, and includes an `exit_code` field on completion. |
| `GET /v1/requests/<id>/events?after=0` | Returns `{events, next_after, complete}`. Each event has `seq`, `ts`, `stream`, and `data`. Gaps appear as inclusive `{gap_from, gap_to}` entries. |
| `GET /v1/requests/<id>/outputs/<name>` | Returns the stored bytes as `application/octet-stream`. |
| `DELETE /v1/requests/<id>` | Removes all objects under `requests/<id>/`. Retry if a concurrent state change returns 409. |

Each event page holds up to 500 events or 4 MiB of stored event bodies. Pass `next_after` as the next `after`. The default is zero. To check for late events, resume just before a reported gap. `complete` means the job reported a terminal state and the page reached the end of stored events. Gaps can remain.

### Job

Every call requires the job JWT. The Worker checks the repository and workflow against the request, then checks the run and attempt against the saved binding.

| Method and path | Request and response |
| --- | --- |
| `POST /v1/jobs/<id>/claim` | No body. Returns `{input}` only to the job the owner bound. The same identity can retry while running. |
| `PUT /v1/jobs/<id>/events/<seq>` | Send `{stream, data}` up to 256 KiB. Use positive integer sequence numbers across streams. An identical retry succeeds. A different event at the same sequence returns 409. |
| `PUT /v1/jobs/<id>/outputs/<name>` | Send up to 100 MiB of raw bytes. Use 1 to 100 ASCII letters, digits, dots, underscores, or hyphens. Avoid the URL path segments `.` and `..`. |
| `POST /v1/jobs/<id>/complete` | After uploads finish, send `state` (`succeeded`, `failed`, or `cancelled`) and an optional integer `exit_code`. Repeating the same result succeeds. |

## Run the local tests

Run `node --test` in this directory with Node.js 20 or later. Tests use an in-memory bucket and a generated RSA key. They require no account or installed packages. They do not verify a live Cloudflare deployment or public Actions logs.
