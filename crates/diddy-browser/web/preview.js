// Links from encrypted rooms must never go through the web client server.
// Read only CORS-visible responses, without credentials or redirects.
export async function preview(url, accept, limit, timeout) {
  const target = new URL(url);
  if (target.protocol !== "https:" || target.username || target.password) {
    throw new Error("Previews require HTTPS");
  }
  const response = await fetch(target, {
    headers: {Accept:accept}, mode:"cors", credentials:"omit", redirect:"error",
    referrerPolicy:"no-referrer", signal:AbortSignal.timeout(timeout),
  });
  const type = response.headers.get("content-type")?.toLowerCase() || "";
  const reader = response.body?.getReader();
  if (!response.ok || !reader) {
    await reader?.cancel();
    throw new Error("Preview unavailable");
  }
  const parts = [];
  let size = 0;
  try {
    while (size < limit) {
      const {done, value} = await reader.read();
      if (done) break;
      const bytes = value.subarray(0, limit - size);
      parts.push(bytes);
      size += bytes.length;
    }
  } finally {
    await reader.cancel();
  }
  const body = new Uint8Array(size);
  let offset = 0;
  for (const part of parts) {
    body.set(part, offset);
    offset += part.length;
  }
  return [type, body];
}
globalThis.diddyPreview = preview;
