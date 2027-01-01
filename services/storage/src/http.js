export const encoder = new TextEncoder();
export const noStore = { "Cache-Control": "no-store" };

export function json(value, status = 200) {
  return Response.json(value, { status, headers: noStore });
}

export class HttpError extends Error {
  constructor(status, code) {
    super(code);
    this.status = status;
  }
}

export function checkSize(bytes, limit) {
  if (bytes > limit) throw new HttpError(413, "too_large");
}

export async function readJson(request, limit) {
  checkSize(Number(request.headers.get("Content-Length")), limit);
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let bytes = 0;
  let text = "";
  try {
    for await (const chunk of request.body) {
      bytes += chunk.byteLength;
      checkSize(bytes, limit);
      text += decoder.decode(chunk, { stream: true });
    }
    const value = JSON.parse(text + decoder.decode());
    if (value && typeof value === "object" && !Array.isArray(value)) return value;
  } catch (error) {
    if (error instanceof HttpError) throw error;
  }
  throw new HttpError(400, "invalid_body");
}

export function bearer(request) {
  const match = /^Bearer ([^\s]+)$/i.exec(request.headers.get("Authorization") ?? "");
  if (!match) throw new HttpError(401, "unauthorized");
  return match[1];
}

export async function ownerMatches(token, secret) {
  if (!secret) return false;
  const digest = value => crypto.subtle.digest("SHA-256", encoder.encode(value));
  const [a, b] = await Promise.all([digest(token), digest(secret)]);
  if (crypto.subtle.timingSafeEqual) return crypto.subtle.timingSafeEqual(a, b);

  const left = new Uint8Array(a);
  const right = new Uint8Array(b);
  let difference = 0;
  for (let i = 0; i < left.length; i++) difference |= left[i] ^ right[i];
  return difference === 0;
}
