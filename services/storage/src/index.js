import { bearer, HttpError, json, ownerMatches } from "./http.js";
import { createVerifier } from "./oidc.js";
import {
  authorizeJob, bind, claim, complete, create, describe, finalStates, load, remove,
  requireIdle, storeWrite,
} from "./requests.js";
import { eventWriteKey, readEvents, writeEvent } from "./events.js";
import { download, upload } from "./outputs.js";

function outputKey(prefix, name) {
  if (!/^[A-Za-z0-9._-]{1,100}$/.test(name)) throw new HttpError(400, "invalid_name");
  return prefix + "outputs/" + name;
}

async function route(request, env, verify) {
  const url = new URL(request.url);
  const { method } = request;
  const bucket = env.STORE;
  const path = /^\/v1\/(requests|jobs)(?:\/([0-9a-f]{32})(\/.*)?)?$/.exec(url.pathname);
  if (!path) throw new HttpError(404, "not_found");
  const [, group, id, action = ""] = path;
  const prefix = "requests/" + id + "/";
  const token = bearer(request);
  if (group === "requests") {
    if (!await ownerMatches(token, env.OWNER_TOKEN)) throw new HttpError(401, "unauthorized");
    if (!id && method === "POST") return create(bucket, request, env);
    if (!id) throw new HttpError(405, "method_not_allowed");
    const deleting = !action && method === "DELETE";
    const record = await load(bucket, prefix, deleting);
    if (deleting) return remove(bucket, prefix, record);
    if (method === "POST" && action === "/bind") return bind(bucket, prefix, record, request);
    const { meta } = record;
    if (method === "GET") {
      if (finalStates.includes(meta.state)) await requireIdle(bucket, prefix);
      if (!action) return describe(bucket, prefix, meta);
      if (action === "/events") {
        return readEvents(bucket, prefix, url.searchParams.get("after"), finalStates.includes(meta.state));
      }
      if (action.startsWith("/outputs/")) {
        return download(bucket, outputKey(prefix, action.slice("/outputs/".length)));
      }
    }
  } else if (id) {
    const job = await verify(token, env);
    if (!job) throw new HttpError(401, "unauthorized");
    const record = await load(bucket, prefix);
    const operation = method === "POST" ? action : "";
    await authorizeJob(bucket, prefix, record, job, operation);
    if (operation === "/claim") return claim(bucket, prefix);
    if (operation === "/complete") return complete(bucket, prefix, record, request);
    if (method === "PUT" && action.startsWith("/events/")) {
      const key = eventWriteKey(prefix, action.slice("/events/".length));
      return storeWrite(bucket, prefix, record, key, () => writeEvent(bucket, key, request));
    }
    if (method === "PUT" && action.startsWith("/outputs/")) {
      const key = outputKey(prefix, action.slice("/outputs/".length));
      return storeWrite(bucket, prefix, record, key, () => upload(bucket, key, request));
    }
  }
  throw new HttpError(404, "not_found");
}

export function createWorker(fetchJwks) {
  const verify = createVerifier(fetchJwks);
  return {
    async fetch(request, env) {
      try {
        return await route(request, env, verify);
      } catch (error) {
        if (error instanceof HttpError) return json({ error: error.message }, error.status);
        return json({ error: "service_unavailable" }, 503);
      }
    },
  };
}

export default createWorker();
