const issuer = "https://token.actions.githubusercontent.com";
const rs256 = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
const decoder = new TextDecoder("utf-8", { fatal: true });

function decode(segment) {
  const raw = atob(segment.replaceAll("-", "+").replaceAll("_", "/"));
  const canonical = btoa(raw).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
  if (!raw || segment !== canonical) throw new Error("Invalid base64url");
  return Uint8Array.from(raw, c => c.charCodeAt(0));
}

export function id(value) {
  if (Number.isSafeInteger(value)) value = String(value);
  return typeof value === "string" && /^[1-9]\d*$/.test(value) ? value : null;
}

export function validSha(value) {
  return typeof value === "string" && /^[0-9a-f]{40}$/.test(value);
}

function listed(csv, value) {
  return typeof csv === "string" && csv.split(",").some(entry => entry.trim() === value);
}

export function allowed(env, repositoryId, workflowRef) {
  return listed(env.ALLOWED_REPOSITORY_IDS, id(repositoryId)) &&
    typeof workflowRef === "string" && workflowRef.length > 0 &&
    listed(env.ALLOWED_WORKFLOW_REFS, workflowRef);
}

function identity(claims, env) {
  if (claims.iss !== issuer || claims.aud !== (env.OIDC_AUDIENCE || "gh-offload-storage") ||
      claims.runner_environment !== "github-hosted") return null;

  const { exp, nbf, iat } = claims;
  const now = Date.now() / 1000;
  if (![exp, nbf, iat].every(Number.isFinite) ||
      exp <= now - 60 || nbf > now + 60 || iat > now + 60) return null;

  const run_id = id(claims.run_id);
  const run_attempt = id(claims.run_attempt);
  const repository_id = id(claims.repository_id);
  const actor_id = id(claims.actor_id);
  const { workflow_ref, workflow_sha, ref, job_workflow_ref, job_workflow_sha } = claims;
  if (!run_id || !run_attempt || !actor_id || !validSha(workflow_sha) ||
      !allowed(env, repository_id, workflow_ref) || claims.event_name !== "workflow_dispatch" ||
      typeof ref !== "string" || !ref.startsWith("refs/heads/") || !workflow_ref.endsWith("@" + ref) ||
      (job_workflow_ref !== undefined && job_workflow_ref !== workflow_ref) ||
      (job_workflow_sha !== undefined && job_workflow_sha !== workflow_sha)) return null;
  return { run_id, run_attempt, repository_id, workflow_ref, workflow_sha, actor_id };
}

export function createVerifier(fetchJwks = fetch) {
  let cache;
  let pending;

  async function loadKeys() {
    const response = await fetchJwks(`${issuer}/.well-known/jwks`, { redirect: "manual" });
    if (!response.ok) throw new Error("JWKS unavailable");
    const { keys } = await response.json();
    if (!Array.isArray(keys)) throw new Error("Invalid JWKS");
    cache = { keys, expires: Date.now() + 600_000 };
    return keys;
  }

  function refresh() {
    pending ??= loadKeys().finally(() => { pending = undefined; });
    return pending;
  }

  return async function verify(token, env) {
    try {
      const parts = token.split(".");
      if (parts.length !== 3) return null;
      const [header, payload, signature] = parts.map(decode);
      const { alg, kid, crit, b64 } = JSON.parse(decoder.decode(header));
      if (alg !== "RS256" || typeof kid !== "string" || !kid ||
          crit !== undefined || (b64 !== undefined && b64 !== true)) return null;

      const keys = cache && cache.expires > Date.now() ? cache.keys : await refresh();
      const matches = key => key.kid === kid;
      const jwk = keys.find(matches) ?? (await refresh()).find(matches);
      if (jwk?.kty !== "RSA" || (jwk.use !== undefined && jwk.use !== "sig") ||
          (jwk.alg !== undefined && jwk.alg !== "RS256")) return null;

      const key = await crypto.subtle.importKey("jwk", jwk, rs256, false, ["verify"]);
      const input = new TextEncoder().encode(`${parts[0]}.${parts[1]}`);
      if (!await crypto.subtle.verify(rs256, key, signature, input)) return null;
      return identity(JSON.parse(decoder.decode(payload)), env);
    } catch {
      return null;
    }
  };
}
