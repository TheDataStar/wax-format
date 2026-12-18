// Messages (docs/messages.md): conversations between the hub's people. Who
// is asking comes from deltd; this page only asks the app's own /api. Every
// word anyone wrote is put on the page as text, never as HTML.
"use strict";

const $ = (id) => document.getElementById(id);
const main = $("main");
const side = $("side");
let me = { profile: "", name: "", anyone: false, moderate: false, ready: false };
let list = [];          // my conversations, newest first
let open = null;        // the conversation shown: { id, thread }
let replyTo = null;     // the message being answered
let editing = null;     // the message of mine being changed
let seq = 0;            // where /api/events left off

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

function when(t) {
  const d = new Date(t * 1000), now = new Date();
  if (d.toDateString() === now.toDateString()) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const days = (now - d) / 86400000;
  if (days < 6) return d.toLocaleDateString([], { weekday: "short" }) + " " + d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return d.toLocaleDateString([], { day: "numeric", month: "short", year: days > 300 ? "numeric" : undefined });
}

const initials = (n) => (n || "?").trim().split(/\s+/).slice(0, 2).map((w) => w[0]).join("").toUpperCase();
function hue(s) { let h = 0; for (const c of s || "") h = (h * 31 + c.charCodeAt(0)) % 360; return h; }
/** A round mark with the initials; its colour set through CSSOM (the policy refuses style attributes). */
function avatar(name, id, cls) {
  const a = el("span", { class: "av" + (cls ? " " + cls : ""), "aria-hidden": "true" }, initials(name));
  a.style.setProperty("--h", String(hue(id)));
  return a;
}

/** A message's words, with web addresses as links that open elsewhere. */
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
    super((body && body.error && body.error.detail) || ("Messages said " + status));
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

/** A small form in a dialog; resolves with the form's values, or null. */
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

// --- the list of conversations ----------------------------------------------

function title(c) { return c.kind === "class" ? "Class " + c.name : c.name || "(nobody)"; }
function lastLine(c) {
  const m = c.last;
  if (!m) return c.kind === "class" ? "Everyone in your class" : "No messages yet";
  const who = m.author === me.profile ? "You" : m.author_name;
  if (m.removed) return who + ": message removed";
  return (c.kind === "direct" && m.author !== me.profile ? "" : who + ": ") + m.text;
}

function renderSide() {
  const items = list.map((c) => el("li", {},
    el("a", { href: `#/c/${c.id}`, class: "conv" + (open && open.id === c.id ? " on" : ""), "aria-current": open && open.id === c.id ? "page" : null },
      avatar(c.name, c.kind + c.name, c.kind),
      el("span", { class: "tx" },
        el("span", { class: "top" }, el("b", {}, title(c)), c.last ? el("small", { class: "muted" }, when(c.last.at)) : null),
        el("span", { class: "muted line" }, lastLine(c))),
      c.unread ? el("span", { class: "count", "aria-label": c.unread + " unread" }, String(c.unread > 99 ? "99+" : c.unread)) : null)));
  side.replaceChildren(
    el("div", { class: "side-head" },
      el("h2", {}, "Conversations"),
      el("a", { class: "btn primary small", href: "#/new" }, "New")),
    list.length ? el("ul", { class: "convs" }, items) : el("p", { class: "empty" }, me.ready ? "No conversations yet. Start one with New." : "Messages is just starting; your class appears in a moment."));
  const total = list.reduce((n, c) => n + c.unread, 0);
  document.title = total ? `(${total}) Messages` : "Messages";
}

async function loadList() {
  list = (await api("GET", "api/conversations")).conversations;
  renderSide();
}

// --- a conversation ----------------------------------------------------------

function memberNames(t) {
  const others = t.members.filter((m) => m.profile !== me.profile);
  return others.map((m) => m.name + (m.present ? "" : " (left the hub)")).join(", ");
}

function messageRow(m, t) {
  const mine = m.author === me.profile;
  const replied = m.reply_to ? t.messages.find((x) => x.id === m.reply_to) : null;
  const acts = [];
  if (!m.removed) {
    if (!t.conversation.read_only) acts.push(el("button", { type: "button", class: "lnk", onclick: () => startReply(m) }, "Reply"));
    if (mine) {
      acts.push(el("button", { type: "button", class: "lnk", onclick: () => startEdit(m) }, "Change"));
      acts.push(el("button", { type: "button", class: "lnk", onclick: () => removeMine(m) }, "Remove"));
    } else {
      acts.push(el("button", { type: "button", class: "lnk", onclick: () => report(m) }, "Report"));
    }
  }
  return el("li", { class: "msg" + (mine ? " mine" : ""), id: `m${m.id}` },
    mine ? null : avatar(m.author_name, m.author),
    el("div", { class: "bubble" },
      t.conversation.kind !== "direct" && !mine ? el("b", { class: "who" }, m.author_name) : null,
      replied ? el("a", { class: "quote", href: `#m${replied.id}` }, (replied.author === me.profile ? "You" : replied.author_name) + ": " + (replied.text || "message removed")) : null,
      m.removed
        ? el("p", { class: "gone" }, m.removed === "moderator" ? "Removed by a moderator" : "Message removed")
        : el("p", { class: "text" }, words(m.text)),
      el("div", { class: "meta" },
        el("small", { class: "muted" }, when(m.at) + (m.edited ? " · changed" : "")),
        acts.length ? el("span", { class: "acts" }, acts) : null)));
}

function composerNote(c) {
  if (c.read_only) return "This person is no longer on the hub, so you can read but not write here.";
  if (c.muted_until) return "A moderator has paused your messages here until " + when(c.muted_until) + ". You can still write to a teacher directly.";
  if (c.kind === "class" && c.teachers_only && !(me.anyone || me.moderate)) return "Only teachers write here. You can read everything.";
  return null;
}

function composer(t) {
  const c = t.conversation;
  const note = composerNote(c);
  if (note) return el("p", { class: "note compose-note" }, note);
  const box = el("textarea", { id: "say", rows: "2", maxlength: "4000", placeholder: "Write a message", "aria-label": "Write a message" });
  if (editing) box.value = editing.text;
  const chip = replyTo || editing
    ? el("div", { class: "chip" },
        el("span", {}, editing ? "Changing your message" : "Answering " + (replyTo.author === me.profile ? "yourself" : replyTo.author_name) + ": " + (replyTo.text || "").slice(0, 80)),
        el("button", { type: "button", class: "lnk", onclick: () => { replyTo = null; editing = null; renderThread(); } }, "Cancel"))
    : null;
  const send = async () => {
    const text = box.value;
    if (!text.trim()) return;
    box.disabled = true;
    try {
      if (editing) await api("PATCH", `api/messages/${editing.id}`, { text });
      else await api("POST", `api/conversations/${c.id}/messages`, { text, reply_to: replyTo ? replyTo.id : undefined });
      replyTo = null; editing = null;
      await refresh(true);
      $("say")?.focus();
    } catch (e) { failed(e); box.disabled = false; }
  };
  box.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); } });
  return el("form", { class: "compose", onsubmit: (e) => { e.preventDefault(); send(); } },
    chip, el("div", { class: "row" }, box, el("button", { type: "submit", class: "btn primary" }, editing ? "Save" : "Send")));
}

function convMenu(t) {
  const c = t.conversation, acts = [];
  if (c.kind === "group" && c.maker === me.profile) {
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => renameGroup(c) }, "Rename"));
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => addPeople(c) }, "Add people"));
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => takeOut(t) }, "Take someone out"));
  }
  if (c.kind === "group") acts.push(el("button", { type: "button", class: "btn small danger", onclick: () => leave(c) }, "Leave"));
  if (c.kind === "class" && me.moderate) {
    acts.push(el("button", { type: "button", class: "btn small", onclick: () => setTeachersOnly(c, !c.teachers_only) }, c.teachers_only ? "Let everyone write" : "Teachers only"));
  }
  if (c.kind === "direct" && !c.read_only) {
    const other = t.members.find((m) => m.profile !== me.profile);
    if (other) acts.push(el("button", { type: "button", class: "btn small danger", onclick: () => block(other) }, "Block"));
  }
  return acts;
}

function renderThread() {
  if (!open || !open.thread) return;
  const t = open.thread, c = t.conversation;
  const msgs = t.messages;
  const last = msgs[msgs.length - 1];
  const seen = c.kind === "direct" && last && last.author === me.profile && t.seen_up_to >= last.id;
  const head = el("div", { class: "head" },
    el("a", { class: "back", href: "#/", "aria-label": "All conversations" }, "‹"),
    el("div", { class: "who-head" },
      el("h2", {}, title(c)),
      el("small", { class: "muted" },
        c.kind === "direct" ? (c.read_only ? "No longer on the hub" : "Just the two of you")
          : (t.members.length + " people" + (c.kind === "class" && c.teachers_only ? " · teachers only" : "") + " · " + memberNames(t)))),
    el("div", { class: "acts" }, convMenu(t)));
  const older = msgs.length >= 50 ? el("li", { class: "older" }, el("button", { type: "button", class: "btn small", onclick: loadOlder }, "Show earlier messages")) : null;
  const ul = el("ul", { class: "msgs", id: "msgs", "aria-live": "polite" }, older, msgs.map((m) => messageRow(m, t)),
    seen ? el("li", { class: "seen muted" }, "Seen") : null,
    msgs.length ? null : el("li", { class: "empty" }, "No messages yet. Say hello."));
  const keepAt = $("msgs") ? $("msgs").scrollHeight - $("msgs").scrollTop - $("msgs").clientHeight : 0;
  main.replaceChildren(el("section", { class: "thread" }, head, ul, composer(t)));
  // stay at the bottom unless the person had scrolled up to read
  ul.scrollTop = keepAt < 80 ? ul.scrollHeight : ul.scrollHeight - ul.clientHeight - keepAt;
}

async function loadThread(id) {
  const t = await api("GET", `api/conversations/${id}`);
  open = { id, thread: t };
  renderThread();
  renderSide();
  const last = t.messages[t.messages.length - 1];
  if (last && last.id > t.my_read_up_to && !document.hidden) {
    await api("POST", `api/conversations/${id}/read`, { up_to: last.id }).catch(() => {});
    const c = list.find((x) => x.id === id);
    if (c) { c.unread = 0; renderSide(); }
  }
}

async function loadOlder() {
  const t = open.thread;
  const first = t.messages[0];
  if (!first) return;
  const more = await api("GET", `api/conversations/${open.id}?before=${first.id}&limit=50`);
  t.messages = more.messages.concat(t.messages);
  const ul = $("msgs"), from = ul.scrollHeight;
  renderThread();
  $("msgs").scrollTop = $("msgs").scrollHeight - from;
}

function startReply(m) { replyTo = m; editing = null; renderThread(); $("say")?.focus(); }
function startEdit(m) { editing = m; replyTo = null; renderThread(); $("say")?.focus(); }

async function removeMine(m) {
  if (!(await confirmIt("Remove this message?", "Its words go from the hub for everyone. This cannot be undone.", "Remove"))) return;
  try { await api("DELETE", `api/messages/${m.id}`); await refresh(true); } catch (e) { failed(e); }
}

async function report(m) {
  const reason = el("textarea", { rows: "3", maxlength: "500", placeholder: "What is wrong with it? (optional)" });
  const ok = await ask("Report this message", [
    el("p", { class: "muted" }, "A teacher who moderates Messages will see this message, the five before it in this conversation, and what you write here. Nothing else of your conversations."),
    el("blockquote", {}, (m.text || "").slice(0, 300)),
    el("label", {}, "Your words", reason)], "Report", async () => {
      await api("POST", `api/messages/${m.id}/report`, { reason: reason.value });
      return true;
    });
  if (ok) say("Reported. A teacher will look at it.");
}

async function renameGroup(c) {
  const name = el("input", { value: c.name, maxlength: "80", required: true });
  const ok = await ask("Rename the group", el("label", {}, "Name", name), "Rename", () => api("PATCH", `api/conversations/${c.id}`, { name: name.value }));
  if (ok) refresh(true);
}

/** Pick people this person may write to; resolves with their ids. */
async function pickPeople(titleText, okText, exclude, withName) {
  const chosen = new Map();
  const q = el("input", { type: "search", placeholder: "Find by name", "aria-label": "Find by name", autocomplete: "off" });
  const found = el("ul", { class: "pick" });
  const picked = el("p", { class: "muted picked" }, "Nobody chosen yet");
  const name = withName ? el("input", { maxlength: "80", placeholder: "Needed for three or more people" }) : null;
  const show = async () => {
    let people = [];
    try { people = (await api("GET", "api/people?q=" + encodeURIComponent(q.value))).people; } catch (e) { found.replaceChildren(el("li", { class: "muted" }, e.message)); return; }
    people = people.filter((p) => !exclude.includes(p.profile));
    found.replaceChildren(...(people.length ? people.map((p) => el("li", {},
      el("label", {},
        el("input", { type: "checkbox", checked: chosen.has(p.profile), onchange: (e) => { e.target.checked ? chosen.set(p.profile, p.name) : chosen.delete(p.profile); picked.textContent = chosen.size ? [...chosen.values()].join(", ") : "Nobody chosen yet"; } }),
        avatar(p.name, p.profile),
        el("span", {}, p.name, el("small", { class: "muted" }, [p.class ? " · " + p.class : "", p.anyone ? " · teacher" : ""].join(""))))))
      : [el("li", { class: "muted" }, q.value ? "Nobody by that name you can write to." : "Nobody you can write to yet.")]));
  };
  let t = null;
  q.addEventListener("input", () => { clearTimeout(t); t = setTimeout(show, 200); });
  show();
  const body = [q, found, picked];
  if (name) body.push(el("label", {}, "Group name", name));
  return ask(titleText, body, okText, async () => {
    if (!chosen.size) throw new Error("Choose at least one person.");
    if (name && chosen.size > 1 && !name.value.trim()) throw new Error("A group needs a name.");
    return { ids: [...chosen.keys()], name: name ? name.value.trim() : "" };
  });
}

async function addPeople(c) {
  const have = open.thread.members.map((m) => m.profile);
  const got = await pickPeople("Add people to " + c.name, "Add", have, false);
  if (!got) return;
  try { await api("PATCH", `api/conversations/${c.id}`, { add: got.ids }); refresh(true); } catch (e) { failed(e); }
}

async function takeOut(t) {
  const others = t.members.filter((m) => m.profile !== me.profile);
  const sel = el("select", {}, others.map((m) => el("option", { value: m.profile }, m.name)));
  const ok = await ask("Take someone out of the group", el("label", {}, "Who", sel), "Take out",
    () => api("PATCH", `api/conversations/${t.conversation.id}`, { remove: [sel.value] }));
  if (ok) refresh(true);
}

async function leave(c) {
  if (!(await confirmIt("Leave " + c.name + "?", "You stop getting its messages. Someone who runs the group can add you again.", "Leave"))) return;
  try { await api("POST", `api/conversations/${c.id}/leave`, {}); open = null; location.hash = "#/"; await loadList(); } catch (e) { failed(e); }
}

async function setTeachersOnly(c, on) {
  try { await api("PATCH", `api/conversations/${c.id}`, { teachers_only: on }); refresh(true); say(on ? "Only teachers write in " + title(c) + " now." : "Everyone in the class can write again."); } catch (e) { failed(e); }
}

async function block(p) {
  if (!(await confirmIt("Block " + p.name + "?", "Neither of you can start a conversation with the other, and you no longer see what they write in groups you share. You can unblock them in Blocked.", "Block"))) return;
  try { await api("PUT", `api/blocks/${encodeURIComponent(p.profile)}`, {}); say(p.name + " is blocked."); location.hash = "#/"; } catch (e) { failed(e); }
}

// --- starting a conversation -------------------------------------------------

async function startNew() {
  main.replaceChildren(el("section", { class: "pane" }, el("h2", {}, "New conversation"), el("p", { class: "muted" }, "Choose one person, or several and a name for a group.")));
  const got = await pickPeople("New conversation", "Start", [me.profile], true);
  if (!got) { location.hash = open ? `#/c/${open.id}` : "#/"; return; }
  try {
    const r = await api("POST", "api/conversations", { with: got.ids, name: got.ids.length > 1 ? got.name : (got.name || undefined) });
    await loadList();
    location.hash = `#/c/${r.id}`;
  } catch (e) { failed(e); location.hash = "#/"; }
}

// --- blocked people ----------------------------------------------------------

async function showBlocks() {
  const b = (await api("GET", "api/blocks")).blocks;
  main.replaceChildren(el("section", { class: "pane" },
    el("h2", {}, "Blocked"),
    el("p", { class: "muted" }, "People you blocked cannot start a conversation with you, and you do not see what they write in groups you share."),
    b.length ? el("ul", { class: "rows" }, b.map((p) => el("li", {}, avatar(p.name, p.profile), el("span", { class: "grow" }, p.name),
      el("button", { type: "button", class: "btn small", onclick: async () => { await api("DELETE", `api/blocks/${encodeURIComponent(p.profile)}`).catch(failed); showBlocks(); } }, "Unblock"))))
      : el("p", { class: "empty" }, "You have not blocked anyone.")));
}

// --- reports, for moderators -------------------------------------------------

async function showReports() {
  if (!me.moderate) {
    main.replaceChildren(el("section", { class: "pane" }, el("h2", {}, "Reports"), el("p", { class: "note" }, "Only a teacher who moderates Messages, over a secure connection (https), sees reports.")));
    return;
  }
  const r = await api("GET", "api/reports");
  const act = async (rep, action, hours) => {
    try { await api("POST", `api/reports/${rep.id}`, { action, hours }); say(action === "dismiss" ? "Report dismissed." : action === "mute" ? rep.author_name + " is paused there for " + hours + " hours." : "Message removed."); showReports(); } catch (e) { failed(e); }
  };
  const card = (rep) => el("li", { class: "report" },
    el("div", { class: "top" }, el("b", {}, rep.author_name + " was reported by " + rep.reporter_name), el("small", { class: "muted" }, when(rep.at) + " · in a " + (rep.conversation_kind === "direct" ? "conversation between two people" : rep.conversation_kind + " conversation"))),
    rep.reason ? el("p", {}, "“" + rep.reason + "”") : null,
    el("ol", { class: "context" }, rep.context.map((m) => el("li", { class: m.id === rep.message ? "hit" : "" },
      el("b", {}, m.author_name + ": "), m.text === null ? el("i", {}, "removed") : m.text))),
    el("div", { class: "acts" },
      el("button", { type: "button", class: "btn small danger", onclick: () => act(rep, "remove") }, "Remove the message"),
      rep.conversation_kind === "direct" ? null : [1, 24, 168].map((h) => el("button", { type: "button", class: "btn small", onclick: () => act(rep, "mute", h) }, "Pause " + (h === 1 ? "1 hour" : h === 24 ? "1 day" : "7 days"))),
      el("button", { type: "button", class: "btn small", onclick: () => act(rep, "dismiss") }, "Nothing wrong")));
  const what = { remove: "removed a message by", mute: "paused", dismiss: "dismissed a report about", teachers_only: "made a class conversation teachers only", everyone_writes: "let everyone write in a class conversation" };
  main.replaceChildren(el("section", { class: "pane" },
    el("h2", {}, "Reports"),
    el("p", { class: "muted" }, "Each report shows the reported message and the five before it, as the person who reported it saw them. You cannot open anyone's conversations."),
    r.reports.length ? el("ul", { class: "reports" }, r.reports.map(card)) : el("p", { class: "empty" }, "No reports waiting."),
    r.actions.length ? [el("h3", {}, "What moderators did"), el("ul", { class: "rows log" }, r.actions.map((a) => el("li", {},
      el("span", { class: "grow" }, a.by + " " + (what[a.what] || a.what) + (a.whom ? " " + a.whom : "") + (a.hours ? " for " + a.hours + " h" : "")),
      el("small", { class: "muted" }, when(a.at)))))] : null));
}

// --- live: what is new, by long poll -----------------------------------------

async function refresh(thread) {
  await loadList().catch(() => {});
  if (thread && open) await loadThread(open.id).catch(() => {});
}

async function listen() {
  for (;;) {
    try {
      const r = await api("GET", "api/events?after=" + seq);
      const was = seq;
      seq = r.seq;
      $("live").textContent = "";
      if (was && (r.conversations.length || seq < was)) {
        await loadList();
        if (open && (r.conversations.includes(open.id) || seq < was)) await loadThread(open.id).catch(() => { open = null; location.hash = "#/"; });
      }
    } catch (e) {
      $("live").textContent = "Reconnecting…";
      await new Promise((ok) => setTimeout(ok, 5000));
    }
  }
}

document.addEventListener("visibilitychange", () => { if (!document.hidden && open) loadThread(open.id).catch(() => {}); });

// --- where we are ------------------------------------------------------------

async function route() {
  const h = location.hash || "#/";
  for (const a of document.querySelectorAll(".links a")) a.setAttribute("aria-current", (a.getAttribute("href") === h || (h.startsWith("#/c/") && a.getAttribute("href") === "#/")) ? "page" : "false");
  document.body.classList.toggle("in-thread", h.startsWith("#/c/"));
  document.body.classList.toggle("in-pane", ["#/new", "#/blocks", "#/reports"].includes(h));
  replyTo = null; editing = null;
  try {
    const m = h.match(/^#\/c\/(\d+)$/);
    if (m) { await loadThread(Number(m[1])); return; }
    open = null;
    renderSide();
    if (h === "#/new") return startNew();
    if (h === "#/blocks") return showBlocks();
    if (h === "#/reports") return showReports();
    main.replaceChildren(el("section", { class: "pane welcome" },
      el("h2", {}, "Hello, " + me.name),
      el("p", { class: "muted" }, me.anyone
        ? "You can write to anyone on the hub who uses Messages."
        : "You can write to people in your class and to your teachers."),
      el("a", { class: "btn primary", href: "#/new" }, "New conversation")));
  } catch (e) {
    if (e.status === 404) { open = null; say("That conversation is not yours, or it is gone.", true); location.hash = "#/"; }
    else failed(e);
  }
}

(async () => {
  try {
    me = await api("GET", "api/me");
  } catch (e) {
    main.replaceChildren(el("p", { class: "note warn" }, e.status === 403 ? "You may not use Messages. Ask your teacher or the hub's admin." : "Messages could not be reached. Open it again from DeltOS."));
    return;
  }
  $("reports-link").hidden = !me.moderate;
  seq = (await api("GET", "api/events?after=0").catch(() => ({ seq: 0 }))).seq;
  await loadList().catch(failed);
  window.addEventListener("hashchange", route);
  await route();
  listen();
})();
