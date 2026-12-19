// Files (docs/files.md): each person's own files on the hub. Who is asking
// comes from deltd; this page only asks the app's own /api.
"use strict";

const $ = (id) => document.getElementById(id);
const main = $("main");
let me = { name: "", manage: false, usage: null };
let part = 8 * 1024 * 1024;

// --- small helpers -----------------------------------------------------------

function el(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") e.className = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else e.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids.flat()) if (k !== null && k !== undefined && k !== false) e.append(k);
  return e;
}

function size(b) {
  if (b < 1024) return b + " B";
  const u = ["KB", "MB", "GB", "TB"];
  let i = -1;
  do { b /= 1024; i++; } while (b >= 1024 && i < u.length - 1);
  return (b >= 10 ? b.toFixed(0) : b.toFixed(1)) + " " + u[i];
}

function when(t) {
  const d = new Date(t * 1000);
  const days = (Date.now() - d) / 86400000;
  if (days < 1 && d.getDate() === new Date().getDate()) return "Today " + d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return d.toLocaleDateString([], { day: "numeric", month: "short", year: days > 300 ? "numeric" : undefined });
}

function kindOf(name) {
  const e = (name.split(".").pop() || "").toLowerCase();
  if (["png", "jpg", "jpeg", "gif", "webp", "avif", "heic", "svg"].includes(e)) return "IMG";
  if (["mp4", "m4v", "webm", "mov", "mkv", "avi"].includes(e)) return "VID";
  if (["mp3", "m4a", "aac", "ogg", "oga", "opus", "flac", "wav"].includes(e)) return "AUD";
  if (e === "pdf") return "PDF";
  if (["doc", "docx", "odt", "txt", "md", "rtf"].includes(e)) return "DOC";
  if (["xls", "xlsx", "ods", "csv"].includes(e)) return "XLS";
  if (["ppt", "pptx", "odp"].includes(e)) return "PPT";
  if (["zip", "7z", "tar", "gz", "rar"].includes(e)) return "ZIP";
  return "FILE";
}

class Problem extends Error {
  constructor(status, body) {
    super((body && body.error && body.error.detail) || ("The hub said " + status));
    this.status = status;
    this.body = body;
  }
}

async function api(method, path, body, raw) {
  const opt = { method, headers: {}, credentials: "same-origin" };
  if (raw !== undefined) {
    opt.headers["Content-Type"] = "application/octet-stream";
    opt.body = raw;
  } else if (body !== undefined) {
    opt.headers["Content-Type"] = "application/json";
    opt.body = JSON.stringify(body);
  }
  const r = await fetch(path, opt);
  let j = null;
  try { j = await r.json(); } catch (_) { /* not JSON */ }
  if (!r.ok) throw new Problem(r.status, j);
  return j;
}

function fileUrl(it, token) {
  const n = encodeURIComponent(it.name);
  return token ? `s/${token}/f/${it.id}/${n}` : `f/${it.id}/${n}`;
}

function showUsage(u) {
  if (!u) return;
  me.usage = u;
  $("use").hidden = false;
  const pct = u.limit > 0 ? Math.min(100, (u.used / u.limit) * 100) : 100;
  $("use-fill").style.width = pct + "%";
  $("use").querySelector(".meter").classList.toggle("full", pct >= 95);
  $("use-text").textContent = `${size(u.used)} of ${size(u.limit)} used`;
}

function setNav(which) {
  for (const a of document.querySelectorAll(".links a")) {
    if (a.getAttribute("href") === which) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
}

function fail(e) {
  main.replaceChildren(el("p", { class: "note warn" }, e.message || String(e)));
}

// --- a small dialog instead of the browser's prompt() ------------------------

function ask(title, body, okText, check) {
  const d = $("dlg");
  $("dlg-title").textContent = title;
  $("dlg-body").replaceChildren(...[].concat(body));
  $("dlg-ok").textContent = okText || "OK";
  $("dlg-ok").hidden = okText === null;
  $("dlg-err").hidden = true;
  return new Promise((done) => {
    const finish = (v) => { d.close(); cleanup(); done(v); };
    const onSubmit = async (ev) => {
      ev.preventDefault();
      try {
        const v = check ? await check() : true;
        finish(v);
      } catch (e) {
        $("dlg-err").textContent = e.message;
        $("dlg-err").hidden = false;
      }
    };
    const onCancel = () => finish(undefined);
    const cleanup = () => {
      $("dlg-form").removeEventListener("submit", onSubmit);
      $("dlg-cancel").removeEventListener("click", onCancel);
      d.removeEventListener("cancel", onCancel);
    };
    $("dlg-form").addEventListener("submit", onSubmit);
    $("dlg-cancel").addEventListener("click", onCancel);
    d.addEventListener("cancel", onCancel);
    d.showModal();
    const first = d.querySelector("#dlg-body input, #dlg-body select");
    if (first) { first.focus(); if (first.select) first.select(); }
  });
}

// --- my files ------------------------------------------------------------------

let here = null; // the folder shown

async function showFolder(folder) {
  setNav("#/");
  here = folder;
  const q = folder ? `?folder=${folder}` : "";
  const d = await api("GET", "api/items" + q);
  showUsage(d.usage);
  const crumbs = el("nav", { class: "crumbs", "aria-label": "Folders" },
    d.path.length ? el("a", { href: "#/" }, "My files") : el("h2", {}, "My files"));
  d.path.forEach((c, i) => {
    crumbs.append(el("span", { class: "sep", "aria-hidden": "true" }, "›"));
    crumbs.append(i === d.path.length - 1 ? el("h2", {}, c.name) : el("a", { href: `#/d/${c.id}` }, c.name));
  });
  const head = el("div", { class: "head" }, crumbs,
    el("div", { class: "acts" },
      el("button", { class: "btn primary", id: "upload-btn", onclick: () => $("pick").click() }, "Upload"),
      el("button", { class: "btn", id: "folder-btn", onclick: newFolder }, "New folder")));
  const notes = [];
  if (d.usage.used >= d.usage.limit) notes.push(el("p", { class: "note warn" }, "You are at your limit. Delete something, or empty the Bin, to put more in."));
  const list = d.items.length
    ? el("ul", { class: "rows", id: "items" }, d.items.map((it) => row(it)))
    : el("p", { class: "empty" }, folder ? "This folder is empty. Drop files here or press Upload." : "Nothing here yet. Drop files here or press Upload.");
  const drop = el("div", { class: "drop" }, list);
  dropZone(drop);
  main.replaceChildren(head, ...notes, drop);
}

function row(it, token) {
  const ico = el("span", { class: "ico" + (it.folder ? " dir" : ""), "aria-hidden": "true" }, it.folder ? "DIR" : kindOf(it.name));
  const link = it.folder
    ? el("a", { href: token ? `#/s/${token}/${it.id}` : `#/d/${it.id}` }, it.name)
    : el("a", { href: fileUrl(it, token), target: "_blank", rel: "noopener" }, it.name);
  const meta = el("span", { class: "meta" }, it.folder ? when(it.updated_at) : `${size(it.size)} · ${when(it.updated_at)}`);
  const acts = el("div", { class: "row-acts" });
  if (!it.folder) acts.append(el("a", { class: "btn small", href: fileUrl(it, token) + "?download", download: it.name }, "Download"));
  if (!token) {
    acts.append(
      el("button", { class: "btn small", onclick: () => rename(it) }, "Rename"),
      el("button", { class: "btn small", onclick: () => move(it) }, "Move"),
      el("button", { class: "btn small", onclick: () => share(it) }, "Link"),
      el("button", { class: "btn small danger", onclick: () => toBin(it) }, "Delete"));
  }
  return el("li", { "data-id": it.id }, el("span", { class: "name" }, ico, link), meta, acts);
}

async function newFolder() {
  const input = el("input", { id: "folder-name", type: "text", maxlength: "200", autocomplete: "off" });
  const ok = await ask("New folder", el("label", {}, "Name", input), "Make", () =>
    api("POST", "api/folders", { parent: here, name: input.value }));
  if (ok) route();
}

async function rename(it) {
  const input = el("input", { id: "new-name", type: "text", maxlength: "200", value: it.name, autocomplete: "off" });
  const ok = await ask(`Rename “${it.name}”`, el("label", {}, "New name", input), "Rename", () =>
    api("PATCH", `api/items/${it.id}`, { name: input.value }));
  if (ok) route();
}

async function move(it) {
  const { folders } = await api("GET", "api/folders");
  const sel = el("select", { id: "move-to" }, el("option", { value: "" }, "My files (the top)"));
  for (const f of folders) {
    if (f.id === it.id) continue;
    sel.append(el("option", { value: String(f.id), selected: f.id === it.parent }, f.name));
  }
  const ok = await ask(`Move “${it.name}”`, el("label", {}, "Into", sel), "Move", () =>
    api("PATCH", `api/items/${it.id}`, { parent: sel.value ? Number(sel.value) : null }));
  if (ok) route();
}

function linkUrl(token) {
  return `${location.origin}${location.pathname}#/s/${token}`;
}

async function share(it) {
  const { token } = await api("POST", "api/links", { item: it.id });
  const url = linkUrl(token);
  const input = el("input", { id: "link-url", type: "text", readonly: true, value: url });
  const copy = el("button", { type: "button", class: "btn", onclick: async () => {
    input.select();
    try { await navigator.clipboard.writeText(url); copy.textContent = "Copied"; } catch (_) { copy.textContent = "Select and copy"; }
  } }, "Copy");
  await ask(`A link to “${it.name}”`, [
    el("p", { class: "muted" }, "Anyone on this hub who may use Files can open this link and download what it points to. Nobody can change it. Stop the link in Links."),
    el("div", { class: "copy" }, input, copy),
    el("p", { class: "muted" }, "Whoever opens it should open Files from DeltOS first, then paste the link."),
  ], null);
  route();
}

async function toBin(it) {
  await api("DELETE", `api/items/${it.id}`);
  toast(`“${it.name}” is in the Bin.`);
  route();
}

let toastTimer;
function toast(text) {
  let t = $("toast");
  if (!t) { t = el("p", { id: "toast", class: "note", role: "status" }); main.before(t); }
  t.textContent = text;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.remove(), 4000);
}

// --- uploads, in parts, carried on after a cut (§4) --------------------------

const KEPT = "deltos.files.uploads";
const kept = () => { try { return JSON.parse(localStorage.getItem(KEPT) || "{}"); } catch (_) { return {}; } };
const keep = (m) => localStorage.setItem(KEPT, JSON.stringify(m));
const fileKey = (f) => `${f.name}|${f.size}|${f.lastModified}`;

function upRow(name) {
  $("ups").hidden = false;
  const fill = el("span");
  const text = el("span", { class: "meta" }, "Waiting");
  const li = el("li", {}, el("span", { class: "name" }, name), text, el("div", { class: "bar-line" }, fill));
  $("up-list").append(li);
  return {
    at(n, of) { fill.style.width = (of ? (n / of) * 100 : 100) + "%"; text.textContent = `${size(n)} of ${size(of)}`; },
    done() { li.classList.add("done"); fill.style.width = "100%"; text.textContent = "Done"; },
    failed(why) { li.classList.add("failed"); text.textContent = why; },
  };
}

async function sendFile(f, folder) {
  const r = upRow(f.name);
  const k = fileKey(f);
  const m = kept();
  let u = null;
  // the same file chosen again goes on where it stopped
  if (m[k]) {
    try {
      const { uploads } = await api("GET", "api/uploads");
      u = uploads.find((x) => x.id === m[k]) || null;
    } catch (_) { u = null; }
  }
  try {
    if (!u) {
      const s = await api("POST", "api/uploads", { parent: folder, name: f.name, size: f.size });
      u = s.upload;
      part = s.part || part;
      m[k] = u.id;
      keep(m);
    }
    let at = u.received;
    r.at(at, f.size);
    let tries = 0;
    while (at < f.size) {
      const chunk = f.slice(at, Math.min(at + part, f.size));
      try {
        const got = await api("PUT", `api/uploads/${u.id}?at=${at}`, undefined, chunk);
        at = got.received;
        tries = 0;
      } catch (e) {
        if (e.status === 409 && e.body && typeof e.body.received === "number") { at = e.body.received; continue; }
        if (e.status && e.status < 500) throw e;
        // the Wi-Fi dropped: wait and try the same part again
        if (++tries > 8) throw e;
        r.failed("Waiting for the network…");
        await new Promise((ok) => setTimeout(ok, Math.min(30000, 1000 * 2 ** tries)));
      }
      r.at(at, f.size);
    }
    await api("POST", `api/uploads/${u.id}/done`, {});
    const m2 = kept(); delete m2[k]; keep(m2);
    r.done();
    return true;
  } catch (e) {
    r.failed(e.message + (u ? " Choose the same file again to carry on." : ""));
    return false;
  }
}

async function sendAll(files) {
  const folder = here;
  for (const f of files) await sendFile(f, folder);
  route();
}

$("ups-close").addEventListener("click", () => { $("ups").hidden = true; $("up-list").replaceChildren(); });

$("pick").addEventListener("change", (ev) => {
  const files = [...ev.target.files];
  ev.target.value = "";
  if (files.length) sendAll(files);
});

function dropZone(z) {
  z.addEventListener("dragover", (e) => { e.preventDefault(); z.classList.add("over"); });
  z.addEventListener("dragleave", () => z.classList.remove("over"));
  z.addEventListener("drop", (e) => {
    e.preventDefault();
    z.classList.remove("over");
    const files = [...(e.dataTransfer.files || [])].filter((f) => f.size > 0 || f.type);
    if (files.length) sendAll(files);
  });
}

// --- links, Bin, a link someone gave you -------------------------------------

async function showLinks() {
  setNav("#/links");
  const { links } = await api("GET", "api/links");
  const input = el("input", { id: "open-link", class: "field", type: "text", placeholder: "Paste a link someone gave you", autocomplete: "off" });
  const open = el("form", { class: "inline", onsubmit: (e) => {
    e.preventDefault();
    const m = input.value.match(/#\/s\/([0-9a-fA-F]{32})/) || input.value.match(/^\s*([0-9a-fA-F]{32})\s*$/);
    if (m) location.hash = `#/s/${m[1].toLowerCase()}`;
    else toast("That is not a Files link.");
  } }, input, el("button", { class: "btn", type: "submit" }, "Open"));
  const list = links.length
    ? el("ul", { class: "rows", id: "link-list" }, links.map((l) => el("li", {},
        el("span", { class: "name" }, el("span", { class: "ico" + (l.item.folder ? " dir" : "") }, l.item.folder ? "DIR" : kindOf(l.item.name)), l.item.name),
        el("span", { class: "meta" }, "Made " + when(l.created_at)),
        el("div", { class: "row-acts" }, el("button", { class: "btn small danger", onclick: async () => {
          await api("DELETE", `api/links/${l.id}`);
          toast("That link no longer works.");
          route();
        } }, "Stop")))))
    : el("p", { class: "empty" }, "You have made no links. Press Link beside a file or folder to make one.");
  main.replaceChildren(
    el("div", { class: "head" }, el("h2", {}, "Open a link")), open,
    el("div", { class: "head" }, el("h2", {}, "Your links")),
    el("p", { class: "muted" }, "Anyone on this hub who may use Files can open these. Stop one and it no longer works."),
    list);
}

async function showBin() {
  setNav("#/bin");
  const { items, days } = await api("GET", "api/bin");
  const list = items.length
    ? el("ul", { class: "rows", id: "bin-list" }, items.map((it) => el("li", {},
        el("span", { class: "name" }, el("span", { class: "ico" + (it.folder ? " dir" : "") }, it.folder ? "DIR" : kindOf(it.name)), it.name),
        el("span", { class: "meta" }, (it.folder ? "" : size(it.size) + " · ") + "deleted " + when(it.binned_at)),
        el("div", { class: "row-acts" },
          el("button", { class: "btn small", onclick: async () => { await api("POST", `api/bin/${it.id}/restore`, {}); toast(`“${it.name}” is back.`); route(); } }, "Put back"),
          el("button", { class: "btn small danger", onclick: async () => { await api("DELETE", `api/bin/${it.id}`); route(); } }, "Delete for good")))))
    : el("p", { class: "empty" }, "The Bin is empty.");
  const empty = items.length ? el("button", { class: "btn danger", id: "empty-bin", onclick: async () => {
    const ok = await ask("Empty the Bin?", el("p", {}, "Everything in the Bin goes for good. This cannot be undone."), "Empty the Bin");
    if (ok) { await api("DELETE", "api/bin"); route(); }
  } }, "Empty the Bin") : null;
  const u = me.usage;
  main.replaceChildren(
    el("div", { class: "head" }, el("h2", {}, "Bin"), empty),
    el("p", { class: "muted" }, `Things you delete wait here for ${days} days, then go for good.` + (u && u.in_bin ? ` They still count toward your limit: ${size(u.in_bin)} now.` : "")),
    list);
}

async function showShared(token, folder) {
  setNav("");
  const q = folder ? `?folder=${folder}` : "";
  const d = await api("GET", `api/s/${token}${q}`);
  const crumbs = el("nav", { class: "crumbs" });
  d.path.forEach((c, i) => {
    if (i) crumbs.append(el("span", { class: "sep", "aria-hidden": "true" }, "›"));
    crumbs.append(i === d.path.length - 1 ? el("h2", {}, c.name) : el("a", { href: `#/s/${token}/${c.id}` }, c.name));
  });
  main.replaceChildren(
    el("div", { class: "head" }, crumbs),
    el("p", { class: "muted" }, `Shared by ${d.from || "someone on this hub"}. You can open and download, not change.`),
    d.items.length ? el("ul", { class: "rows", id: "shared" }, d.items.map((it) => row(it, token))) : el("p", { class: "empty" }, "This folder is empty."));
}

// --- Manage: limits and the box's room (§5) ----------------------------------

const GiB = 1024 ** 3;
const toGiB = (b) => Math.round((b / GiB) * 100) / 100;

async function showManage() {
  setNav("#/manage");
  if (!me.manage) {
    main.replaceChildren(el("p", { class: "note warn" }, "Only an admin, over a secure (https) connection, can manage Files."));
    return;
  }
  const d = await api("GET", "api/admin");
  const total = d.people.reduce((a, p) => a + p.used, 0);
  const cards = el("div", { class: "cards" },
    el("div", { class: "card" }, el("span", { class: "muted" }, "Free on the hub"), el("b", {}, size(d.disk.free)), el("span", { class: "muted" }, `of ${size(d.disk.total)}`)),
    el("div", { class: "card" }, el("span", { class: "muted" }, "Always kept free"), el("b", {}, size(d.disk.reserve)), el("span", { class: "muted" }, "for packs, backups and updates")),
    el("div", { class: "card" }, el("span", { class: "muted" }, "Everyone's files"), el("b", {}, size(total)), el("span", { class: "muted" }, `${d.people.length} people`)));
  const def = el("input", { id: "default-limit", class: "field", type: "number", min: "0", step: "0.5", value: String(toGiB(d.default_limit)) });
  const defForm = el("form", { class: "inline", onsubmit: async (e) => {
    e.preventDefault();
    try { await api("PUT", "api/admin/default", { limit: Math.round(Number(def.value) * GiB) }); toast("Saved."); route(); } catch (x) { toast(x.message); }
  } }, el("label", { for: "default-limit" }, "Limit for everyone, in GB"), def, el("button", { class: "btn", type: "submit" }, "Save"));
  const rows = d.people.map((p) => {
    const inp = el("input", { type: "number", min: "0", step: "0.5", value: String(toGiB(p.limit)), "aria-label": `Limit for ${p.name}, in GB` });
    return el("tr", { "data-profile": p.profile },
      el("td", {}, p.name),
      el("td", {}, `${size(p.used)}`, el("br"), el("span", { class: "muted" }, `${p.files} files`)),
      el("td", {}, inp, " ", p.own_limit ? el("span", { class: "muted" }, "their own") : el("span", { class: "muted" }, "default")),
      el("td", {}, el("div", { class: "row-acts" },
        el("button", { class: "btn small", onclick: async () => {
          try { await api("PUT", `api/admin/people/${encodeURIComponent(p.profile)}`, { limit: Math.round(Number(inp.value) * GiB) }); toast("Saved."); route(); } catch (x) { toast(x.message); }
        } }, "Set"),
        p.own_limit ? el("button", { class: "btn small", onclick: async () => {
          await api("PUT", `api/admin/people/${encodeURIComponent(p.profile)}`, { limit: null }); route();
        } }, "Use default") : null)));
  });
  main.replaceChildren(
    el("div", { class: "head" }, el("h2", {}, "Manage Files")),
    cards, defForm,
    el("p", { class: "muted" }, "A limit lower than what someone keeps takes nothing away: they can open and delete, but put nothing more in until they are under it. Only people who have opened Files are listed."),
    d.people.length
      ? el("table", { class: "people", id: "people" }, el("thead", {}, el("tr", {}, el("th", {}, "Person"), el("th", {}, "Uses"), el("th", {}, "Limit (GB)"), el("th", {}))), el("tbody", {}, rows))
      : el("p", { class: "empty" }, "Nobody has used Files yet."));
}

// --- routing -------------------------------------------------------------------

async function route() {
  const h = location.hash.replace(/^#\/?/, "");
  const p = h.split("/");
  try {
    if (p[0] === "d" && /^\d+$/.test(p[1] || "")) await showFolder(Number(p[1]));
    else if (p[0] === "bin") await showBin();
    else if (p[0] === "links") await showLinks();
    else if (p[0] === "manage") await showManage();
    else if (p[0] === "s" && p[1]) await showShared(p[1], /^\d+$/.test(p[2] || "") ? Number(p[2]) : null);
    else await showFolder(null);
  } catch (e) {
    if (e.status === 404 && p[0] === "s") fail(new Error("This link does not work any more. Ask whoever gave it to you for a new one."));
    else if (e.status === 404) { location.hash = "#/"; }
    else fail(e);
  }
}

async function start() {
  try {
    me = await api("GET", "api/me");
    showUsage(me.usage);
    $("manage-link").hidden = !me.manage;
    const up = await api("GET", "api/uploads");
    part = up.part || part;
    if (up.uploads.length) toast(`You have ${up.uploads.length} upload${up.uploads.length > 1 ? "s" : ""} not finished. Choose the same file again to carry on.`);
  } catch (e) {
    fail(e);
    return;
  }
  addEventListener("hashchange", route);
  route();
}

start();
