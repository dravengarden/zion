// Probe-only adaptation: keep Node compatibility disabled in V8.
// Compression is deliberately unavailable, including indirect archive use.
export const constants = Object.freeze({});
export function gunzipSync() {
  throw new Error("gzip is unavailable in this compatibility probe");
}
export function gzipSync() {
  throw new Error("gzip is unavailable in this compatibility probe");
}
