// Email (docs/mail.md §12): letters between the hub's people. Who is asking
// comes from deltd; this page only asks the app's own /api. Every word
// anyone wrote is put on the page as text, never as HTML.
"use strict";

const $ = (id) => document.getElementById(id);
const main = $("main");
const side = $("side");
let me = { profile: "", name: "", anyone: false, moderate: false, unread: 0, used: 0, limit: 0 };
let letters = [];       // the open folder or search, newest first
let where = "inbox";    // the folder shown, or "search" or "drafts"
let query = "";
let openId = null;      // the letter shown
let seq = 0;            // where /api/events left off
let editor = null;      // the draft being written: { id, saving, dirty, timer }

const FOLDERS = [
  ["inbox", "Inbox"], ["starred", "Starred"], ["sent", "Sent"], ["drafts", "Drafts"], ["archive", "Archive"], ["bin", "Bin"],
];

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

/** replaceChildren, leaving out the parts that are not there (null, false). */
function fill(node, ...kids) { node.replaceChildren(...kids.flat().filter((k) => k !== null && k !== undefined && k !== false)); }

function when(t, long) {
  const d = new Date(t * 1000), now = new Date();
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (long) return d.toLocaleDateString([], { weekday: "short", day: "numeric", month: "short", year: "numeric" }) + ", " + time;
  if (d.toDateString() === now.toDateString()) return time;
  const days = (now - d) / 86400000;
  return d.toLocaleDateString([], { day: "numeric", month: "short", year: days > 300 ? "numeric" : undefined });
}

function size(n) {
  if (n < 1024) return n + " B";
  if (n < 1048576) return Math.round(n / 1024) + " KB";
  return (n / 1048576).toFixed(n < 10485760 ? 1 : 0) + " MB";
}

const initials = (n) => (n || "?").trim().split(/\s+/).slice(0, 2).map((w) => w[0]).join("").toUpperCase();
function hue(s) { let h = 0; for (const c of s || "") h = (h * 31 + c.charCodeAt(0)) % 360; return h; }
/** A round mark with the initials; its colour set through CSSOM (the policy refuses style attributes). */
function avatar(name, id) {
  const a = el("span", { class: "av", "aria-hidden": "true" }, initials(name));
  a.style.setProperty("--h", String(hue(id)));
  return a;
}

/** A letter's words, with web addresses as links that open elsewhere. */
function words(text) {
  const out = [];
  const re = /\bhttps?:\/\/[^\s<>"]+[^\s<>".,;:!?)\]]/g;
  let at = 0, m;
  while ((m = re.exec(text))) {
    if (m.index > at) out.push(text.slice(at, m.index));
    out.push(el("a", { href: m[0], target: "_blank", rel: "noopener noreferrer" }, m[0]));
    at = m.index + m[0].length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}

class Problem extends Error {
  constructor(status, body) {
    super((body && body.error && body.error.detail) || ("Email said " + status));
    this.status = status;
    this.body = body;
  }
}

async function api(method, path, body) {
  const opt = { method, headers: {}, credentials: "same-origin" };
  if (body !== undefined) {
    opt.headers["Content-Type"] = "application/json";
    opt.body = JSON.stringify(body);
  }
  const r = await fetch(path, opt);
  let j = null;
  try { j = await r.json(); } catch (_) { /* not JSON */ }
  if (!r.ok) throw new Problem(r.status, j);
  return j;
}

let toastTimer = null;
function say(text, bad) {
  const t = $("toast");
  t.replaceChildren(el("p", { class: "note" + (bad ? " warn" : "") }, text));
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.replaceChildren(), 6000);
}
const failed = (e) => say(e.message || String(e), true);

/** A small form in a dialog; resolves with what `check` gives, or null. */
function ask(title, body, okText, check) {
  const d = $("dlg");
  $("dlg-title").textContent = title;
  $("dlg-body").replaceChildren(...[body].flat());
  $("dlg-ok").textContent = okText || "OK";
  $("dlg-err").hidden = true;
  return new Promise((done) => {
    const finish = (v) => { d.close(); $("dlg-form").onsubmit = null; $("dlg-cancel").onclick = null; done(v); };
    $("dlg-form").onsubmit = async (e) => {
      e.preventDefault();
      try { finish(check ? await check() : true); } catch (x) { $("dlg-err").textContent = x.message; $("dlg-err").hidden = false; }
    };
    $("dlg-cancel").onclick = () => finish(null);
    d.oncancel = () => finish(null);
    d.showModal();
    d.querySelector("input, textarea, select")?.focus();
  });
}
const confirmIt = (title, text, okText) => ask(title, el("p", {}, text), okText);

// --- folders -----------------------------------------------------------------

function renderFolders() {
  fill($("folders"), el("ul", {}, FOLDERS.map(([id, name]) => el("li", {},
    el("a", { href: "#/f/" + id, class: "folder" + (where === id ? " on" : ""), "aria-current": where === id ? "page" : null },
      el("span", { class: "grow" }, name),
      id === "inbox" && me.unread ? el("span", { class: "count", "aria-label": me.unread + " unread" }, String(me.unread > 99 ? "99+" : me.unread)) : null)))),
    el("ul", { class: "more" },
      el("li", {}, el("a", { href: "#/blocks", class: "folder" + (where === "blocks" ? " on" : "") }, "Blocked")),
      me.moderate ? el("li", {}, el("a", { href: "#/reports", class: "folder" + (where === "reports" ? " on" : "") }, "Reports")) : null),
    me.limit ? el("p", { class: "room muted" }, `You have used ${size(me.used)} of ${size(me.limit)}`) : null);
  document.title = me.unread ? `(${me.unread}) Email` : "Email";
}

function fromLine(l) {
  if (where === "sent" || where === "drafts" || (l.from === me.profile && where !== "inbox")) return "To: " + (l.to.join(", ") || "nobody yet");
  return l.from === me.profile ? "You" : l.from_name;
}

function renderList() {
  const title = where === "search" ? `Search: ${query}` : (FOLDERS.find(([id]) => id === where) || [, ""])[1];
  const empty = {
    inbox: "No letters yet.", starred: "Star a letter to keep it here.", sent: "Nothing sent yet.", archive: "Letters you archive are kept here.",
    bin: "The Bin is empty. Letters here go for good after 30 days.", drafts: "No drafts.", search: "Nothing found in your letters.",
  }[where] || "";
  const rows = letters.map((l) => {
    const href = where === "drafts" ? `#/d/${l.id}` : `#/m/${l.id}`;
    return el("li", {},
      el("a", { href, class: "letter" + (l.read === false ? " unread" : "") + (openId === l.id ? " on" : ""), "aria-current": openId === l.id ? "page" : null },
        avatar(l.from_name || me.name, l.from || me.profile),
        el("span", { class: "tx" },
          el("span", { class: "top" },
            el("b", {}, fromLine(l)),
            el("small", { class: "muted" }, when(l.at))),
          el("span", { class: "subj" }, l.removed ? "Removed by a moderator" : (l.subject || "(no subject)")),
          el("span", { class: "muted line" }, l.snippet || "")),
        el("span", { class: "marks" },
          l.starred ? el("span", { class: "star", "aria-label": "starred" }, "★") : null,
          l.files ? el("span", { class: "clip", "aria-label": l.files + " files" }, "📎") : null)));
  });
  fill(side,
    el("div", { class: "side-head" }, el("h2", {}, title),
      where === "bin" && letters.length ? el("small", { class: "muted" }, "Emptied after 30 days") : null),
    rows.length ? el("ul", { class: "letters" }, rows) : el("p", { class: "empty" }, empty),
    letters.length >= 50 && where !== "drafts" ? el("button", { type: "button", class: "btn small more-btn", onclick: loadMore }, "Show older letters") : null);
}

async function loadMe() {
  me = await api("GET", "api/me");
  renderFolders();
}

async function loadList() {
  if (where === "drafts") {
    const d = (await api("GET", "api/drafts")).drafts;
    letters = d.map((x) => ({ id: x.id, from: me.profile, from_name: me.name, to: [...x.to, ...x.cc].map((a) => a.name), subject: x.subject, snippet: x.body.slice(0, 140), at: x.updated_at, files: x.files.length }));
  } else if (where === "search") {
    letters = (await api("GET", "api/mail?q=" + encodeURIComponent(query))).letters;
  } else if (FOLDERS.some(([id]) => id === where)) {
    letters = (await api("GET", "api/mail?folder=" + where)).letters;
  }
  renderList();
}

async function loadMore() {
  const last = letters[letters.length - 1];
  if (!last) return;
  const q = where === "search" ? "q=" + encodeURIComponent(query) : "folder=" + where;
  letters = letters.concat((await api("GET", `api/mail?${q}&before=${last.id}`)).letters);
  renderList();
}

// --- one letter --------------------------------------------------------------

function people(list) { return list.map((a) => a.name).join(", "); }

async function showLetter(id) {
  const l = await api("GET", `api/mail/${id}`);
  openId = id;
  const mine = l.from === me.profile;
  const inBin = l.folder === "bin";
  const acts = [];
  if (!l.removed) {
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => compose({ reply: l }) }, "Reply"));
    if (l.to.length + l.cc.length > 1 || mine) acts.push(el("button", { type: "button", class: "btn small", onclick: () => compose({ reply: l, all: true }) }, "Reply all"));
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => compose({ forward: l }) }, "Forward"));
  }
  acts.push(el("button", { type: "button", class: "btn small", "aria-pressed": l.starred ? "true" : "false", onclick: () => file(l, { starred: !l.starred }) }, l.starred ? "★ Starred" : "☆ Star"));
  if (inBin) {
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => file(l, { folder: "inbox" }, "Put back.") }, "Put back"));
    acts.push(el("button", { type: "button", class: "btn small danger", onclick: () => forever(l) }, "Delete for good"));
  } else {
    if (l.folder !== "archive" && !mine) acts.push(el("button", { type: "button", class: "btn small", onclick: () => file(l, { folder: "archive" }, "Archived.", true) }, "Archive"));
    if (l.folder === "archive") acts.push(el("button", { type: "button", class: "btn small", onclick: () => file(l, { folder: "inbox" }, "Back in your Inbox.") }, "Move to Inbox"));
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => file(l, { folder: "bin" }, "In the Bin. It goes for good after 30 days.", true) }, "Bin"));
  }
  if (!mine && !l.removed) {
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => report(l) }, "Report"));
    acts.push(el("button", { type: "button", class: "btn small danger", onclick: () => block(l) }, "Block " + l.from_name));
  }
  const files = l.files.length ? el("ul", { class: "files" }, l.files.map((f) => el("li", {},
    el("span", { class: "fname" }, f.name), el("small", { class: "muted" }, size(f.size)),
    /^(image\/(png|jpeg|gif|webp)|application\/pdf|text\/plain)$/.test(f.type)
      ? el("a", { class: "btn small", href: `api/mail/${l.id}/files/${f.n}?view=1`, target: "_blank", rel: "noopener" }, "Open") : null,
    el("a", { class: "btn small", href: `api/mail/${l.id}/files/${f.n}`, download: f.name }, "Download")))) : null;
  const thread = l.thread_letters.length ? el("section", { class: "thread" },
    el("h3", {}, "In this conversation"),
    el("ul", { class: "rows" }, l.thread_letters.map((t) => el("li", {},
      el("a", { href: `#/m/${t.id}`, class: "grow" }, (t.from === me.profile ? "You" : t.from_name) + ": " + (t.subject || "(no subject)")),
      el("small", { class: "muted" }, when(t.at)))))) : null;
  main.replaceChildren(el("article", { class: "reading" },
    el("div", { class: "head" },
      el("a", { class: "back", href: "#/f/" + (where === "search" || where === "drafts" ? "inbox" : where), "aria-label": "Back to the letters" }, "‹"),
      el("h2", { class: "grow" }, l.subject || "(no subject)")),
    el("div", { class: "acts" }, acts),
    el("div", { class: "who" },
      avatar(l.from_name, l.from),
      el("div", { class: "grow" },
        el("p", {}, el("b", {}, mine ? "You" : l.from_name), el("span", { class: "muted" }, " · " + when(l.at, true))),
        el("p", { class: "muted" }, "To: " + people(l.to)),
        l.cc.length ? el("p", { class: "muted" }, "Cc: " + people(l.cc)) : null,
        l.bcc.length ? el("p", { class: "muted" }, "Bcc: " + people(l.bcc)) : null)),
    l.removed
      ? el("p", { class: "note" }, "A moderator removed this letter. Its words and files are gone for everyone.")
      : el("div", { class: "body" }, words(l.body || "")),
    files,
    thread));
  main.focus();
  // reading it marks it read; the counts move
  const row = letters.find((x) => x.id === id);
  if (row && row.read === false) { row.read = true; me.unread = Math.max(0, me.unread - 1); renderFolders(); }
  renderList();
}

async function file(l, patch, done, leave) {
  try {
    await api("PATCH", `api/mail/${l.id}`, patch);
    if (done) say(done);
    await loadMe();
    await loadList();
    if (leave) { openId = null; location.hash = "#/f/" + where; } else await showLetter(l.id);
  } catch (e) { failed(e); }
}

async function forever(l) {
  if (!(await confirmIt("Delete this letter for good?", "It goes from your mailbox now. Other people keep their own copies.", "Delete for good"))) return;
  try { await api("DELETE", `api/mail/${l.id}`); openId = null; location.hash = "#/f/bin"; await loadList(); } catch (e) { failed(e); }
}

async function report(l) {
  const reason = el("textarea", { rows: "3", maxlength: "500", placeholder: "What is wrong with it? (optional)" });
  const ok = await ask("Report this letter", [
    el("p", { class: "muted" }, "A teacher who moderates Email will see this one letter and what you write here. Nothing else in your mailbox."),
    el("label", {}, "Your words", reason)], "Report", async () => {
      await api("POST", `api/mail/${l.id}/report`, { reason: reason.value });
      return true;
    });
  if (ok) say("Reported. A teacher will look at it.");
}

async function block(l) {
  if (!(await confirmIt("Block " + l.from_name + "?", "Their letters stop reaching you, and you cannot write to them. They are not told. You can unblock them in Blocked.", "Block"))) return;
  try { await api("PUT", `api/blocks/${encodeURIComponent(l.from)}`, {}); say(l.from_name + " is blocked."); } catch (e) { failed(e); }
}

// --- writing -----------------------------------------------------------------

function quoted(l) {
  const head = `On ${when(l.at, true)}, ${l.from_name} wrote:`;
  return "\n\n" + head + "\n" + (l.body || "").split("\n").map((x) => "> " + x).join("\n");
}

/** Start a draft (new, reply, reply all, forward) and open it. */
async function compose({ reply, all, forward } = {}) {
  const v = { to: [], cc: [], bcc: [], subject: "", body: "" };
  if (reply) {
    v.reply_to = reply.id;
    v.subject = /^re:/i.test(reply.subject) ? reply.subject : "Re: " + reply.subject;
    v.body = quoted(reply);
    if (reply.from === me.profile) v.to = reply.to.map(spec).filter(Boolean);
    else v.to = [reply.from];
    if (all) {
      const others = [...reply.to, ...reply.cc].map(spec).filter((s) => s && s !== me.profile && !v.to.includes(s) && (me.anyone || !s.startsWith("class:")));
      v.cc = others;
    }
  }
  if (forward) {
    v.forward_of = forward.id;
    v.subject = /^fwd:/i.test(forward.subject) ? forward.subject : "Fwd: " + forward.subject;
    v.body = `\n\n---------- Forwarded letter ----------\nFrom: ${forward.from_name}\nDate: ${when(forward.at, true)}\nSubject: ${forward.subject}\nTo: ${people(forward.to)}\n\n${forward.body || ""}`;
  }
  try {
    const r = await api("POST", "api/drafts", v);
    location.hash = `#/d/${r.id}`;
  } catch (e) { failed(e); }
}

function spec(a) { return a.profile || (a.class ? "class:" + a.class : null); }

/** An address field: chips for who is on it, and a box that finds people. */
function addressField(label, list, onChange) {
  const chips = el("span", { class: "chips" });
  const input = el("input", { type: "text", "aria-label": label, autocomplete: "off", placeholder: list.length ? "" : "Type a name" });
  const found = el("ul", { class: "found", role: "listbox", hidden: true });
  const draw = () => {
    chips.replaceChildren(...list.map((a, i) => el("span", { class: "chip" }, a.name,
      el("button", { type: "button", class: "x", "aria-label": "Take " + a.name + " off", onclick: () => { list.splice(i, 1); draw(); onChange(); } }, "×"))));
    input.placeholder = list.length ? "" : "Type a name";
  };
  let t = null;
  const show = async () => {
    const q = input.value.trim();
    if (!q) { found.hidden = true; return; }
    let r;
    try { r = await api("GET", "api/people?q=" + encodeURIComponent(q)); } catch (e) { return; }
    const have = new Set(list.map(spec));
    const opts = [
      ...r.classes.map((c) => ({ class: c.class, name: "Class " + c.class, more: c.people + " people" })),
      ...r.people.map((p) => ({ profile: p.profile, name: p.name, more: [p.class, p.anyone ? "teacher" : ""].filter(Boolean).join(" · ") })),
    ].filter((o) => !have.has(spec(o))).slice(0, 8);
    found.replaceChildren(...(opts.length ? opts.map((o) => el("li", {}, el("button", { type: "button", class: "opt", onclick: () => {
      list.push({ profile: o.profile, class: o.class, name: o.name }); input.value = ""; found.hidden = true; draw(); onChange(); input.focus();
    } }, el("b", {}, o.name), o.more ? el("small", { class: "muted" }, " " + o.more) : null))) : [el("li", { class: "muted none" }, "Nobody by that name you can write to.")]));
    found.hidden = false;
  };
  input.addEventListener("input", () => { clearTimeout(t); t = setTimeout(show, 150); });
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); found.querySelector(".opt")?.click(); }
    if (e.key === "Backspace" && !input.value && list.length) { list.pop(); draw(); onChange(); }
  });
  input.addEventListener("blur", () => setTimeout(() => { found.hidden = true; }, 200));
  draw();
  return el("div", { class: "addr" }, el("label", {}, label), el("div", { class: "addr-in" }, chips, input), found);
}

async function showDraft(id) {
  const d = await api("GET", `api/drafts/${id}`);
  openId = null;
  editor = { id, dirty: false, timer: null, saving: null };
  const to = d.to, cc = d.cc, bcc = d.bcc;
  const subject = el("input", { type: "text", id: "subject", value: d.subject, maxlength: "200", "aria-label": "Subject", placeholder: "Subject" });
  const body = el("textarea", { id: "body", rows: "14", maxlength: "100000", "aria-label": "Your letter", placeholder: "Write your letter" });
  body.value = d.body;
  const status = el("small", { class: "muted saved" }, "Saved");
  const changed = () => {
    editor.dirty = true;
    status.textContent = "Saving…";
    clearTimeout(editor.timer);
    editor.timer = setTimeout(save, 1500);
  };
  const save = async () => {
    if (!editor || editor.id !== id) return;
    clearTimeout(editor.timer);
    if (!editor.dirty) return editor.saving;
    editor.dirty = false;
    editor.saving = api("PUT", `api/drafts/${id}`, { to: to.map(spec), cc: cc.map(spec), bcc: bcc.map(spec), subject: subject.value, body: body.value })
      .then(() => { status.textContent = "Saved"; })
      .catch((e) => { editor.dirty = true; status.textContent = "Not saved"; failed(e); });
    return editor.saving;
  };
  editor.save = save;
  subject.addEventListener("input", changed);
  body.addEventListener("input", changed);
  let showCc = cc.length > 0 || bcc.length > 0;
  const ccRow = el("div", { class: "cc-rows" });
  const drawCc = () => ccRow.replaceChildren(...(showCc ? [addressField("Cc", cc, changed), addressField("Bcc", bcc, changed)] : []));
  drawCc();
  const ccBtn = el("button", { type: "button", class: "lnk", onclick: () => { showCc = true; drawCc(); ccBtn.remove(); } }, "Cc and Bcc");
  const files = el("ul", { class: "files" });
  const drawFiles = (list) => files.replaceChildren(...list.map((f) => el("li", {},
    el("span", { class: "fname" }, f.name), el("small", { class: "muted" }, size(f.size)),
    el("button", { type: "button", class: "btn small", onclick: async () => {
      try { await api("DELETE", `api/drafts/${id}/files/${f.n}`); drawFiles((await api("GET", `api/drafts/${id}`)).files); } catch (e) { failed(e); }
    } }, "Take off"))));
  drawFiles(d.files);
  const pick = el("input", { type: "file", multiple: true, hidden: true, onchange: async () => {
    for (const f of pick.files) {
      if (f.size > 8 * 1048576) { say(`${f.name} is bigger than 8 MB. Put it in Files and send a link instead.`, true); continue; }
      status.textContent = `Attaching ${f.name}…`;
      const r = await fetch(`api/drafts/${id}/files?name=${encodeURIComponent(f.name)}`, { method: "POST", credentials: "same-origin", headers: { "Content-Type": f.type || "application/octet-stream" }, body: f });
      if (!r.ok) { const j = await r.json().catch(() => null); failed(new Problem(r.status, j)); }
    }
    pick.value = "";
    drawFiles((await api("GET", `api/drafts/${id}`)).files);
    status.textContent = "Saved";
  } });
  const send = async () => {
    if (!to.length) { say("Who is it for? Add someone in To.", true); return; }
    sendBtn.disabled = true;
    try {
      editor.dirty = true;
      await save();
      await api("POST", `api/drafts/${id}/send`);
      editor = null;
      say("Sent.");
      await loadMe();
      location.hash = "#/f/sent";
    } catch (e) { failed(e); sendBtn.disabled = false; }
  };
  const sendBtn = el("button", { type: "submit", class: "btn primary" }, "Send");
  const discard = el("button", { type: "button", class: "btn danger", onclick: async () => {
    if (!(await confirmIt("Delete this draft?", "Its words and files go now.", "Delete"))) return;
    try { await api("DELETE", `api/drafts/${id}`); editor = null; location.hash = "#/f/drafts"; } catch (e) { failed(e); }
  } }, "Delete draft");
  main.replaceChildren(el("form", { class: "compose", onsubmit: (e) => { e.preventDefault(); send(); } },
    el("div", { class: "head" },
      el("a", { class: "back", href: "#/f/drafts", "aria-label": "Back to drafts" }, "‹"),
      el("h2", { class: "grow" }, d.reply_to ? "Reply" : d.forward_of ? "Forward" : "New letter"), status),
    addressField("To", to, changed),
    ccRow, showCc ? null : ccBtn,
    el("label", { class: "subject" }, "Subject", subject),
    body,
    files,
    el("div", { class: "acts" }, sendBtn,
      el("button", { type: "button", class: "btn", onclick: () => pick.click() }, "Attach files"), pick,
      el("span", { class: "grow" }), discard)));
  body.addEventListener("keydown", (e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); send(); } });
  (to.length ? (d.reply_to ? body : subject) : main.querySelector(".addr input")).focus();
  if (d.reply_to) body.setSelectionRange(0, 0);
}

// --- blocked people, and reports for moderators ---------------------------

async function showBlocks() {
  const b = (await api("GET", "api/blocks")).blocks;
  main.replaceChildren(el("section", { class: "pane" },
    el("h2", {}, "Blocked"),
    el("p", { class: "muted" }, "Letters from people you blocked do not reach you, and you cannot write to them. They are not told."),
    b.length ? el("ul", { class: "rows" }, b.map((p) => el("li", {}, avatar(p.name, p.profile), el("span", { class: "grow" }, p.name),
      el("button", { type: "button", class: "btn small", onclick: async () => { await api("DELETE", `api/blocks/${encodeURIComponent(p.profile)}`).catch(failed); showBlocks(); } }, "Unblock"))))
      : el("p", { class: "empty" }, "You have not blocked anyone.")));
}

async function showReports() {
  if (!me.moderate) {
    main.replaceChildren(el("section", { class: "pane" }, el("h2", {}, "Reports"), el("p", { class: "note" }, "Only a teacher who moderates Email, over a secure connection (https), sees reports.")));
    return;
  }
  const r = await api("GET", "api/reports");
  const act = async (rep, action) => {
    try { await api("POST", `api/reports/${rep.id}`, { action }); say(action === "dismiss" ? "Report dismissed." : "Letter removed for everyone."); showReports(); } catch (e) { failed(e); }
  };
  const card = (rep) => el("li", { class: "report" },
    el("div", { class: "top" }, el("b", {}, rep.from_name + " was reported by " + rep.reporter_name), el("small", { class: "muted" }, when(rep.at))),
    rep.reason ? el("p", {}, "“" + rep.reason + "”") : null,
    el("div", { class: "quoted" },
      el("p", { class: "muted" }, "To: " + rep.to.join(", ")),
      el("p", {}, el("b", {}, rep.subject || "(no subject)")),
      el("p", { class: "body" }, rep.body || ""),
      rep.files.length ? el("p", { class: "muted" }, "Files: " + rep.files.join(", ")) : null),
    el("div", { class: "acts" },
      el("button", { type: "button", class: "btn small danger", onclick: () => act(rep, "remove") }, "Remove the letter"),
      el("button", { type: "button", class: "btn small", onclick: () => act(rep, "dismiss") }, "Nothing wrong")));
  const what = { remove: "removed a letter by", dismiss: "dismissed a report about" };
  main.replaceChildren(el("section", { class: "pane" },
    el("h2", {}, "Reports"),
    el("p", { class: "muted" }, "Each report shows the one letter reported. You cannot open anyone's mailbox."),
    r.reports.length ? el("ul", { class: "reports" }, r.reports.map(card)) : el("p", { class: "empty" }, "No reports waiting."),
    r.actions.length ? [el("h3", {}, "What moderators did"), el("ul", { class: "rows log" }, r.actions.map((a) => el("li", {},
      el("span", { class: "grow" }, a.by + " " + (what[a.what] || a.what) + (a.whom ? " " + a.whom : "")),
      el("small", { class: "muted" }, when(a.at)))))] : null));
}

// --- live: what is new, by long poll -----------------------------------------

async function listen() {
  for (;;) {
    try {
      const r = await api("GET", "api/events?after=" + seq);
      const was = seq;
      seq = r.seq;
      $("live").textContent = "";
      if (was && (r.changed || seq < was)) {
        await loadMe();
        if (!editor) await loadList();
      }
    } catch (e) {
      $("live").textContent = "Reconnecting…";
      await new Promise((ok) => setTimeout(ok, 5000));
    }
  }
}

// --- where we are ------------------------------------------------------------

async function route() {
  const h = location.hash || "#/f/inbox";
  if (editor && editor.save && !h.startsWith(`#/d/${editor.id}`)) { await editor.save(); editor = null; }
  const inMain = /^#\/(m|d)\/\d+$/.test(h) || ["#/new", "#/blocks", "#/reports"].includes(h);
  document.body.classList.toggle("in-main", inMain);
  document.body.classList.toggle("no-list", ["#/blocks", "#/reports"].includes(h));
  try {
    let m;
    if ((m = h.match(/^#\/f\/(\w+)$/)) && (FOLDERS.some(([id]) => id === m[1]))) {
      where = m[1]; openId = null; renderFolders(); await loadList();
      main.replaceChildren(el("section", { class: "pane welcome" }, el("p", { class: "muted" }, letters.length ? "Choose a letter to read it." : ""),
        el("a", { class: "btn primary", href: "#/new" }, "Write a letter")));
      return;
    }
    if ((m = h.match(/^#\/s\/(.*)$/))) {
      where = "search"; query = decodeURIComponent(m[1]); $("q").value = query; renderFolders(); await loadList();
      main.replaceChildren(el("section", { class: "pane welcome" }, el("p", { class: "muted" }, letters.length + (letters.length === 1 ? " letter" : " letters") + " found.")));
      return;
    }
    if ((m = h.match(/^#\/m\/(\d+)$/))) { if (!letters.some((l) => l.id === Number(m[1]))) await loadList().catch(() => {}); await showLetter(Number(m[1])); return; }
    if ((m = h.match(/^#\/d\/(\d+)$/))) { await showDraft(Number(m[1])); return; }
    if (h === "#/new") { await compose(); return; }
    if (h === "#/blocks") { where = "blocks"; renderFolders(); return showBlocks(); }
    if (h === "#/reports") { where = "reports"; renderFolders(); return showReports(); }
    location.hash = "#/f/inbox";
  } catch (e) {
    if (e.status === 404) { openId = null; say("That letter is not in your mailbox, or it is gone.", true); location.hash = "#/f/" + (FOLDERS.some(([id]) => id === where) ? where : "inbox"); }
    else failed(e);
  }
}

$("search").addEventListener("submit", (e) => {
  e.preventDefault();
  const q = $("q").value.trim();
  location.hash = q ? "#/s/" + encodeURIComponent(q) : "#/f/inbox";
});

window.addEventListener("beforeunload", () => { if (editor && editor.dirty) editor.save(); });
document.addEventListener("visibilitychange", () => { if (document.hidden && editor) editor.save(); });

(async () => {
  try {
    await loadMe();
  } catch (e) {
    main.replaceChildren(el("p", { class: "note warn" }, e.status === 403 ? "You may not use Email. Ask your teacher or the hub's admin." : "Email could not be reached. Open it again from DeltOS."));
    return;
  }
  seq = (await api("GET", "api/events?after=0").catch(() => ({ seq: 0 }))).seq;
  window.addEventListener("hashchange", route);
  await route();
  listen();
})();
