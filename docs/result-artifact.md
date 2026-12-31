# Public result artifact reader

Use `gh_offload::actions::artifacts::PublicResultBinding::new(repository,
repository_id, workflow_head_sha, run_id, attempt)` with an approved public
workflow run. Pass the workflow run's HEAD SHA, which can differ from the
commit the job checked out. The repository and HEAD repository must have the
same verified ID. The caller establishes the public repository, workflow,
run, and attempt before creating the binding.

Call `read_public_result(&binding, token)` with an existing credential that
can read Actions metadata for the repository. It returns `VerifiedArtifact`
with the artifact ID, name, ZIP length, SHA-256 digest, and raw `result.json`
bytes. Pass those bytes to the result protocol validator. A matching digest
checks the transfer. It cannot establish that the job reported a truthful
exit status. An `ArtifactError` leaves receipt evidence unknown. Respect
`RateLimited { retry_after }` before trying again.

## Read limits

The reader requires a complete run-scoped listing with unique artifact IDs
and exactly one `gh-offload-result-v1-<run_id>-<attempt>` match. Both numbers
use canonical positive decimal. It checks GitHub's run, repository,
HEAD repository, SHA, expiry, reported ZIP length, and digest. The listing
allows five pages of 20 artifacts and 128 KiB per page. Each request has a
five-second timeout.

GitHub supplies a short-lived redirect for the identified artifact. The
reader makes one credential-free HTTPS GET to an allowed storage host and
rejects further redirects. The allowlist includes the GitHub results
receiver and only the numbered Azure storage accounts listed by GitHub at
implementation time. GitHub can expand this list. An unfamiliar host leaves
the receipt unknown until the list is updated.
[GitHub artifact API](https://docs.github.com/en/rest/actions/artifacts?apiVersion=2026-03-10)
and [GitHub Actions storage endpoints](https://blog.github.com/changelog/2026-10-22-meta-api-endpoints-updated-for-actions-blob-storage/)
describe the redirect and storage destinations.
[GitHub's public metadata](https://api.github.com/meta) lists the current hosts
under `domains.actions`.

The ZIP is limited to 256 KiB. It must contain exactly one regular file named
`result.json` at the archive root, stored or deflated, with at most 16 KiB
of uncompressed bytes. The reader keeps the ZIP and result in memory.

## Verification

Run `cargo test --locked github::transport::artifacts::tests`. The tests use
separate loopback HTTPS endpoints for the GitHub API and storage, and a
synthetic bearer value. They verify the requests received by both endpoints
and check that incomplete listings, wrong attempts, expiry, untrusted
redirects, bad digests, and invalid or oversized ZIPs return typed failures.
The live public artifact transfer and performance trials remain open.
