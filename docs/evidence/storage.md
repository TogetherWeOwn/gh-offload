# P0 checkpoint storage comparison

The offline probe verifies a shared operation sequence for Cloudflare R2 Standard
and Amazon S3 Standard. Both providers remain untested. The storage choice stays
open.

## Run the offline probe

Run from the repository root with Python 3.10 or later. The probe uses the
standard library and an in-memory object store. Each invocation starts empty.
It has no network mode, endpoint configuration, or credential lookup.

```sh
python3 -B experiments/storage/probe.py
python3 -B -m unittest discover -s experiments/storage -v
```

The probe prints JSON and exits 0 when every observation matches. It exits 1
on unexpected status, missing response, missing object body, or unequal bytes.
The tests deny socket creation, DNS lookup, and subprocess creation on the
default path. They also inject a timeout, access denial, missing object, missing
body, truncated payload, same-length corruption, and failed marker write.
If either data write fails or its reply is lost, the probe stops before
publishing the completion marker. It records only the operations attempted.
The tests cover a rejected write and a successful write whose reply never
reaches the caller, for both the edit and the larger payload.

## Same sequence for both providers

Use one empty key prefix per trial. Use a single-object `PutObject` with
`If-None-Match: *` for every write, and a full `GetObject` for every read.

| Phase | Operations | Expected observation |
| --- | --- | --- |
| Save | Put a 15-byte edit and a 4 MiB payload under `complete/`. Put a 9-byte completion marker last. | Three successful writes. |
| Duplicate | Try to replace the edit with different bytes of the same length. | HTTP 412. Restores still return the original bytes. |
| Interrupt | Put the payload under `partial/` and stop before sending a marker request. | The payload write succeeds. |
| Inspect partial | Use a fresh client to read the partial marker and payload. | The marker is absent. The staged payload matches byte for byte. |
| First restore | Use a fresh client to get the complete marker, edit, and payload. | All three bodies match byte for byte. |
| Repeat restore | Repeat those three reads with another fresh client. | All three bodies still match. |

The probe reads known keys to compare storage behavior. It implements no
checkpoint discovery, fallback, retry, or file reconstruction. The partial
case stops between object writes. An interrupted HTTP upload, lost write
response, or multipart completion is a separate live case.

Both providers document create-only writes and a 412 for the duplicate under
the trial conditions. Use a general purpose S3 bucket and keep competing
deletions and R2 bucket lock rules out of this baseline. S3 requires
`s3:ListBucket` for a missing object to return 404. Treat 403 as an access
failure or unknown presence. [AWS conditional writes](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html)
[AWS GetObject](https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html)
[Cloudflare conditional operations](https://developers.cloudflare.com/r2/api/s3/conditional-operations/)
[Cloudflare S3 API compatibility](https://developers.cloudflare.com/r2/api/s3/api/)

## Read the evidence

Each row describes one logical operation attempt. `elapsed_ns` measures the
local call and any byte comparison. It excludes payload generation, client
construction, and report output. The happy path makes 5 write attempts and
8 read attempts. These include the expected 412 and 404. The test data offers
8,388,647 bytes to writes and returns 12,582,960 object bytes to reads.
Offered bytes include the rejected duplicate. These are fixture counts.
The output contains neither wire byte counts nor billing data. A null status
means no response was observed. A null received byte count means that count is
unknown. Both estimated cost and observed provider usage stay null offline.

## Evidence still needed on AWS and Cloudflare

Live work requires explicit authorization, dedicated private test destinations,
and an approved budget. Use synthetic data, least-privilege credentials, and
approved retention and cleanup. Keep credentials and signed URLs out of command
arguments and logs.

- Run the same sequence against both direct object APIs with the same client
  version, payloads, timeout and retry settings, and runner location. Record the
  storage class and configured region or location. Use a new prefix per trial
  and a fresh client with no local cache per restore. Alternate providers for
  at least five trials each where the budget permits. Report median and range,
  errors, retries, and missing observations. Time setup, client initialization,
  object operations, verification, and end-to-end restore separately. Repeat
  the restore from a fresh runner to confirm it needs no original runner state.
- Verify private access, missing-key and conditional-write responses, dropped
  replies and interrupted uploads, and multipart completion if the chosen
  client uses it. Run the same cases through the proposed access service before
  adopting it. Measure the setup and request overhead and verify authorization
  and safe logs at that layer.
- Record actual request attempts and provider usage by billing class, including
  errors, retries, and cleanup. Record retained byte-time, transfer destination,
  and billed retrieval and transfer. Include the access service in the estimate.
  Use dated rates with their currency, units, rounding and allowances. Direct
  R2 egress has no charge. Storage, requests and any Worker usage still enter
  the calculation. S3 prices depend on storage class, region and transfer
  destination. Keep estimates separate from reported usage and charges.
  [R2 pricing](https://developers.cloudflare.com/r2/pricing/)
  [Workers pricing](https://developers.cloudflare.com/workers/platform/pricing/)
  [S3 pricing](https://aws.amazon.com/s3/pricing/)

The offline timings support no provider performance or cost claim.
