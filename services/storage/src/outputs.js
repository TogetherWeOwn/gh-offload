import { checkSize, HttpError, noStore } from "./http.js";

const maxBytes = 100 * 1024 * 1024;

export async function upload(bucket, key, request) {
  const length = request.headers.get("Content-Length");
  if (length !== null) {
    if (!/^\d+$/.test(length)) throw new HttpError(400, "invalid_length");
    checkSize(Number(length), maxBytes);
    await bucket.put(key, request.body ?? "");
    return;
  }

  // R2 requires a known stream length. Buffer one part at a time for chunked uploads.
  const part = new Uint8Array(8 * 1024 * 1024);
  const parts = [];
  let multipart;
  let used = 0;
  let size = 0;
  try {
    if (request.body) {
      for await (const chunk of request.body) {
        size += chunk.byteLength;
        checkSize(size, maxBytes);
        let offset = 0;
        while (offset < chunk.byteLength) {
          const count = Math.min(chunk.byteLength - offset, part.length - used);
          part.set(chunk.subarray(offset, offset + count), used);
          offset += count;
          used += count;
          if (used === part.length) {
            multipart ??= await bucket.createMultipartUpload(key);
            parts.push(await multipart.uploadPart(parts.length + 1, part));
            used = 0;
          }
        }
      }
    }
    const tail = part.subarray(0, used);
    if (!multipart) return await bucket.put(key, tail);
    if (used) parts.push(await multipart.uploadPart(parts.length + 1, tail));
    await multipart.complete(parts);
  } catch (error) {
    await multipart?.abort();
    throw error;
  }
}

export async function download(bucket, key) {
  const file = await bucket.get(key);
  if (!file) throw new HttpError(404, "not_found");
  return new Response(file.body, {
    headers: {
      ...noStore,
      "Content-Type": "application/octet-stream",
      "Content-Disposition": "attachment",
      "X-Content-Type-Options": "nosniff",
    },
  });
}
