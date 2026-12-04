// The one way the page talks to the app: a command name and arguments,
// answered with JSON. In the desktop window this is Tauri's invoke; in a
// plain browser (the development server, browser tests) it is a POST to the
// same commands over HTTP.
const tauri = window.__TAURI__?.core;

export async function call(cmd, args = {}) {
  if (tauri) return tauri.invoke("call", { cmd, args });
  const r = await fetch(`/call/${cmd}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(args),
  });
  const v = await r.json();
  if (!r.ok) throw new Error(v.error || `the app answered ${r.status}`);
  return v;
}

/** Ask the computer for a file or folder: kind is zim, epub, pdf or folder. */
export async function pick(kind) {
  if (tauri) return tauri.invoke("pick", { kind });
  const r = await fetch(`/pick/${kind}`, { method: "POST" });
  return r.ok ? r.json() : null;
}
