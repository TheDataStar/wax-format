// What the box keeps for a signed-in person (deltd API §6.5, §6.7, §8.2):
// bookmarks, reading lists, exports and the WebOS's two progress events.
// Guest keeps nothing; every caller checks keeps() first.
import { h } from "./dom.js";
import { t } from "./i18n.js";
import { get, post, patch, del, all, q, api } from "./api.js";
import { ctx, toast, openMenu } from "./shell.js";
import { ask } from "./ask.js";

export const keeps = () => !!ctx.session && !ctx.session.guest;
const enc = encodeURIComponent;

// ---------- progress events (API §8.2) ----------
// pack_opened when a Reader window shows a pack, pack_closed when it closes
// or the page goes away. The payload is left empty: contract §5.2 gives these
// two events no payload fields, and none is invented here.

function eventId() {
  // crypto.randomUUID() needs a secure context; plain HTTP is the default here
  const b = crypto.getRandomValues(new Uint8Array(16));
  return [...b].map((x) => x.toString(16).padStart(2, "0")).join("");
}

const openPacks = new Map(); // token -> pack hostname

export function packOpened(hostname) {
  if (!keeps() || !hostname) return null;
  const token = eventId();
  openPacks.set(token, hostname);
  send("pack_opened", hostname);
  return token;
}

export function packClosed(token, { leaving = false } = {}) {
  const host = openPacks.get(token);
  if (!host) return;
  openPacks.delete(token);
  send("pack_closed", host, leaving);
}

function send(type, hostname, keepalive = false) {
  api("POST", "/progress-events", { event_id: eventId(), event_type: type, pack_hostname: hostname }, { quiet401: true, keepalive })
    .catch(() => { /* progress is best effort; reading never waits on it */ });
}

addEventListener("pagehide", () => { for (const token of [...openPacks.keys()]) packClosed(token, { leaving: true }); });

// ---------- bookmarks ----------

export async function bookmarkOf(pack, path) {
  if (!keeps() || !path) return null;
  const r = await get("/me/bookmarks?" + q({ pack, path, limit: 1 }));
  return r.items?.[0] || null;
}

export async function toggleBookmark(pack, path, current) {
  if (current) {
    await del(`/me/bookmarks/${enc(current.id)}`);
    toast(t("saved.bookmark.removed"));
    return null;
  }
  const b = await post("/me/bookmarks", { pack, path });
  toast(t("saved.bookmark.added"), { more: b.title });
  return b;
}

// ---------- reading lists ----------

export const myLists = () => all("/me/lists?limit=100", 500);
const itemsOf = (l) => (l.items || []).map(({ pack, path }) => ({ pack, path }));

export async function newList(items = []) {
  const name = await ask({ title: t("lists.new"), placeholder: t("lists.name"), ok: t("lists.create") });
  if (!name) return null;
  const l = await post("/me/lists", { name, items });
  toast(t("lists.created", { name: l.name }));
  return l;
}

/** The "add to a reading list" menu for one page, opened at (x, y). */
export async function listMenu(x, y, pack, path) {
  let lists;
  try { lists = await myLists(); } catch (e) { toast(t("lists.failed"), { error: true, more: e.title || "" }); return; }
  const has = (l) => (l.items || []).some((i) => i.pack === pack && i.path === path);
  openMenu(x, y, [
    { head: t("lists.addTo") },
    ...lists.map((l) => ({
      label: has(l) ? t("lists.inList", { name: l.name }) : l.name,
      icon: has(l) ? "check" : "list",
      run: () => (has(l) ? removeFromList(l, pack, path) : addToList(l, pack, path)),
    })),
    lists.length ? { sep: true } : null,
    { label: t("lists.newWith"), icon: "plus", run: () => newList([{ pack, path }]).catch(failed) },
  ].filter(Boolean));
}

export async function addToList(l, pack, path) {
  try {
    const r = await patch(`/me/lists/${enc(l.id)}`, { items: [...itemsOf(l), { pack, path }] });
    toast(t("lists.added", { name: r.name }));
  } catch (e) { failed(e); }
}

async function removeFromList(l, pack, path) {
  try {
    const r = await patch(`/me/lists/${enc(l.id)}`, { items: itemsOf(l).filter((i) => !(i.pack === pack && i.path === path)) });
    toast(t("lists.removedFrom", { name: r.name }));
  } catch (e) { failed(e); }
}

export function failed(e) {
  toast(t("saved.failed"), { error: true, more: e?.title || e?.detail || "" });
}

// ---------- export (API §6.7) ----------

/**
 * Make a file of a page, one section, or a list, and offer it when ready.
 * `what` is {pack, path, section?} or {list_id}.
 */
export async function exportFile(what, format) {
  let job;
  try { job = await post("/exports", { format, ...what }); } catch (e) { return failed(e); }
  toast(t("export.making"));
  const id = job.job;
  for (let wait = 300; ; wait = Math.min(wait * 1.5, 2000)) {
    await new Promise((r) => setTimeout(r, wait));
    let s;
    try { s = await get(`/exports/${enc(id)}`); } catch (e) { return failed(e); }
    if (s.state === "running") continue;
    if (s.state !== "done") return toast(t("export.failed"), { error: true, more: s.error || "" });
    const more = [s.note, s.images_left_out ? t("export.imagesLeftOut", { n: s.images_left_out }) : ""].filter(Boolean).join(" ");
    toast(t("export.ready"), { more, action: { label: t("export.download"), run: () => download(`/api/v1/exports/${enc(id)}/file`) } });
    return;
  }
}

export function exportMenu(x, y, what, { list = false } = {}) {
  openMenu(x, y, [
    { head: t(list ? "export.listAs" : "export.pageAs") },
    { label: t("export.html"), icon: "page", run: () => exportFile(what, "html") },
    { label: t("export.epub"), icon: "book", run: () => exportFile(what, "epub") },
    { label: t("export.pdf"), icon: "download", run: () => exportFile(what, "pdf") },
  ]);
}

export function download(href) {
  const a = h("a", { href, download: "" });
  document.body.append(a);
  a.click();
  a.remove();
}
