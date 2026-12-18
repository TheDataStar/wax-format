// The desktop around the windows: the top bar ("DeltOS" top left), the
// shelf, the phone's tab bar, the launcher, search everything, quick
// settings, menus, toasts, the overview and the window switcher, and the
// home screen's widgets. Laws of UX as reviewed for the mock: one search for
// everything (Ctrl K), at most six things per group, 44 px targets on touch,
// work longer than 0.4 s shows progress, and nothing is shown that the box
// cannot do.
import { h, $, $$, fill, hueOf, initials } from "./dom.js";
import { icon } from "./icons.js";
import { t, timeText, dateText, agoText, addStrings } from "./i18n.js";
import { get, all, q, post } from "./api.js";
import * as prefs from "./prefs.js";
import { APPS, GROUPS, byId, appName, appDesc, launchable, available, DEFAULT_PINS } from "./apps.js";
import * as wm from "./wm.js";
import { needsOf } from "./needs.js";

export const ctx = { session: null, packs: [], packsById: {}, signOut: async () => {} };
const isGuest = () => !!ctx.session?.guest;

export function openApp(id, arg = null, fromEl = null, forceNew = false) {
  closePanels();
  closeMenu();
  const a = byId[id];
  if (!a) return null;
  recent(id);
  if (a.addon) { openAddon(a); return null; }
  return wm.openWindow(a, arg, fromEl, forceNew);
}

/**
 * An add-on opens at its own address, in a new tab, through a one-time code
 * the box gives for this person (docs/addon-platform.md §9). The tab is
 * opened at once, while the tap still counts, and sent on when the code comes.
 */
async function openAddon(a, at = "") {
  const tab = window.open("", "_blank");
  try {
    const r = await post(`/apps/${encodeURIComponent(a.addon.id)}/open`);
    // a place inside the add-on rides along as the fragment, which the
    // browser keeps across the box's redirect to the add-on's start page
    const url = r.url + (at.startsWith("#") ? at : "");
    if (tab) { tab.opener = null; tab.location.href = url; return; }
    toast(t("addon.blocked", { name: a.addon.name }), { action: { label: t("addon.open", { name: a.addon.name }), run: () => window.open(url, "_blank", "noopener") } });
  } catch (e) {
    tab?.close();
    toast(t("addon.failed", { name: a.addon.name }), { more: e.detail || e.title || "", error: true });
  }
}

/** Open a page of a pack in a reader window ("read": in reader view). */
export function openPage(pack, path = null, fromEl = null, view = null) {
  return openApp("reader", { pack, path, view }, fromEl);
}

let recents = [];
function recent(id) { if (byId[id]?.group) recents = [id, ...recents.filter((x) => x !== id)].slice(0, 6); }

export async function loadPacks() {
  try {
    ctx.packs = await all("/packs?limit=100");
  } catch { ctx.packs = []; }
  ctx.packsById = Object.fromEntries(ctx.packs.map((p) => [p.archive_uuid, p]));
  return ctx.packs;
}

export const packName = (id) => ctx.packsById[id]?.name || t("pack.unnamed");
export const packColour = (id) => hueOf(id);

// ---------- start ----------

export function start(root, session) {
  ctx.session = session;
  fill(root,
    h("div.desk#desk",
      h("section.home#home", { "aria-label": t("home") }, h("div.homein#homein")),
      h("div#wins")),
    topBar(),
    shelf(),
    tabs(),
    h("div.panel.glass.launcher#launcher", { hidden: true, role: "dialog", "aria-label": t("launcher") }),
    h("div.panel.glass.spot#spot", { hidden: true, role: "dialog", "aria-label": t("search.everything") }),
    h("div.panel.glass.qs#qs", { hidden: true, role: "dialog", "aria-label": t("me.panel") }),
    h("div.panel.glass.notes#notes", { hidden: true, role: "dialog", "aria-label": t("notes") }),
    h("div.panel.glass.menu-panel#brandmenu", { hidden: true, role: "menu", "aria-label": t("brand.menu") }),
    h("div.toasts#toasts", { "aria-live": "polite" }),
    h("div.ov#ov", { hidden: true, role: "dialog", "aria-label": t("ov") }),
    h("div.switcher.glass#sw", { hidden: true, role: "listbox", "aria-label": t("sw") }),
  );
  wm.init($("#wins"));
  wm.onChange(() => { renderShelf(); renderTop(); syncTabs(); });
  wm.setWindowMenu(winMenu);
  prefs.onChange(() => renderShelf());
  bindGlobal();
  tick();
  setInterval(tick, 15000);
  renderShelf();
  renderTop();
  renderHome();
  loadPacks().then(renderHome);
  if (session.kiosk) boxScreen();
  watchNeeds();
  watchNotice();
  watchApps();
}

// ---------- what needs the admin, wherever they are (webos.md stage 31) ----------

// Asked every two minutes while the page is in front, and as it comes back
// to the front: three reads the Overview makes anyway, one of them through
// shelld. Only for someone who may run the box, over HTTPS.
const NEEDS_EVERY_MS = 120000;
let needsTimer = null;
let needList = [], adminWords = false;

export async function shownNeeds(list) {
  needList = Array.isArray(list) ? list : [];
  // what needs the admin is written in Box settings' own words
  if (needList.length && !adminWords) {
    try { addStrings("en", (await import("./strings-en-admin.js")).default); adminWords = true; } catch { /* shown by key */ }
  }
  updateBell();
  if (!$("#notes")?.hidden) renderNotes();
}

async function checkNeeds() {
  const s = ctx.session;
  if (document.hidden || !s?.secure || !available(byId.admin)) return;
  try {
    const [status, services, clock] = await Promise.all([
      get("/status", { quiet401: true }),
      get("/services", { quiet401: true }).catch(() => ({})),
      get("/clock", { quiet401: true }).catch(() => null),
    ]);
    const mayBackUp = s.all_permissions || (s.permissions || []).some((x) => x.permission === "backup.manage" && !x.scope);
    // no stamp: a box backed up before it existed still has that backup in
    // the action log, as the Overview reads it (box-backup §7a)
    let lastBackup = status.last_backup || null;
    if (!lastBackup && mayBackUp) {
      const log = (await get("/audit", { quiet401: true }).catch(() => ({}))).entries || [];
      lastBackup = log.find((e) => e.action === "start_backup" && e.result === "ok") || null;
    }
    shownNeeds(needsOf({ status, services, clock, lastBackup, mayBackUp }));
  } catch {
    // signed out or the box is restarting: ask again next time
  }
}

function watchNeeds() {
  clearInterval(needsTimer);
  if (!ctx.session?.secure || !available(byId.admin)) return;
  checkNeeds();
  needsTimer = setInterval(checkNeeds, NEEDS_EVERY_MS);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) checkNeeds(); });
}

// the box's own screen starts as the admin set it (docs/webos.md stage 22):
// Simple mode keeps every app full screen; one app may open after sign-in
async function boxScreen() {
  let s;
  try { s = await get("/box-screen"); } catch { return; }
  if (s.simple) { wm.S.forceTablet = true; wm.computeMode(); }
  if (s.opens && s.opens !== "home" && available(byId[s.opens])) openApp(s.opens);
}

// ---------- top bar ----------

function topBar() {
  return h("header.top.glass#top",
    h("button.brand#brandBtn", { type: "button", "aria-haspopup": "menu", "aria-expanded": "false", onclick: () => toggle("brandmenu") },
      icon("logo", 2), h("span", "DeltOS")),
    h("span.front#frontName"),
    h("span.sp"),
    h("button.bell#noteBtn", { type: "button", "aria-label": t("notes"), "aria-expanded": "false", "data-tip": t("notes"), onclick: () => toggle("notes") },
      icon("bell"), h("span.badge#noteCount", { hidden: true })),
    h("span.chip#connChip"),
    h("span.clock#clock"),
    h("button.me#meBtn", { type: "button", "aria-label": t("me.panel"), "aria-haspopup": "dialog", "aria-expanded": "false", onclick: () => toggle("qs") }));
}

function renderTop() {
  const f = wm.frontWin();
  $("#frontName").textContent = f ? appName(f.app) : "";
  const chip = $("#connChip");
  if (location.protocol === "https:") {
    chip.className = "chip secure";
    fill(chip, icon("lock"), h("span.lbl", t("conn.secure")));
    chip.title = t("conn.secure.more");
  } else {
    chip.className = "chip";
    chip.replaceChildren();
    chip.removeAttribute("title");
  }
  const s = ctx.session;
  fill($("#meBtn"), h("span.avatar", { style: { "--c": s.guest ? "#666" : hueOf(s.profile_id) } }, initials(s.display_name)),
    h("span.lbl", s.display_name));
}

function tick() {
  const d = new Date();
  for (const id of ["clock", "bigclock"]) { const e = document.getElementById(id); if (e) e.textContent = timeText(d); }
  const bd = $("#bigdate");
  if (bd) bd.textContent = dateText(d);
}

// ---------- shelf ----------

function shelf() {
  return h("nav.shelf.glass#shelf", { "aria-label": t("shelf") },
    h("button.sbtn#launchBtn", { type: "button", "data-tip": t("launcher"), "aria-label": t("launcher"), "aria-expanded": "false", onclick: () => toggle("launcher") },
      h("span.ico", { style: { "--c": "var(--accent)", width: "34px", height: "34px", color: "var(--on-accent)" } }, icon("logo", 2))),
    h("button.searchpill#searchBtn", { type: "button", "data-tip": t("search.everything"), "aria-label": t("search.everything"), onclick: () => toggle("spot") },
      icon("search"), h("span.lbl", t("search.everything")), h("kbd", navigator.platform?.startsWith("Mac") ? "⌘ K" : "Ctrl K")),
    h("button.sbtn#ovBtn", { type: "button", "data-tip": t("ov"), "aria-label": t("ov"), onclick: overview }, icon("wins")),
    h("span.sep"),
    h("div.shelfapps#shelfApps"));
}

const pinned = () => (prefs.prefs().pinned || DEFAULT_PINS).filter((id) => available(byId[id]));

function renderShelf() {
  const ids = [...new Set([...pinned(), ...wm.S.wins.map((w) => w.app.id)])];
  const f = wm.frontWin();
  fill($("#shelfApps"), ids.map((id) => {
    const a = byId[id], n = wm.winsOf(id).length, front = f && f.app.id === id;
    const tip = appName(a) + (n > 1 ? " · " + t("shelf.windows", { n }) : "");
    return h("button.sbtn" + (front ? ".front" : ""), {
      type: "button", "data-shelf": id, "data-tip": tip, "aria-label": tip,
      onclick: (e) => shelfClick(id, e.currentTarget),
      oncontextmenu: (e) => { e.preventDefault(); shelfMenu(id, e.currentTarget); },
    }, wm.appIcon(a), n ? h("span.run", Array.from({ length: Math.min(n, 3) }, () => h("i"))) : null);
  }));
}

function shelfClick(id, btn) {
  closeMenu();
  const ws = wm.winsOf(id);
  if (!ws.length) return openApp(id, null, btn);
  if (ws.length > 1) return shelfMenu(id, btn, true);
  const w = ws[0];
  if (w.min) wm.restore(w); else if (w === wm.frontWin()) wm.minimise(w); else wm.focus(w);
}

function shelfMenu(id, btn, windowsOnly) {
  const ws = wm.winsOf(id), a = byId[id], isPinned = pinned().includes(id);
  const items = [];
  if (ws.length) {
    items.push({ head: appName(a) });
    for (const w of ws) items.push({ label: w.title + (w.min ? " " + t("shelf.minimised") : ""), icon: a.icon, run: () => (w.min ? wm.restore(w) : wm.focus(w)) });
    items.push({ sep: true });
  }
  if (!windowsOnly && a.group) {
    items.push({ label: ws.length ? t("shelf.newWindow") : t("shelf.open"), icon: "plus", run: () => openApp(id, null, btn, true), disabled: ws.length && !a.multi });
    items.push({ label: isPinned ? t("shelf.unpin") : t("shelf.pin"), icon: "pin", run: () => prefs.set("pinned", isPinned ? pinned().filter((x) => x !== id) : [...pinned(), id]) });
  }
  if (ws.length) items.push({ label: ws.length > 1 ? t("shelf.closeAll") : t("win.close"), icon: "x", run: () => ws.forEach((w) => wm.close(w)) });
  const r = btn.getBoundingClientRect();
  openMenu(r.left, r.top - 6, items, "up");
}

// ---------- phone tab bar ----------

function tabs() {
  const b = (k, ic, run) => h("button", { type: "button", "data-tab": k, onclick: run }, icon(ic), t("tab." + k));
  return h("nav.tabs.glass#tabs", { "aria-label": t("tabs") },
    b("home", "home", () => { closePanels(); wm.goHome(); }),
    b("search", "search", () => toggle("spot")),
    b("apps", "grid", () => toggle("launcher")),
    b("windows", "wins", overview),
    b("me", "user", () => toggle("qs")));
}

function syncTabs() {
  const open = Object.keys(panels).find((p) => !$("#" + p).hidden);
  const cur = open === "spot" ? "search" : open === "launcher" ? "apps" : open === "qs" ? "me" : !$("#ov").hidden ? "windows" : wm.frontWin() ? "" : "home";
  for (const b of $$("#tabs [data-tab]")) {
    if (b.dataset.tab === cur) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  }
}

// ---------- panels ----------

const panels = { launcher: "launchBtn", spot: "searchBtn", qs: "meBtn", brandmenu: "brandBtn", notes: "noteBtn" };

export function closePanels(except) {
  for (const [p, b] of Object.entries(panels)) if (p !== except) { $("#" + p).hidden = true; $("#" + b)?.setAttribute("aria-expanded", "false"); }
  syncTabs();
}

function toggle(p) {
  closeMenu();
  const el = $("#" + p), open = el.hidden;
  closePanels(p);
  el.hidden = !open;
  $("#" + panels[p])?.setAttribute("aria-expanded", String(open));
  if (open) ({ launcher: renderLauncher, spot: openSpot, qs: renderQS, brandmenu: renderBrandMenu, notes: renderNotes })[p]();
  syncTabs();
}

function renderBrandMenu() {
  const item = (ic, label, run) => h("button", { type: "button", role: "menuitem", onclick: () => { closePanels(); run(); } }, icon(ic), h("span", label));
  fill($("#brandmenu"), h("div.menu-in",
    item("info", t("brand.about"), () => openApp("about")),
    item("gear", t("brand.settings"), () => openApp("settings")),
    available(byId.admin) ? item("sliders", t("app.admin"), () => openApp("admin")) : null,
    h("hr"),
    item("wins", t("ov"), overview),
    item("home", t("brand.desktop"), () => wm.goHome()),
    h("hr"),
    item("out", t("signout"), () => ctx.signOut())));
  $("#brandmenu").classList.add("menu");
  $("#brandmenu button")?.focus();
}

function appTile(a) {
  return h("button.app", { type: "button", title: appDesc(a), onclick: (e) => openApp(a.id, null, e.currentTarget) }, wm.appIcon(a), h("span", appName(a)));
}

function renderLauncher() {
  const el = $("#launcher");
  const input = h("input.field", { type: "search", placeholder: t("launcher.find"), "aria-label": t("launcher.find"), autocomplete: "off" });
  const box = h("div");
  const draw = () => {
    const s = input.value.trim().toLowerCase();
    const list = launchable().filter((a) => !s || appName(a).toLowerCase().includes(s) || appDesc(a).toLowerCase().includes(s));
    const kids = [];
    const rec = recents.filter((id) => byId[id]);
    if (!s && rec.length) kids.push(h("div.grp", h("h3", t("launcher.recent")), h("div.grid", rec.map((id) => appTile(byId[id])))));
    for (const g of GROUPS) {
      const items = list.filter((a) => a.group === g);
      if (items.length) kids.push(h("div.grp", h("h3", t("group." + g)), h("div.grid", items.map(appTile))));
    }
    if (!list.length) kids.push(h("p.muted", t("launcher.none", { q: input.value.trim() })));
    fill(box, kids);
  };
  input.addEventListener("input", draw);
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") { const v = input.value; toggle("spot"); spotInput.value = v; spotDraw(); } });
  fill(el, input, box);
  draw();
  if (wm.S.mode !== "phone") input.focus();
}

// ---------- search everything ----------

let spotInput = null, spotSel = 0, spotShown = [], spotTimer = 0, spotSeq = 0, spotPages = [];

function openSpot() {
  const el = $("#spot");
  spotInput = h("input.field", { type: "search", placeholder: t("search.placeholder"), "aria-label": t("search.everything"), autocomplete: "off", enterkeyhint: "search" });
  const res = h("div.res#sres", { role: "listbox" });
  spotInput.addEventListener("input", () => { spotPages = []; spotDraw(); suggestSoon(); });
  spotInput.addEventListener("keydown", (e) => {
    const bs = $$("#sres [data-r]");
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (!bs.length) return;
      spotSel = (spotSel + (e.key === "ArrowDown" ? 1 : bs.length - 1)) % bs.length;
      bs.forEach((b, i) => b.classList.toggle("sel", i === spotSel));
      bs[spotSel].scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter" && spotShown[spotSel]) runResult(spotShown[spotSel]);
  });
  fill(el, spotInput, res);
  spotPages = [];
  spotDraw();
  spotInput.focus();
}

function actions() {
  const p = prefs.prefs();
  return [
    { k: "actions", t: t(p.theme === "light" ? "act.dark" : "act.light"), s: t("app.settings"), ic: p.theme === "light" ? "moon" : "sun", run: () => prefs.set("theme", p.theme === "light" ? "dark" : "light") },
    { k: "actions", t: t(p.text === "large" ? "act.textNormal" : "act.textLarge"), s: t("app.settings"), ic: "text", run: () => prefs.set("text", p.text === "large" ? "normal" : "large") },
    { k: "actions", t: t("ov"), s: t("shelf"), ic: "wins", run: overview },
    { k: "actions", t: t("brand.about"), s: t("app.about"), ic: "info", run: () => openApp("about") },
    { k: "actions", t: t("signout"), s: ctx.session.display_name, ic: "out", run: () => ctx.signOut() },
  ];
}

function spotDraw() {
  const s = spotInput.value.trim().toLowerCase();
  const apps = launchable().filter((a) => s && (appName(a).toLowerCase().includes(s) || appDesc(a).toLowerCase().includes(s)))
    .map((a) => ({ k: "apps", t: appName(a), s: appDesc(a), app: a }));
  const acts = actions().filter((r) => s && (r.t + " " + r.s).toLowerCase().includes(s));
  const packs = ctx.packs.filter((p) => s && (p.name || "").toLowerCase().includes(s)).slice(0, 4)
    .map((p) => ({ k: "packs", t: p.name, s: t("pack.pages", { n: p.live_entry_count || 0 }), pack: p.archive_uuid }));
  if (!s) {
    spotShown = [
      ...recents.slice(0, 3).map((id) => ({ k: "recentApps", t: appName(byId[id]), s: appDesc(byId[id]), app: byId[id] })),
      ...ctx.packs.slice(0, 4).map((p) => ({ k: "packs", t: p.name, s: t("pack.pages", { n: p.live_entry_count || 0 }), pack: p.archive_uuid })),
    ];
  } else {
    spotShown = [...apps, ...packs, ...spotPages, ...acts, { k: "more", t: t("search.all", { q: spotInput.value.trim() }), s: t("app.search"), more: true }];
  }
  spotSel = 0;
  const res = $("#sres");
  const kids = [];
  let last = "";
  spotShown.forEach((r, i) => {
    if (r.k !== last && r.k !== "more") { kids.push(h("h3", t("spot." + r.k))); last = r.k; }
    const lead = r.app ? wm.appIcon(r.app) : r.pack ? wm.appIcon(byId.reader, { label: initials(packName(r.pack)), colour: packColour(r.pack) })
      : h("span.ico", { style: { "--c": "var(--raised)", color: "var(--ink)" } }, icon(r.ic || "search"));
    kids.push(h("button" + (i === 0 ? ".sel" : ""), { type: "button", role: "option", "data-r": i, onclick: () => runResult(r) }, lead, h("span.tl", r.t), h("small", r.s)));
  });
  if (s && spotShown.length === 1) kids.unshift(h("p.muted", t("search.nothingYet")));
  fill(res, kids);
}

function suggestSoon() {
  clearTimeout(spotTimer);
  const text = spotInput.value.trim();
  if (!text) return;
  const seq = ++spotSeq;
  spotTimer = setTimeout(async () => {
    try {
      const r = await get("/suggest?" + q({ q: text, limit: 6 }));
      if (seq !== spotSeq) return;
      spotPages = (r.items || []).map((x) => ({ k: "pages", t: x.title || x.path, s: packName(x.pack), pack: x.pack, path: x.path }));
      spotDraw();
    } catch { /* suggestions are a help, not a need */ }
  }, 150);
}

function runResult(r) {
  closePanels();
  if (r.run) r.run();
  else if (r.more) openApp("search", { q: spotInput.value.trim() });
  else if (r.app) openApp(r.app.id);
  else if (r.pack) openPage(r.pack, r.path || null);
}

// ---------- your account (the name at the top right) ----------

// Only the person and their account: how this device looks is in Settings.
function renderQS() {
  const s = ctx.session;
  const cls = s.class_or_group ? t("me.class", { c: s.class_or_group }) : null;
  fill($("#qs"),
    h("div.who.big", h("span.avatar", { style: { "--c": s.guest ? "#666" : hueOf(s.profile_id) } }, initials(s.display_name)),
      h("div", { style: { "min-width": "0" } }, h("b", s.display_name),
        h("div.muted", t(s.guest ? "who.guest" : s.secure ? "who.secure" : "who.plain")), cls ? h("div.muted", cls) : null)),
    h("div.menu-in",
      s.guest ? null : h("button", { type: "button", onclick: () => { closePanels(); openApp("settings", "account"); } }, icon("user"), h("span", t("me.account"))),
      s.guest ? null : h("button", { type: "button", onclick: () => { closePanels(); openApp("saved"); } }, icon("bookmarks"), h("span", t("me.saved"))),
      h("button", { type: "button", onclick: () => { closePanels(); ctx.signOut(); } }, icon("out"), h("span", t("signout")))));
}

// ---------- notifications ----------

// One place for what the box tells this person: what needs the admin (Box
// settings' "Needs you"), the admin's notice to everyone, and what this
// screen said a moment ago. Box settings is where the admin acts on them.
let notice = null;
const said = [];
const SEEN_KEY = "deltos.notice.seen";
const seenNotice = () => { try { return localStorage.getItem(SEEN_KEY) || ""; } catch { return ""; } };

async function watchNotice() {
  try { notice = (await get("/home")).notice?.text || null; } catch { notice = null; }
  updateBell();
}

// What is new in the add-ons this person uses (docs/messages.md §2.3): the
// box asks each one that takes part, as this person, every minute while the
// page is in front and whenever the bell is opened.
const APPS_EVERY_MS = 60000;
let appNotes = [];
async function checkApps() {
  if (document.hidden || ctx.session?.guest) return;
  try { appNotes = (await get("/notifications", { quiet401: true }))?.apps || []; } catch { return; }
  updateBell();
  if (!$("#notes")?.hidden) renderNotes(false);
}
function watchApps() {
  if (ctx.session?.guest) return;
  checkApps();
  setInterval(checkApps, APPS_EVERY_MS);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) checkApps(); });
}
const appCount = () => appNotes.reduce((n, a) => n + (a.count || 0), 0);

function unread() { return appCount() + needList.length + (notice && seenNotice() !== notice ? 1 : 0) + (ctx.session.guest && !guestSeen ? 1 : 0); }
let guestSeen = false;

function updateBell() {
  const n = unread(), c = $("#noteCount");
  if (!c) return;
  c.hidden = !n;
  c.textContent = n > 9 ? "9+" : String(n);
  const label = n ? t("notes.new", { n }) : t("notes");
  $("#noteBtn").setAttribute("aria-label", label);
  $("#noteBtn").dataset.tip = label;
  $("#noteBtn").classList.toggle("warn", needList.length > 0);
}

function renderNotes(ask = true) {
  if (ask) checkApps();
  const sec = (title, kids) => kids.length ? h("section", h("h3", title), h("div.rows", kids)) : null;
  const needs = needList.map((n) => h("button.row.need", { type: "button", onclick: () => { closePanels(); openApp("admin", n.section); } },
    h("span.lico.warn", icon("warn")),
    h("div.tx", h("b", t(n.key, n.args.why ? { ...n.args, why: t(n.args.why) } : n.args)), h("small", t("notes.open"))), icon("fwd")));
  const fromApps = appNotes.filter((a) => a.count > 0).map((a) => {
    const app = byId["addon:" + a.id];
    const go = (at) => { closePanels(); if (app) openAddon(app, at); };
    return sec(t("notes.app", { name: a.name, n: a.count }), a.items.map((it) =>
      h("button.row", { type: "button", onclick: () => go(it.open.replace(/^\/(?=#)/, "")) },
        h("span.lico", icon("chat")),
        h("div.tx", h("b", it.title), h("p", it.body), h("small", agoText(it.at))), icon("fwd"))));
  });
  const fromAdmin = notice ? [h("div.row.static", h("span.lico", icon("note")), h("div.tx", h("p", notice)))] : [];
  const guest = ctx.session.guest ? [h("div.row.static", h("span.lico", icon("info")), h("div.tx", h("b", t("home.guest")), h("p", t("home.guest.more"))))] : [];
  const earlier = said.map((x) => h("div.row.static", h("span.lico" + (x.error ? ".warn" : ""), icon(x.error ? "warn" : "info")),
    h("div.tx", h("b", x.text), h("small", [x.more, agoText(x.at)].filter(Boolean).join(" · ")))));
  const parts = [sec(t("notes.box"), needs), ...fromApps, sec(t("notes.fromAdmin"), fromAdmin), sec(t("notes.guest"), guest), sec(t("notes.earlier"), earlier)].filter(Boolean);
  fill($("#notes"), h("div.notes-in", h("h2", t("notes")), parts.length ? parts : h("p.muted.none", t("notes.none"))));
  // opened: the notice and the guest note are read; what needs the admin stays until it is dealt with
  if (notice) { try { localStorage.setItem(SEEN_KEY, notice); } catch { /* this browser keeps nothing */ } }
  guestSeen = true;
  updateBell();
}

// ---------- menus ----------

let menuEl = null;
export function openMenu(x, y, items, dir) {
  closeMenu();
  menuEl = h("div.menu.glass", { role: "menu" }, items.map((it) => it.sep ? h("hr") : it.head ? h("div.mh", it.head)
    : h("button", { type: "button", role: "menuitem", disabled: !!it.disabled, onclick: () => { closeMenu(); it.run?.(); } },
      icon(it.icon || "more"), h("span", it.label), it.kbd ? h("kbd", it.kbd) : null)));
  document.body.append(menuEl);
  const w = menuEl.offsetWidth, ht = menuEl.offsetHeight;
  let top = dir === "up" ? y - ht : y;
  if (top + ht > innerHeight - 8) top = innerHeight - ht - 8;
  if (top < 8) top = 8;
  menuEl.style.left = Math.min(innerWidth - w - 8, Math.max(8, x)) + "px";
  menuEl.style.top = top + "px";
  menuEl.querySelector("button:not([disabled])")?.focus({ preventScroll: true });
  menuEl.addEventListener("keydown", (e) => {
    const bs = [...menuEl.querySelectorAll("button:not([disabled])")], i = bs.indexOf(document.activeElement);
    if (e.key === "ArrowDown") { e.preventDefault(); bs[(i + 1) % bs.length].focus(); }
    if (e.key === "ArrowUp") { e.preventDefault(); bs[(i - 1 + bs.length) % bs.length].focus(); }
  });
}
export function closeMenu() { if (menuEl) { menuEl.remove(); menuEl = null; } }

function winMenu(w, x, y) {
  const d = wm.S.mode !== "phone";
  openMenu(x, y, [
    { label: t("win.snapLeft"), icon: "snapL", kbd: "Alt [", run: () => wm.snap(w, "l"), disabled: !d },
    { label: t("win.snapRight"), icon: "snapR", kbd: "Alt ]", run: () => wm.snap(w, "r"), disabled: !d },
    { label: t(w.state === "max" ? "win.restore" : "win.maximise"), icon: w.state === "max" ? "restore" : "max", kbd: "Alt =", run: () => wm.toggleMax(w) },
    { label: t("win.minimise"), icon: "min", kbd: "Alt −", run: () => wm.minimise(w) },
    { sep: true },
    { label: t("win.close"), icon: "x", kbd: "Alt W", run: () => wm.close(w) },
  ]);
}

// ---------- toasts ----------

export function toast(text, { more = "", error = false, action = null } = {}) {
  const el = h("div.toast.glass" + (error ? ".err" : ""), { role: error ? "alert" : "status" },
    icon(error ? "warn" : "info"),
    h("div.tx", h("b", text), more ? h("div.muted", more) : null,
      action ? h("div", { style: { "margin-top": "8px" } }, h("button.btn", { type: "button", onclick: () => { el.remove(); action.run(); } }, action.label)) : null),
    h("button.ibtn", { type: "button", "aria-label": t("dismiss"), onclick: () => el.remove() }, icon("x")));
  $("#toasts").append(el);
  said.unshift({ text, more, error, at: Date.now() / 1000 });
  said.length = Math.min(said.length, 20);
  // three at most: older news gives way (Miller's law, and a phone's height)
  while ($("#toasts").children.length > 3) $("#toasts").firstElementChild.remove();
  setTimeout(() => el.remove(), error ? 10000 : 6000);
}

// ---------- overview, switcher ----------

function overview() {
  closePanels(); closeMenu();
  const ov = $("#ov"), list = wm.mruWins();
  const phone = wm.S.mode === "phone";
  fill(ov, h("h2", list.length ? t(phone ? "ov.phone" : "ov.desktop") : t("ov.none")),
    h("div.cards", list.map((w) => h("button.card", { type: "button", onclick: () => { ov.hidden = true; w.min ? wm.restore(w) : wm.focus(w); syncTabs(); } },
      wm.appIcon(w.app, w.iconOpts || {}), h("span.t", w.title), h("span.muted", appName(w.app))))));
  ov.hidden = false;
  ov.onclick = (e) => { if (e.target === ov || e.target.tagName === "H2") { ov.hidden = true; syncTabs(); } };
  ov.querySelector(".card")?.focus({ preventScroll: true });
  syncTabs();
}

let swIdx = 0;
function switcher(step) {
  const list = wm.mruWins();
  if (!list.length) return;
  const sw = $("#sw");
  if (sw.hidden) { swIdx = 0; sw.hidden = false; }
  swIdx = (swIdx + step + list.length) % list.length;
  fill(sw, list.map((w, i) => h("div.it" + (i === swIdx ? ".sel" : ""), { role: "option", "aria-selected": String(i === swIdx) }, wm.appIcon(w.app, w.iconOpts || {}), h("span", w.title))));
  sw._pick = list[swIdx];
}
function endSwitch() {
  const sw = $("#sw");
  if (sw.hidden) return;
  sw.hidden = true;
  const w = sw._pick;
  if (w) w.min ? wm.restore(w) : wm.focus(w);
}

// ---------- keyboard and pointer ----------

let tipEl = null;
function hideTip() { if (tipEl) { tipEl.remove(); tipEl = null; } }

function bindGlobal() {
  document.addEventListener("keydown", (e) => {
    const mod = e.metaKey || e.ctrlKey, f = wm.frontWin();
    if (mod && e.key.toLowerCase() === "k") { e.preventDefault(); toggle("spot"); return; }
    if (e.altKey && e.code === "Backquote") { e.preventDefault(); switcher(e.shiftKey ? -1 : 1); return; }
    if (e.key === "Escape") {
      if (!$("#ov").hidden) $("#ov").hidden = true;
      else if (!$("#sw").hidden) $("#sw").hidden = true;
      else { closePanels(); closeMenu(); }
      syncTabs();
      return;
    }
    if (e.altKey && f) {
      const k = { BracketLeft: () => wm.snap(f, "l"), BracketRight: () => wm.snap(f, "r"), Equal: () => wm.toggleMax(f), Minus: () => wm.minimise(f), KeyW: () => wm.close(f) }[e.code];
      if (k) { e.preventDefault(); k(); }
    }
  });
  document.addEventListener("keyup", (e) => { if (e.key === "Alt") endSwitch(); });
  document.addEventListener("pointerdown", (e) => {
    hideTip();
    if (!e.target.closest(".panel,.shelf,.tabs,.menu,.top")) closePanels();
    if (!e.target.closest(".menu")) closeMenu();
  }, true);
  document.addEventListener("pointerover", (e) => {
    const tg = e.target.closest?.("[data-tip]");
    if (!tg || e.pointerType === "touch") return;
    hideTip();
    tipEl = h("div.tip", tg.dataset.tip);
    document.body.append(tipEl);
    const r = tg.getBoundingClientRect(), w = tipEl.offsetWidth;
    tipEl.style.left = Math.min(innerWidth - w - 8, Math.max(8, r.left + r.width / 2 - w / 2)) + "px";
    const above = r.top - tipEl.offsetHeight - 8;
    tipEl.style.top = (above < 8 ? r.bottom + 8 : above) + "px";
  });
  document.addEventListener("pointerout", (e) => { if (e.target.closest?.("[data-tip]")) hideTip(); });
  $("#desk").addEventListener("contextmenu", (e) => {
    if (e.target.closest(".win") || e.target.closest("input, textarea")) return;
    e.preventDefault();
    openMenu(e.clientX, e.clientY, [
      { label: t("ov"), icon: "wins", run: overview },
      { label: t("brand.desktop"), icon: "home", run: wm.showDesktop },
      { sep: true },
      { label: t(wm.S.mode === "tablet" ? "desk.leaveTablet" : "desk.tryTablet"), icon: "grid", run: () => { wm.S.forceTablet = wm.S.mode !== "tablet"; wm.computeMode(); } },
      { label: t("brand.settings"), icon: "gear", run: () => openApp("settings") },
    ]);
  });
}

// ---------- home screen ----------

// The desktop is the wallpaper: apps open from the shelf, the launcher and
// search, and nothing is fixed to it. A phone shows its apps there, as a
// phone's home screen does (hidden on a desktop and a tablet by the style).
export function renderHome() {
  const homein = $("#homein");
  if (homein) fill(homein, h("div.homeapps", launchable().map(appTile)));
}

export { APPS };
