// The box API (docs/deltd-api-v1.md), on this page's own origin: no CORS,
// the session cookie is sent by the browser, and every write carries the
// session's anti-forgery token (rule 6). The browser adds the Origin header.

export class ApiError extends Error {
  constructor(status, code, title, detail) {
    super(title || code);
    this.status = status; this.code = code; this.title = title; this.detail = detail;
  }
}

let csrf = null;
export function setCsrf(token) { csrf = token || null; }

/** Called when any answer says the session has ended. */
let onSignedOut = () => {};
export function whenSignedOut(fn) { onSignedOut = fn; }

export async function api(method, path, body, { quiet401 = false, keepalive = false } = {}) {
  const headers = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET" && method !== "HEAD" && csrf) headers["X-Delt-CSRF"] = csrf;
  let r;
  try {
    r = await fetch("/api/v1" + path, {
      method, headers, credentials: "same-origin", cache: "no-cache", keepalive,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (e) {
    throw new ApiError(0, "offline", "", String(e));
  }
  const type = r.headers.get("content-type") || "";
  const data = type.includes("json") ? await r.json().catch(() => null) : null;
  if (!r.ok) {
    const code = data?.code || "internal";
    if (code === "not_signed_in" && !quiet401) onSignedOut();
    throw new ApiError(r.status, code, data?.title, data?.detail);
  }
  return data;
}

export const get = (p, o) => api("GET", p, undefined, o);
export const post = (p, b = {}, o) => api("POST", p, b, o);
export const del = (p, o) => api("DELETE", p, undefined, o);
export const patch = (p, b = {}, o) => api("PATCH", p, b, o);

/** Every page of a cursor list (§3 rule 7), up to `max` items. */
export async function all(path, max = 1000) {
  const out = [];
  let cursor = null;
  do {
    const sep = path.includes("?") ? "&" : "?";
    const page = await get(path + (cursor ? `${sep}cursor=${encodeURIComponent(cursor)}` : ""));
    out.push(...(page.items || []));
    cursor = page.next;
  } while (cursor && out.length < max);
  return out;
}

export const q = (o) =>
  Object.entries(o).filter(([, v]) => v != null && v !== "").map(([k, v]) => `${k}=${encodeURIComponent(v)}`).join("&");
