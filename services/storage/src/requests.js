import { allowed, id, validSha } from "./oidc.js";
import { checkSize, encoder, HttpError, json, readJson } from "./http.js";
import { objects } from "./events.js";

const inputLimit = 1024 * 1024;

export async function create(bucket, request, env) {
  const { repository_id, workflow_ref, workflow_sha, actor_id, input, ttl_hours = 24 } =
    await readJson(request, inputLimit + 16384);
  if (!allowed(env, repository_id, workflow_ref)) throw new HttpError(403, "forbidden");
  if (!id(actor_id) || !validSha(workflow_sha)) throw new HttpError(400, "invalid_identity");
  if (!input || typeof input !== "object" || Array.isArray(input)) {
    throw new HttpError(400, "invalid_input");
  }
  const bytes = encoder.encode(JSON.stringify(input));
  checkSize(bytes.length, inputLimit);
  const now = Date.now();
  const expires = new Date(now + ttl_hours * 3600000);
  if (!Number.isFinite(ttl_hours) || !(expires.getTime() > now)) {
    throw new HttpError(400, "invalid_ttl");
  }
  const request_id = Array.from(crypto.getRandomValues(new Uint8Array(16)),
    byte => byte.toString(16).padStart(2, "0")).join("");
  const prefix = "requests/" + request_id + "/";
  const meta = {
    created_at: new Date(now).toISOString(),
    expires_at: expires.toISOString(),
    repository_id: String(repository_id),
    workflow_ref,
    workflow_sha,
    actor_id: id(actor_id),
    bound: null,
    state: "pending",
  };
  try {
    await bucket.put(prefix + "input.json", bytes);
    await bucket.put(prefix + "meta.json", JSON.stringify(meta));
  } catch (error) {
    await bucket.delete([prefix + "input.json", prefix + "meta.json"]);
    throw error;
  }
  return json({ request_id }, 201);
}

export async function load(bucket, prefix, deleting = false) {
  const object = await bucket.get(prefix + "meta.json");
  if (!object) throw new HttpError(404, "not_found");
  const meta = await object.json();
  if (Date.parse(meta.expires_at) <= Date.now()) throw new HttpError(410, "expired");
  if (meta.state === "deleting" && !deleting) throw new HttpError(404, "not_found");
  return { meta, etag: object.etag };
}

export async function describe(bucket, prefix, meta) {
  let event_count = 0;
  const outputs = [];
  for await (const { key } of objects(bucket, prefix)) {
    if (key.startsWith(prefix + "events/")) event_count++;
    if (key.startsWith(prefix + "outputs/")) outputs.push(key.slice((prefix + "outputs/").length));
  }
  return json({ ...meta, event_count, outputs });
}

async function transition(bucket, prefix, record, changes) {
  const meta = { ...record.meta, ...changes };
  const saved = await bucket.put(prefix + "meta.json", JSON.stringify(meta), {
    onlyIf: { etagMatches: record.etag },
  });
  return saved ? meta : (await load(bucket, prefix)).meta;
}

export async function remove(bucket, prefix, record) {
  if (record.meta.state !== "deleting") {
    const meta = await transition(bucket, prefix, record, { state: "deleting" });
    if (meta.state !== "deleting") throw new HttpError(409, "request_changed");
  }
  const metaKey = prefix + "meta.json";
  let cursor;
  do {
    const page = await bucket.list({ prefix, cursor });
    const keys = page.objects.map(object => object.key).filter(key => key !== metaKey);
    if (keys.length) await bucket.delete(keys);
    cursor = page.truncated ? page.cursor : undefined;
  } while (cursor);
  await bucket.delete(metaKey);
  return json({ deleted: true });
}

async function withReservation(bucket, prefix, operation, perform) {
  const writing = operation === "writers";
  const marker = prefix + operation + "/" + crypto.randomUUID();
  try {
    await bucket.put(marker, "");
    const other = prefix + (writing ? "completions/" : "writers/");
    const page = await bucket.list({ prefix: other, limit: 1 });
    if (page.objects.length || page.truncated) {
      throw new HttpError(409, writing ? "completion_in_progress" : "upload_in_progress");
    }
    return await perform();
  } finally {
    await bucket.delete(marker);
  }
}

async function checkDeletion(bucket, prefix, key) {
  try {
    await load(bucket, prefix);
  } catch (error) {
    if (error instanceof HttpError && error.status === 404) await bucket.delete(key);
    throw error;
  }
}

export async function storeWrite(bucket, prefix, record, key, write) {
  return withReservation(bucket, prefix, "writers", async () => {
    const current = await load(bucket, prefix);
    if (current.etag !== record.etag) throw new HttpError(409, "request_changed");
    try {
      await write();
    } finally {
      await checkDeletion(bucket, prefix, key);
    }
    return json({ stored: true });
  });
}

export async function bind(bucket, prefix, record, request) {
  const { run_id, run_attempt } = await readJson(request, 4096);
  if (!id(run_id) || id(run_attempt) !== "1") throw new HttpError(400, "invalid_run");
  let { meta } = record;
  if (meta.state === "pending") {
    const { repository_id, workflow_ref, workflow_sha, actor_id } = meta;
    const bound = { repository_id, workflow_ref, workflow_sha, actor_id, run_id: id(run_id), run_attempt: "1" };
    meta = await transition(bucket, prefix, record, { bound, state: "bound" });
  }
  if (meta.bound?.run_id !== id(run_id)) throw new HttpError(409, "binding_conflict");
  return json({ bound: meta.bound });
}

export async function authorizeJob(bucket, prefix, record, job, operation) {
  let { meta } = record;
  if (meta.repository_id !== job.repository_id || meta.workflow_ref !== job.workflow_ref ||
      meta.workflow_sha !== job.workflow_sha || meta.actor_id !== job.actor_id) {
    throw new HttpError(403, "forbidden");
  }
  if (!meta.bound || meta.bound.run_id !== job.run_id || meta.bound.run_attempt !== job.run_attempt) {
    throw new HttpError(409, "binding_conflict");
  }
  if (operation === "/claim" && meta.state === "bound") {
    meta = await transition(bucket, prefix, record, { state: "running" });
  }
  if (meta.state !== "running" && !(operation === "/complete" && finalStates.includes(meta.state))) {
    throw new HttpError(409, "not_running");
  }
}

export async function claim(bucket, prefix) {
  const input = await bucket.get(prefix + "input.json");
  if (!input) throw new HttpError(503, "input_unavailable");
  return json({ input: await input.json() });
}

export const finalStates = ["succeeded", "failed", "cancelled"];

export async function complete(bucket, prefix, record, request) {
  const { state, exit_code = null } = await readJson(request, 4096);
  if (!finalStates.includes(state) ||
      (exit_code !== null && !Number.isSafeInteger(exit_code))) {
    throw new HttpError(400, "invalid_result");
  }
  let { meta } = record;
  if (meta.state === "running") {
    meta = await withReservation(bucket, prefix, "completions", () =>
      transition(bucket, prefix, record, { state, exit_code }));
  }
  if (meta.state !== state || meta.exit_code !== exit_code) {
    throw new HttpError(409, "result_conflict");
  }
  return json({ state });
}
