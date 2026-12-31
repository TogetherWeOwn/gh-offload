import test from "node:test";
import assert from "node:assert/strict";
import { createWorker } from "../src/index.js";

class Bucket {
  files = new Map();
  revision = 0;
  pageSize = 1000;

  async put(key, value, { onlyIf } = {}) {
    const bytes = new Uint8Array(await new Response(value).arrayBuffer());
    const previous = this.files.get(key);
    if (onlyIf?.etagDoesNotMatch === "*" && previous) return null;
    if (onlyIf?.etagMatches && onlyIf.etagMatches !== previous?.info.etag) return null;
    const info = { key, etag: String(++this.revision), uploaded: new Date(), size: bytes.length };
    this.files.set(key, { info, bytes });
    return info;
  }

  async get(key) {
    const file = this.files.get(key);
    if (!file) return null;
    const response = new Response(file.bytes);
    return {
      ...file.info,
      body: response.body,
      json: () => response.json(),
      text: () => response.text(),
    };
  }

  async list({ prefix, cursor, startAfter }) {
    const keys = [...this.files.keys()].sort()
      .filter(key => key.startsWith(prefix) && key > (cursor ?? startAfter ?? ""));
    const objects = keys.slice(0, this.pageSize).map(key => this.files.get(key).info);
    return { objects, truncated: keys.length > objects.length, cursor: objects.at(-1)?.key };
  }

  async delete(keys) {
    for (const key of [keys].flat()) this.files.delete(key);
  }

  async createMultipartUpload(key) {
    const parts = [];
    return {
      uploadPart: async (number, bytes) => {
        parts.push(bytes.slice());
        return { partNumber: number, etag: String(number) };
      },
      complete: async () => this.put(key, new Blob(parts)),
      abort: async () => { parts.length = 0; },
    };
  }
}

const algorithm = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
const rsa = await crypto.subtle.generateKey({
  ...algorithm, modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]),
}, true, ["sign", "verify"]);
const jwk = { ...await crypto.subtle.exportKey("jwk", rsa.publicKey), kid: "test" };
const issuer = "https://token.actions.githubusercontent.com";
const ref = "owner/project/.github/workflows/test.yml@refs/heads/main";
const otherRef = "owner/another/.github/workflows/job.yml@refs/heads/main";
const owner = "owner-token";
const marker = "PRIVATE_SYNTHETIC_MARKER";
const input = { argv: ["test", marker], prompt: "🔒", options: { verbose: true } };
const policy = { repository_id: "123", workflow_ref: ref, actor_id: "55", workflow_sha: "a".repeat(40) };
const binding = { ...policy, run_id: "45", run_attempt: "1" };

async function sign(changes = {}, header = {}) {
  const now = Math.floor(Date.now() / 1000);
  const claims = {
    ...binding, ref: "refs/heads/main", event_name: "workflow_dispatch",
    iss: issuer, aud: "gh-offload-storage", runner_environment: "github-hosted",
    iat: now, nbf: now, exp: now + 300, ...changes,
  };
  const encode = object => Buffer.from(JSON.stringify(object)).toString("base64url");
  const message = encode({ kid: "test", alg: "RS256", ...header }) + "." + encode(claims);
  const signature = await crypto.subtle.sign(algorithm, rsa.privateKey, new TextEncoder().encode(message));
  return message + "." + Buffer.from(signature).toString("base64url");
}

const jwt = await sign();

function fixture() {
  const env = {
    STORE: new Bucket(),
    OWNER_TOKEN: owner,
    ALLOWED_REPOSITORY_IDS: "321, 123",
    ALLOWED_WORKFLOW_REFS: otherRef + ", " + ref,
  };
  const jwks = { keys: [jwk], calls: [] };
  const worker = createWorker(async (url, options) => {
    jwks.calls.push(url);
    jwks.redirect = options.redirect;
    if (jwks.unavailable) return Response.redirect("https://example.invalid/");
    return Response.json({ keys: jwks.keys });
  });
  async function send(method, path, token, body, headers = {}) {
    if (token) headers.Authorization = "Bearer " + token;
    if (body && body.constructor === Object) body = JSON.stringify(body);
    const request = new Request("https://worker.test/v1/" + path, { method, headers, body, duplex: "half" });
    const response = await worker.fetch(request, env);
    assert.equal(response.headers.get("Cache-Control"), "no-store");
    return response;
  }
  async function create(overrides = {}, token = owner) {
    return send("POST", "requests", token, { ...policy, repository_id: 123, input, ...overrides });
  }
  async function start(overrides, bind = true) {
    const response = await create(overrides);
    assert.equal(response.status, 201);
    const { request_id: id } = await response.json();
    assert.match(id, /^[0-9a-f]{32}$/);
    const task = {
      id,
      bind: (body = { run_id: "45", run_attempt: "1" }, token = owner) =>
        send("POST", "requests/" + id + "/bind", token, body),
      get: (suffix = "", token = owner) => send("GET", "requests/" + id + suffix, token),
      remove: () => send("DELETE", "requests/" + id, owner),
      claim: (token = jwt) => send("POST", "jobs/" + id + "/claim", token),
      put: (suffix, body, token = jwt, headers) => send("PUT", "jobs/" + id + "/" + suffix, token, body, headers),
      finish: (body, token = jwt) => send("POST", "jobs/" + id + "/complete", token, body),
    };
    if (bind) assert.equal((await task.bind()).status, 200);
    return task;
  }
  return { env, jwks, create, start, send };
}

async function denied(response, status) {
  assert.equal(response.status, status);
  const body = await response.json();
  assert.deepEqual(Object.keys(body), ["error"]);
  assert.doesNotMatch(body.error, new RegExp(marker));
}

test("owner authentication rejects missing, wrong, and revoked tokens and fails closed without a secret", async () => {
  const { env, create, start } = fixture();
  for (const token of [null, "x", "owner-tokem", jwt]) await denied(await create({}, token), 401);
  const task = await start();
  await denied(await task.get("", jwt), 401);
  env.OWNER_TOKEN = "rotated";
  await denied(await task.get(), 401);
  assert.equal((await task.get("", "rotated")).status, 200);
  delete env.OWNER_TOKEN;
  await denied(await create({}, "undefined"), 401);
});

test("Workers timingSafeEqual receives two fixed-length digests for every supplied owner token", async t => {
  const sizes = [];
  Object.defineProperty(crypto.subtle, "timingSafeEqual", {
    configurable: true,
    value(a, b) {
      sizes.push([a.byteLength, b.byteLength]);
      return Buffer.from(a).equals(Buffer.from(b));
    },
  });
  t.after(() => { delete crypto.subtle.timingSafeEqual; });
  const { create } = fixture();
  await denied(await create({}, "x"), 401);
  await denied(await create({}, "owner-tokem"), 401);
  assert.equal((await create()).status, 201);
  assert.deepEqual(sizes, [[32, 32], [32, 32], [32, 32]]);
});

test("creation checks both allow-lists, JSON size, shape and TTL before storage", async () => {
  const { create, env, start } = fixture();
  for (const fields of [{ repository_id: "12" }, { repository_id: [123] }, { workflow_ref: ref + "2" }]) {
    await denied(await create(fields), 403);
  }
  for (const fields of [{ input: null }, { ttl_hours: -1 }, { ttl_hours: "2" },
    { actor_id: "0" }, { actor_id: null }, { workflow_sha: ["a".repeat(40)] }, { workflow_sha: "main" }]) {
    await denied(await create(fields), 400);
  }
  const exact = "a".repeat(1024 * 1024 - '{"x":""}'.length);
  await denied(await create({ input: { x: exact + "a" } }), 413);
  assert.equal(env.STORE.files.size, 0);
  const task = await start({ input: { x: exact }, ttl_hours: 2 }, false);
  const meta = await (await task.get()).json();
  assert.equal(Date.parse(meta.expires_at) - Date.parse(meta.created_at), 7200000);
  assert.equal(meta.bound, null);
  assert.equal(meta.state, "pending");
  assert.equal(meta.event_count, 0);
  assert.deepEqual(meta.outputs, []);
  assert.ok(!("input" in meta));
  assert.equal((await task.bind()).status, 200);
  assert.deepEqual(await (await task.claim()).json(), { input: { x: exact } });
});

test("a failed metadata write does not leave private input without a request", async () => {
  const { env, create } = fixture();
  const put = env.STORE.put.bind(env.STORE);
  env.STORE.put = async (key, value) => {
    if (key.endsWith("meta.json")) throw new Error(marker);
    return put(key, value);
  };
  await denied(await create(), 503);
  assert.equal(env.STORE.files.size, 0);
});

test("only the bound job receives the input or writes events, outputs and completion", async () => {
  const task = await fixture().start();
  const event = { stream: "stdout", data: marker };
  await denied(await task.put("events/1", event), 409);
  await denied(await task.claim(owner), 401);
  await denied(await task.claim(await sign({ repository_id: "321" })), 403);
  await denied(await task.claim(await sign({ job_workflow_ref: otherRef })), 401);
  const token = await sign({ job_workflow_ref: ref, job_workflow_sha: policy.workflow_sha });
  assert.deepEqual(await (await task.claim(token)).json(), { input });
  assert.deepEqual(await (await task.claim()).json(), { input });
  for (const [claims, status] of [
    [{ run_id: "46" }, 409], [{ run_attempt: "2" }, 409],
    [{ actor_id: "56" }, 403], [{ workflow_sha: "b".repeat(40) }, 403],
    [{ repository_id: "321" }, 403], [{ workflow_ref: otherRef }, 403],
  ]) {
    const other = await sign(claims);
    await denied(await task.claim(other), status);
    await denied(await task.put("events/1", event, other), status);
    await denied(await task.put("outputs/x", marker, other), status);
    await denied(await task.finish({ state: "failed" }, other), status);
  }
  const meta = await (await task.get()).json();
  assert.deepEqual(meta.bound, binding);
  assert.equal(meta.state, "running");
  assert.deepEqual(meta.outputs, []);
  assert.equal(meta.event_count, 0);
});

test("input stays private until the owner binds the first attempt of the exact dispatch", async () => {
  const task = await fixture().start({}, false);
  await denied(await task.claim(), 409);
  await denied(await task.bind(undefined, jwt), 401);
  for (const body of [{}, { run_id: 0, run_attempt: 1 }, { run_id: "45", run_attempt: 2 }]) {
    await denied(await task.bind(body), 400);
  }
  assert.equal((await (await task.get()).json()).bound, null);
  assert.equal((await task.bind()).status, 200);
  assert.equal((await task.bind()).status, 200);
  assert.equal((await (await task.get()).json()).state, "bound");
  await denied(await task.claim(await sign({ run_id: "46" })), 409);
  await denied(await task.claim(await sign({ run_attempt: "2" })), 409);
  await denied(await task.claim(await sign({ actor_id: "56" })), 403);
  await denied(await task.claim(await sign({ workflow_sha: "b".repeat(40) })), 403);
  assert.equal((await (await task.get()).json()).state, "bound");
  assert.deepEqual(await (await task.claim()).json(), { input });
  assert.equal((await task.bind()).status, 200);
  assert.equal((await (await task.get()).json()).state, "running");
  assert.equal((await task.finish({ state: "failed" })).status, 200);
  await denied(await task.claim(), 409);
  await denied(await task.put("events/1", { stream: "stdout", data: marker }), 409);
  await denied(await task.put("outputs/x", marker), 409);
  assert.equal((await task.finish({ state: "failed" })).status, 200);
});

test("concurrent owner bindings cannot replace each other", async () => {
  const task = await fixture().start({}, false);
  const runs = ["45", "667"];
  const responses = await Promise.all(runs.map(run_id => task.bind({ run_id, run_attempt: 1 })));
  const winner = responses.findIndex(response => response.status === 200);
  assert.notEqual(winner, -1);
  await denied(responses[1 - winner], 409);
  await denied(await task.claim(await sign({ run_id: runs[1 - winner] })), 409);
  const token = await sign({ run_id: runs[winner] });
  for (const result of await Promise.all([task.claim(token), task.claim(token)])) {
    assert.deepEqual(await result.json(), { input });
  }
});

test("OIDC rejects invalid signatures, malformed tokens, algorithms, times, claims and runner types", async () => {
  const task = await fixture().start();
  const now = Math.floor(Date.now() / 1000);
  const [header, payload, signature] = jwt.split(".");
  const tampered = header + "." + payload + "." + (signature[0] === "a" ? "b" : "a") + signature.slice(1);
  for (const token of [null, ".", jwt + ".", "!.!.!", tampered, header + "." + payload + ".",
    await sign({}, { alg: "none" }), await sign({}, { alg: "HS256" }), await sign({}, { kid: "missing" })]) {
    await denied(await task.claim(token), 401);
  }
  for (const claims of [
    { iss: issuer + "/" }, { aud: "other" }, { aud: ["gh-offload-storage"] },
    { exp: now - 65 }, { nbf: now + 120 }, { iat: now + 120 },
    { exp: String(now + 600) }, { nbf: undefined }, { iat: null },
    { run_id: undefined }, { run_attempt: "" }, { runner_environment: "self-hosted" },
    { runner_environment: undefined }, { repository_id: "999" }, { job_workflow_ref: "unknown" },
    { workflow_ref: undefined }, { actor_id: undefined }, { workflow_sha: undefined },
    { ref: "refs/heads/other" }, { event_name: "pull_request" },
    { job_workflow_sha: "b".repeat(40) }, { job_workflow_ref: ref, workflow_ref: otherRef },
  ]) await denied(await task.claim(await sign(claims)), 401);
  assert.equal((await (await task.get()).json()).state, "bound");
  assert.equal((await task.claim(await sign({ exp: now - 10, iat: now - 100, nbf: now - 100 }))).status, 200);
});

test("a JWKS redirect denies the claim and leaves it available for retry", async () => {
  const { start, jwks } = fixture();
  const task = await start();
  jwks.unavailable = true;
  await denied(await task.claim(), 401);
  assert.equal(jwks.redirect, "manual");
  assert.equal((await (await task.get()).json()).state, "bound");
  jwks.unavailable = false;
  assert.equal((await task.claim()).status, 200);
});

test("the configured audience and key rotation work and cached JWKS expires after ten minutes", async t => {
  const { start, env, jwks } = fixture();
  const now = Date.now();
  let elapsed = 0;
  t.mock.method(Date, "now", () => now + elapsed);
  env.OIDC_AUDIENCE = "custom";
  const task = await start();
  await denied(await task.claim(), 401);
  const custom = { aud: "custom" };
  assert.equal((await task.claim(await sign(custom))).status, 200);
  assert.deepEqual(jwks.calls, [issuer + "/.well-known/jwks"]);
  jwks.keys = [{ ...jwk, kid: "rotated" }];
  const rotated = { kid: "rotated" };
  assert.equal((await task.claim(await sign(custom, rotated))).status, 200);
  assert.equal(jwks.calls.length, 2);
  await denied(await task.claim(await sign(custom, { kid: "unknown" })), 401);
  assert.equal(jwks.calls.length, 3);
  elapsed = 599999;
  assert.equal((await task.claim(await sign(custom, rotated))).status, 200);
  assert.equal(jwks.calls.length, 3);
  elapsed = 600001;
  assert.equal((await task.claim(await sign(custom, rotated))).status, 200);
  assert.equal(jwks.calls.length, 4);
});

test("events preserve sequence, timestamps, structured data and gaps across retries and reconnects", async () => {
  const { start, env } = fixture();
  env.STORE.pageSize = 2;
  const task = await start();
  await task.claim();
  const stdout = { stream: "stdout", data: marker };
  const stderr = { stream: "stderr", data: "error" };
  const trace = { stream: "tool", data: { path: "private/file", trace: [marker] } };
  for (const number of ["0", "-1", "1.5", "1e2", "9007199254740992"]) {
    await denied(await task.put("events/" + number, stdout), 400);
  }
  await denied(await task.get("/events?after=-1"), 400);
  await denied(await task.put("events/1", { stream: "stderr" }), 400);
  for (const [seq, body] of [[11, trace], [2, stderr], [1, stdout], [5, stdout]]) {
    assert.equal((await task.put("events/" + seq, body)).status, 200);
  }
  const first = await (await task.get("/events")).json();
  assert.equal(first.complete, false);
  assert.equal(first.next_after, 11);
  const ts = index => first.events[index].ts;
  assert.ok(Number.isFinite(Date.parse(ts(0))));
  assert.deepEqual(first.events, [
    { seq: 1, ts: ts(0), ...stdout }, { seq: 2, ts: ts(1), ...stderr },
    { gap_from: 3, gap_to: 4 }, { seq: 5, ts: ts(3), ...stdout },
    { gap_from: 6, gap_to: 10 }, { seq: 11, ts: ts(5), ...trace },
  ]);
  assert.equal((await task.put("events/1", stdout)).status, 200);
  await denied(await task.put("events/1", stderr), 409);
  assert.deepEqual(await (await task.get("/events?after=0")).json(), first);
  const resumed = await (await task.get("/events?after=2")).json();
  assert.deepEqual(resumed.events, first.events.slice(2));
  assert.equal((await (await task.get()).json()).event_count, 4);

  await denied(await task.finish({ state: "pending" }), 400);
  const result = { state: "failed", exit_code: 17 };
  assert.equal((await task.finish(result)).status, 200);
  assert.equal((await task.finish(result)).status, 200);
  await denied(await task.finish({ state: "succeeded" }), 409);
  const meta = await (await task.get()).json();
  assert.equal(meta.state, "failed");
  assert.equal(meta.exit_code, 17);
  assert.deepEqual(await (await task.get("/events?after=11")).json(),
    { events: [], next_after: 11, complete: true });
});

test("event size is bounded in bytes and concurrent writes cannot replace a sequence", async () => {
  const task = await fixture().start();
  await task.claim();
  const a = { stream: "stdout", data: "a" };
  const b = { stream: "stdout", data: "b" };
  const responses = await Promise.all([a, b].map(body => task.put("events/1", body)));
  assert.deepEqual(responses.map(r => r.status).sort(), [200, 409]);
  const event = { stream: "test", data: "" };
  const size = 256 * 1024 - JSON.stringify(event).length;
  event.data = "x".repeat(size);
  await denied(await task.put("events/2", { ...event, data: event.data + "é" }), 413);
  assert.equal((await task.put("events/2", event)).status, 200);
  const { events } = await (await task.get("/events")).json();
  assert.equal(events[0].data, responses[0].ok ? "a" : "b");
  assert.equal(events[1].data, event.data);
});

test("a completed request pages at 500 events and deletion removes only that request", async () => {
  const { start, env } = fixture();
  const task = await start();
  const other = await start();
  env.STORE.pageSize = 97;
  await task.claim();
  for (let seq = 1; seq <= 501; seq++) {
    assert.equal((await task.put("events/" + seq, { stream: "stdout", data: seq })).status, 200);
  }
  await task.put("outputs/x", marker);
  assert.equal((await task.finish({ state: "succeeded" })).status, 200);
  const page = await (await task.get("/events")).json();
  assert.deepEqual(page.events.map(e => e.data), Array.from({ length: 500 }, (_, i) => i + 1));
  assert.equal(page.next_after, 500);
  assert.equal(page.complete, false);
  const last = await (await task.get("/events?after=500")).json();
  assert.equal(last.events.length, 1);
  assert.equal(last.events[0].seq, 501);
  assert.equal(last.complete, true);
  assert.equal((await (await task.get()).json()).event_count, 501);
  assert.equal((await task.remove()).status, 200);
  assert.equal((await env.STORE.list({ prefix: "requests/" + task.id + "/" })).objects.length, 0);
  await denied(await task.get(), 404);
  assert.deepEqual(await (await other.claim()).json(), { input });
});

test("outputs validate names on both paths and preserve bytes on streamed and empty uploads", async () => {
  const task = await fixture().start();
  await task.claim();
  for (const name of ["", "a".repeat(101), "bad+name", "a/b", "%2F", "%2e%2e%2Fmeta.json", "μ"]) {
    await denied(await task.put("outputs/" + name, marker), 400);
    await denied(await task.get("/outputs/" + name), 400);
  }
  const name = "X_1-." + "a".repeat(95);
  const bytes = new Uint8Array([0, 1, 255, 254, 0]);
  const response = await task.put("outputs/" + name, bytes, jwt, { "Content-Length": "5" });
  assert.equal(response.status, 200);
  const file = await task.get("/outputs/" + name);
  assert.equal(file.headers.get("content-type"), "application/octet-stream");
  assert.deepEqual(new Uint8Array(await file.arrayBuffer()), bytes);
  await denied(await task.get("/outputs/missing"), 404);
  assert.equal((await task.put("outputs/empty", "")).status, 200);
  assert.equal((await (await task.get("/outputs/empty")).arrayBuffer()).byteLength, 0);
  assert.deepEqual((await (await task.get()).json()).outputs, [name, "empty"]);
});

test("chunked outputs span parts and reject oversized or interrupted uploads without replacing data", async () => {
  const task = await fixture().start();
  await task.claim();
  const path = "outputs/file";
  const mib = 1024 * 1024;
  const bytes = new Uint8Array(8 * mib + 3);
  bytes.set([42, 43, 44, 45], bytes.length - 4);
  assert.equal((await task.put(path, bytes)).status, 200);
  await denied(await task.put(path, "x", jwt, { "Content-Length": String(100 * mib + 1) }), 413);
  const chunk = new Uint8Array(8 * mib);
  let count = 0;
  const oversized = new ReadableStream({
    pull(controller) {
      controller.enqueue(chunk);
      if (++count === 13) controller.close();
    },
  });
  await denied(await task.put(path, oversized), 413);
  const interrupted = new ReadableStream({
    start(controller) { controller.enqueue(chunk); },
    pull(controller) { controller.error(new Error(marker)); },
  });
  await denied(await task.put(path, interrupted), 503);
  assert.deepEqual(new Uint8Array(await (await task.get("/" + path)).arrayBuffer()), bytes);
});

test("every authenticated endpoint rejects an expired request, including delete", async t => {
  const now = Date.now();
  let elapsed = 0;
  t.mock.method(Date, "now", () => now + elapsed);
  const task = await fixture().start({ ttl_hours: 1 });
  await task.claim();
  await task.put("outputs/x", marker);
  elapsed = 3600001;
  const token = await sign();
  for (const response of await Promise.all([
    task.get(), task.get("/events"), task.get("/outputs/x"), task.remove(), task.bind(), task.claim(token),
    task.put("events/1", { stream: "stdout", data: marker }, token),
    task.put("outputs/y", marker, token), task.finish({ state: "failed" }, token),
  ])) await denied(response, 410);
});

test("the Worker keeps private request and response bodies out of the console and errors", async t => {
  const calls = [];
  for (const method of ["log", "info", "warn", "error", "debug", "trace", "dir", "table"]) {
    t.mock.method(console, method, (...args) => calls.push(args));
  }
  const { start, env, send } = fixture();
  const task = await start();
  assert.deepEqual(await (await task.claim()).json(), { input });
  await task.put("events/1", { stream: "debug", data: marker });
  await task.put("outputs/summary", marker);
  assert.equal((await (await task.get("/events")).json()).events[0].data, marker);
  assert.equal(await (await task.get("/outputs/summary")).text(), marker);
  await denied(await send("POST", "requests", owner, "bad JSON " + marker), 400);
  assert.equal((await task.finish({ state: "cancelled" })).status, 200);
  env.STORE.get = async () => { throw new Error(marker); };
  await denied(await task.get(), 503);
  assert.deepEqual(calls, []);
});

function pauseWrite(bucket, matches, loseReply = false) {
  const put = bucket.put.bind(bucket);
  let notify, resume;
  const started = new Promise(resolve => { notify = resolve; });
  const paused = new Promise(resolve => { resume = resolve; });
  bucket.put = async (key, body, options) => {
    if (!matches(key)) return put(key, body, options);
    notify();
    await paused;
    const saved = await put(key, body, options);
    if (loseReply) throw new Error("reply lost");
    return saved;
  };
  return { started, resume };
}

test("late uploads leave nothing after deletion, even when storage loses the reply", async () => {
  for (const loseReply of [false, true]) {
    const { start, env } = fixture();
    const task = await start();
    await task.claim();
    const pause = pauseWrite(env.STORE, key => key.endsWith("outputs/late"), loseReply);
    const upload = task.put("outputs/late", marker);
    await pause.started;
    assert.equal((await task.remove()).status, 200);
    pause.resume();
    const response = await upload;
    assert.equal(env.STORE.files.size, 0);
    await denied(response, 404);
  }
});

test("completion waits for delayed events and files and never changes after success", async () => {
  for (const [name, value] of [
    ["events/1", { stream: "stdout", data: "done" }], ["outputs/final", "ready"],
  ]) {
    const { env, start } = fixture();
    const task = await start();
    await task.claim();
    const pause = pauseWrite(env.STORE, key => key.includes("/events/") || key.includes("/outputs/"));
    const uploading = task.put(name, value);
    await pause.started;
    const result = { state: "succeeded", exit_code: 0 };
    try {
      await denied(await task.finish(result), 409);
      const during = await task.get("/events");
      if (during.ok) assert.equal((await during.json()).complete, false);
      else await denied(during, 409);
    } finally {
      pause.resume();
    }
    assert.equal((await uploading).status, 200);
    assert.equal((await task.finish(result)).status, 200);
    const saved = await (await task.get()).json();
    assert.equal(saved.state, "succeeded");
    assert.equal((await (await task.get("/events")).json()).complete, true);
    if (name.startsWith("events/")) assert.equal(saved.event_count, 1);
    else assert.equal(await (await task.get("/outputs/final")).text(), value);
    await denied(await task.put(name, value), 409);
    assert.equal((await task.finish(result)).status, 200);
    assert.deepEqual(await (await task.get()).json(), saved);
  }
});

test("a completion that has reserved the result rejects new writes before storing anything", async () => {
  const { env, start } = fixture();
  const task = await start();
  await task.claim();
  const finishing = pauseWrite(env.STORE, key => key.endsWith("meta.json"));
  const result = { state: "failed", exit_code: 1 };
  const completion = task.finish(result);
  await finishing.started;
  try {
    await denied(await task.put("events/1", { stream: "stderr", data: "late" }), 409);
    await denied(await task.put("outputs/final", "late"), 409);
  } finally {
    finishing.resume();
  }
  assert.equal((await completion).status, 200);
  assert.equal((await task.finish(result)).status, 200);
  const meta = await (await task.get()).json();
  assert.equal(meta.event_count, 0);
  assert.deepEqual(meta.outputs, []);
});

test("completion racing an interrupted upload leaves the upload retryable", async () => {
  const { env, start } = fixture();
  const task = await start();
  await task.claim();
  const put = env.STORE.put.bind(env.STORE);
  let interrupted = true;
  env.STORE.put = async (key, body, options) => {
    if (interrupted && key.endsWith("/outputs/final")) throw new Error("interrupted");
    return put(key, body, options);
  };
  const writing = pauseWrite(env.STORE, key => key.endsWith("/outputs/final"));
  const uploading = task.put("outputs/final", "first");
  await writing.started;
  const result = { state: "succeeded", exit_code: 0 };
  await denied(await task.finish(result), 409);
  writing.resume();
  await denied(await uploading, 503);
  assert.equal((await (await task.get()).json()).state, "running");
  interrupted = false;
  assert.equal((await task.put("outputs/final", "second")).status, 200);
  assert.equal((await task.finish(result)).status, 200);
  assert.equal(await (await task.get("/outputs/final")).text(), "second");
});

test("a delayed upload must recheck the request after registering", async () => {
  const { env, start } = fixture();
  const task = await start();
  await task.claim();
  const pause = pauseWrite(env.STORE, key => key.includes("/writers/"));
  const uploading = task.put("outputs/late", "late");
  await pause.started;
  assert.equal((await task.finish({ state: "cancelled" })).status, 200);
  pause.resume();
  await denied(await uploading, 409);
  assert.deepEqual((await (await task.get()).json()).outputs, []);
});
