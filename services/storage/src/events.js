import { HttpError, json, readJson } from "./http.js";

function sequence(value, minimum) {
  const number = Number(value);
  if (!/^\d+$/.test(value) || !Number.isSafeInteger(number) || number < minimum) {
    throw new HttpError(400, "invalid_sequence");
  }
  return number;
}

function eventKey(prefix, seq) {
  return prefix + "events/" + String(seq).padStart(16, "0");
}

export function eventWriteKey(prefix, number) {
  return eventKey(prefix, sequence(number, 1));
}

export async function writeEvent(bucket, key, request) {
  const event = await readJson(request, 256 * 1024);
  if (typeof event.stream !== "string" || !event.stream || !("data" in event)
      || Object.keys(event).length !== 2) {
    throw new HttpError(400, "invalid_event");
  }

  const body = JSON.stringify({ stream: event.stream, data: event.data });
  const result = await bucket.put(key, body, { onlyIf: { etagDoesNotMatch: "*" } });
  if (!result) {
    const stored = await bucket.get(key);
    if (!stored || await stored.text() !== body) throw new HttpError(409, "event_conflict");
  }
}

export async function* objects(bucket, prefix, startAfter) {
  let cursor;
  do {
    const page = await bucket.list({ prefix, cursor, startAfter: cursor ? undefined : startAfter });
    yield* page.objects;
    cursor = page.truncated ? page.cursor : undefined;
  } while (cursor);
}

export async function readEvents(bucket, prefix, after, finished) {
  let next = sequence(after ?? "0", 0);
  const events = [];
  let count = 0;
  let bytes = 0;
  let complete = finished;
  for await (const item of objects(bucket, prefix + "events/", eventKey(prefix, next))) {
    const seq = Number(item.key.slice(-16));
    if (seq <= next) continue;
    if (count === 500 || bytes + item.size > 4 * 1024 * 1024) {
      complete = false;
      break;
    }
    const object = await bucket.get(item.key);
    if (!object) throw new HttpError(503, "event_unavailable");
    if (seq > next + 1) events.push({ gap_from: next + 1, gap_to: seq - 1 });
    events.push({ seq, ts: object.uploaded, ...await object.json() });
    next = seq;
    count++;
    bytes += item.size;
  }
  return json({ events, next_after: next, complete });
}
