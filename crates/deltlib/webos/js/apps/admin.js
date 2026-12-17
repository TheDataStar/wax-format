// Box settings, the Admin Dashboard (docs/base-addons-admin.md §8): for
// people holding admin.console, over the secure connection only. Every change
// goes deltd → deltos-shelld (deltd API §6.8), checked twice; long work is a
// job; a change that asks for the password again asks here, once, and the
// password goes to the box only inside that one request.
//
// Only sections the box can carry out today are shown. Home screen, Classes
// and Other boxes are deltd's and identityd's own (docs/webos.md, docs/fleet.md):
// they change nothing about the box's system, so no shelld action.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t, agoText, bytesText, dateText, languageName, addStrings } from "../i18n.js";
import ADMIN_EN from "../strings-en-admin.js";
import { api, get } from "../api.js";
import { ctx, loadPacks, openApp, packColour, toast, shownNeeds } from "../shell.js";
import { needsOf, clockWrong } from "../needs.js";
import { appIcon } from "../wm.js";
import { byId } from "../apps.js";
import { ask, form } from "../ask.js";
import { showCard } from "./classroom.js";

// Box settings' own messages come with it (docs/webos.md §5)
addStrings("en", ADMIN_EN);

const SECTIONS = [
  { id: "overview", icon: "home", needs: "admin.console" },
  { id: "guide", icon: "check", needs: "admin.console" },
  { id: "library", icon: "book", needs: "content.install", group: "content" },
  { id: "addons", icon: "grid", needs: "apps.manage", group: "content" },
  { id: "home", icon: "star", needs: "content.install", group: "content" },
  { id: "people", icon: "people", needs: "admin.console", group: "box" },
  { id: "classes", icon: "list", needs: "admin.console", group: "box" },
  { id: "screen", icon: "wins", needs: "admin.console", group: "box" },
  { id: "roles", icon: "key", needs: "admin.console", group: "box" },
  { id: "security", icon: "lock", needs: "admin.console", group: "box" },
  { id: "network", icon: "wifi", needs: "network.configure", group: "box" },
  { id: "services", icon: "sliders", needs: "admin.console", group: "box" },
  { id: "storage", icon: "box", needs: "admin.console", group: "box" },
  { id: "power", icon: "power", needs: "admin.console", group: "box" },
  { id: "boxes", icon: "boxes", needs: "fleet.manage", group: "box" },
  { id: "backups", icon: "shield", needs: "backup.manage", group: "care" },
  { id: "updates", icon: "download", needs: "system.update", group: "care" },
  { id: "activity", icon: "clock", needs: "admin.console", group: "care" },
  { id: "about", icon: "info", needs: null, group: "end" },
];
const enc = encodeURIComponent;
let lastMade = null;
let wizAt = null; // the set-up guide's step, kept while Box settings is open
// the built-in role bundles (contract §4.2); a composed role shows by its own name
const ROLES = ["admin", "teacher", "student", "guest"];
// base DeltOS's permissions, said in plain words; one an app adds shows by its name
const PERMS = ["admin.console", "apps.manage", "backup.manage", "benchmark.view", "content.install", "fleet.manage", "lists.assign",
  "network.configure", "profile.manage", "progress.view", "progress.view.self", "service.restart", "system.update", "vault.access"];
const permText = (p) => (PERMS.includes(p) ? t("perm." + p) : p);
const roleName = (r) => (ROLES.includes(r) ? t("admin.role." + r) : r);
/** `YYYYMMDDTHHMMSSZ`, from a backup's file name, as a date and time here. */
const madeText = (stamp) => {
  const m = /^(\d{4})(\d\d)(\d\d)T(\d\d)(\d\d)(\d\d)Z$/.exec(stamp || "");
  return m ? new Date(Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6])).toLocaleString() : stamp;
};

/** Whether the signed-in person holds a box-wide permission. */
export const holds = (p, s = ctx.session) => !!s && (s.all_permissions || (s.permissions || []).some((x) => x.permission === p && !x.scope));

// ---------- talking to the box ----------

/** A change: asks for the password again if the box wants it, then follows a job to its end. */
async function change(method, path, body = {}, { working } = {}) {
  let r;
  try {
    r = await api(method, path, body);
  } catch (e) {
    if (e.code !== "confirmation_required") throw e;
    const pw = await ask({ title: t("admin.confirm"), more: t("admin.confirm.more"), type: "password", placeholder: t("admin.password"), ok: t("admin.confirm.ok") });
    if (pw == null) return null;
    r = await api(method, path, { ...body, confirm_password: pw });
  }
  if (!r?.job) return r;
  if (working) toast(working);
  return follow(r.job);
}

/** Whether version a is newer than b: dotted numbers compared in turn. */
export function newerVersion(a, b) {
  const p = (v) => String(v).split(/[.+-]/).map((x) => (/^\d+$/.test(x) ? Number(x) : x));
  const x = p(a), y = p(b);
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    const m = x[i] ?? 0, n = y[i] ?? 0;
    if (m === n) continue;
    if (typeof m === "number" && typeof n === "number") return m > n;
    return String(m) > String(n);
  }
  return false;
}

async function follow(id) {
  // a restart of the box's own server drops the connection for a moment
  const until = Date.now() + 90000;
  for (let wait = 300; ; wait = Math.min(wait * 1.5, 2000)) {
    await new Promise((res) => setTimeout(res, wait));
    let j;
    try { j = await get(`/jobs/${enc(id)}`); } catch (e) {
      if ((e.code === "offline" || e.status >= 502) && Date.now() < until) continue;
      throw e;
    }
    if (j.finished_at || j.state === "done" || String(j.state).startsWith("failed")) {
      if (j.state !== "done") throw Object.assign(new Error(j.error?.detail || j.state), { code: j.error?.code || j.state, title: j.error?.detail || t("admin.jobFailed") });
      return j.result ?? {};
    }
  }
}

/** The hotspot's name, password, country and channel (configure_ap). True once changed. */
async function changeHotspot() {
  const v = await form({ title: t("admin.hotspot.change"), more: t("admin.hotspot.more"), ok: t("save"),
      fields: [
        { key: "ssid", label: t("admin.hotspot.name") },
        { key: "passphrase", type: "password", label: t("admin.hotspot.password"), help: t("admin.hotspot.password.help") },
        { key: "country", label: t("admin.hotspot.country"), help: t("admin.hotspot.country.help") },
        { key: "channel", type: "select", label: t("admin.hotspot.channel"), value: "6", options: [["1", "1"], ["6", "6"], ["11", "11"]], help: t("admin.hotspot.channel.help") },
      ],
      check: (x) => (!x.ssid.trim() ? t("admin.hotspot.name.bad") : x.passphrase.length < 8 || x.passphrase.length > 63 ? t("admin.hotspot.password.bad") : !/^[A-Z]{2}$/.test(x.country.trim().toUpperCase()) ? t("admin.hotspot.country.bad") : "") });
  if (!v) return false;
  try {
    if (await change("PUT", "/network/hotspot", { ssid: v.ssid.trim(), passphrase: v.passphrase, country: v.country.trim().toUpperCase(), channel: Number(v.channel) })) {
      toast(t("admin.hotspot.changed"), { more: t("admin.hotspot.changed.more") });
      return true;
    }
  } catch (e) { failed(e); }
  return false;
}

// ---------- the Wi-Fi network the box joins for its internet (docs/shelld.md §3.7) ----------

/** The last scan, kept while the admin chooses (cleared on join or leave). */
let wifiScan = null;

const signalWords = (dbm) => (dbm == null ? "" : t(dbm >= -55 ? "admin.wifi.strong" : dbm >= -70 ? "admin.wifi.good" : "admin.wifi.weak"));

/** The card on screen now: a later look redraws only while it is shown. */
let liveWifiCard = null;

function wifiCard(w, redraw) {
  const radio = w.joined?.interface || (w.radios || []).find((r) => r.role === "free")?.interface;
  const find = async () => {
    try {
      toast(t("admin.wifi.looking"));
      wifiScan = await get(`/network/wifi/${enc(radio)}/scan`);
      redraw();
    } catch (e) { failed(e); }
  };
  const join = async (n) => {
    let body = { interface: radio, ssid: n.ssid, security: n.security };
    if (n.security === "open") {
      if (!(await ask({ title: t("admin.wifi.openAsk", { name: n.ssid }), more: t("admin.wifi.openMore"), ok: t("admin.wifi.join") }))) return;
    } else {
      const v = await form({ title: t("admin.wifi.joinTitle", { name: n.ssid }), more: t("admin.wifi.joinMore"), ok: t("admin.wifi.join"),
        fields: [{ key: "passphrase", type: "password", label: t("admin.wifi.password"), autocomplete: "off" }],
        check: (x) => (x.passphrase.length < 8 || x.passphrase.length > 63 ? t("admin.hotspot.password.bad") : "") });
      if (!v) return;
      body.passphrase = v.passphrase;
    }
    try {
      if (await change("POST", "/network/join", body)) {
        wifiScan = null;
        toast(t("admin.wifi.joined", { name: n.ssid }), { more: t("admin.wifi.joined.more") });
        redraw();
        // joining and getting an address take a few seconds on a real radio
        for (const ms of [4000, 12000]) setTimeout(() => { if (document.contains(liveWifiCard)) redraw(); }, ms);
      }
    } catch (e) { failed(e); }
  };
  const leave = async () => {
    if (!(await ask({ title: t("admin.wifi.leaveAsk", { name: w.joined.ssid }), more: t("admin.wifi.leaveMore"), ok: t("admin.wifi.leave"), danger: true }))) return;
    try { if (await change("DELETE", "/network/join", {})) { wifiScan = null; toast(t("admin.wifi.left", { name: w.joined.ssid })); redraw(); } } catch (e) { failed(e); }
  };
  const j = w.joined;
  const now = j ? h("div.row.item.wifinow",
    h("div.open", h("span.lico" + (j.connected ? "" : ".warn"), icon("wifi")),
      h("div.tx", h("b", j.ssid),
        h("small", j.connected
          ? [t("admin.wifi.connected"), j.address, signalWords(j.signal_dbm)].filter(Boolean).join(" · ")
          : t("admin.wifi.notYet")))),
    h("div.acts", btn(t("admin.wifi.leave"), "x", leave))) : null;
  const scanned = wifiScan && wifiScan.interface === radio ? (wifiScan.networks || []) : null;
  const list = scanned == null ? null : scanned.length
    ? h("div.rows.wifilist", scanned.map((n) => h("div.row.item",
      h("div.open", h("span.lico", icon(n.security === "open" || n.unsupported ? "unlock" : "lock")),
        h("div.tx", h("b", n.ssid),
          h("small", [signalWords(n.signal_dbm), n.freq_mhz >= 4900 ? "5 GHz" : "2.4 GHz",
            n.unsupported ? t("admin.wifi.no." + n.unsupported) : t("admin.wifi.sec." + n.security)].filter(Boolean).join(" · ")))),
      h("div.acts", !n.unsupported && n.ssid !== j?.ssid ? btn(t("admin.wifi.join"), "plus", () => join(n)) : null))))
    : h("p.muted", t("admin.wifi.none"));
  return liveWifiCard = card(t("admin.wifi"),
    h("p.muted", t(w.can_join || j ? "admin.wifi.more" : w.hotspot_interface ? "admin.wifi.needRadio" : "admin.wifi.noHotspot")),
    now,
    w.can_join || j ? h("div.acts", btn(t(scanned ? "admin.wifi.again" : "admin.wifi.find"), "search", find, j ? "" : ".primary")) : null,
    list);
}

const failed = (e) => toast(t("admin.failed"), { error: true, more: e?.title && e?.detail && e.title !== e.detail ? `${e.title} ${e.detail}` : e?.detail || e?.title || "" });

// ---------- the window ----------

export function mount(win, arg) {
  win.app.width = 1000;
  win.app.height = 680;
  if (!ctx.session.secure) {
    fill(win.body, h("div.empty", icon("lock"), h("b", t("admin.secure")), h("span", t("admin.secure.more")),
      h("button.btn.primary", { type: "button", onclick: () => openApp("about") }, icon("shield"), t("admin.secure.how"))));
    return;
  }
  const mine = SECTIONS.filter((s) => !s.needs || holds(s.needs));
  const side = h("nav.side", { "aria-label": t("admin.sections") });
  const main = h("div.scroll");
  fill(win.body, h("div.split.admin", side, h("div.pane", main)));
  let cur = mine.some((s) => s.id === arg) ? arg : mine[0].id;

  function nav() {
    const kids = [];
    let group = null;
    for (const s of mine) {
      if (s.group !== group) { group = s.group; if (group && group !== "end") kids.push(h("div.sh", t("admin.group." + group))); if (group === "end") kids.push(h("hr")); }
      kids.push(h("button", { type: "button", "aria-current": s.id === cur ? "page" : null, onclick: () => { cur = s.id; draw(); } }, icon(s.icon), t("admin." + s.id)));
    }
    fill(side, kids);
  }
  const go = (id) => { cur = id; draw(); };

  // a page still loading when another is chosen is dropped, never drawn over it
  let drawing = 0;
  async function draw() {
    const mine = ++drawing;
    nav();
    win.setTitle(t("app.admin"), t("admin." + cur));
    fill(main, h("div.spin"));
    let out;
    try {
      out = h("div.saved.wide", await PAGES[cur]({ redraw: draw, go }));
    } catch (e) {
      out = h("div.empty", icon("warn"), h("b", t("saved.loadFailed")), h("span", e.title || e.message || ""));
    }
    if (mine === drawing) fill(main, out);
  }
  win.onReopen = () => draw();
  win.onArg = (a) => { if (mine.some((s) => s.id === a)) go(a); };
  draw();
  // a new box: the set-up guide first, until the admin has their own password
  if (!arg && mine.some((s) => s.id === "guide")) {
    get("/security/sessions").then((sec) => { if (sec?.setup_password && cur === "overview") go("guide"); }, () => {});
  }
}

const head = (title, ...right) => h("div.head", h("h2", title), h("span.sp"), right);
const empty = (ico, b, more) => h("div.empty.small", icon(ico), h("b", b), more ? h("span", more) : null);
const card = (title, ...kids) => h("section.card2", title ? h("h3", title) : null, kids);
const stat = (label, value, state = null) => h("div.stat", h("small", label), h("b", state ? h("span.dot." + state) : null, value));
const btn = (label, ico, onclick, cls = "") => h("button.btn" + cls, { type: "button", onclick }, ico ? icon(ico) : null, label);
// systemd's Result in the words shelld's stopped_because uses
const whyOf = (r) => ({ watchdog: "stopped_answering", "core-dump": "crashed", signal: "crashed", "exit-code": "exited_with_error", "start-limit-hit": "gave_up", timeout: "timed_out" }[r] || "unknown");
const when = (unix) => (unix ? agoText(unix > 1e11 ? unix / 1000 : unix) : "");
// a last backup (box-backup §7); one that came back with a restore says so
const backupWhen = (b) => (b.restored_at ? t("admin.lastBackup.restored", { when: when(b.at) }) : when(b.at));

// ---------- the box's health over time (deltos-healthd, Track F §6) ----------

// One line of a day: the points as a polyline, scaled to its own top (or a
// fixed one, for percentages), with what it is now and its highest.
function spark(label, points, value, top, fmt) {
  const vals = points.map(value);
  const known = vals.filter((v) => v != null);
  if (!known.length) return null;
  const max = Math.max(...known);
  const scale = top ?? Math.max(max, 1e-9);
  const ns = "http://www.w3.org/2000/svg";
  const W = 288, H = 40;
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
  svg.setAttribute("preserveAspectRatio", "none");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("class", "spark");
  const t0 = points[0].t, span = Math.max(1, points[points.length - 1].t - t0);
  let d = "";
  points.forEach((p, i) => {
    const v = vals[i];
    if (v == null) return;
    const x = ((p.t - t0) / span) * W, y = H - 2 - (Math.min(v, scale) / scale) * (H - 4);
    d += `${d && vals[i - 1] != null ? "L" : "M"}${x.toFixed(1)} ${y.toFixed(1)}`;
  });
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", d);
  svg.append(path);
  const now = known[known.length - 1];
  const summary = t("admin.day.summary", { now: fmt(now), max: fmt(max) });
  return h("div.sparkrow", { role: "img", "aria-label": `${label}: ${summary}` },
    h("div.tx", h("b", label), h("small", summary)), svg);
}

function dayCard(hist) {
  if (!hist) return null;
  const pts = hist.points || [];
  const pct = (n) => t("admin.svc.loadPct", { n: Math.round(n) });
  const rows = pts.length ? [
    spark(t("admin.day.cpu"), pts, (p) => (p.load != null && p.cpus ? (100 * p.load) / p.cpus : null), 100, pct),
    spark(t("admin.day.memory"), pts, (p) => (p.memory_used_bytes != null && p.memory_total_bytes ? (100 * p.memory_used_bytes) / p.memory_total_bytes : null), 100, pct),
    spark(t("admin.day.temperature"), pts, (p) => p.temperature_max_c, null, (n) => t("admin.svc.degrees", { n: Math.round(n) })),
  ].filter(Boolean) : [];
  return card(t("admin.day"),
    rows.length ? h("div.sparks", rows) : h("p.muted", t("admin.day.none")),
    hist.running === false && pts.length ? h("p.muted", t("admin.day.stopped")) : null);
}

// ---------- the pages ----------

const PAGES = {
  async overview({ go }) {
    const [status, audit, drives, leases, apps, sec, clock] = await Promise.all([
      get("/status"),
      holds("admin.console") ? get("/audit").catch(() => ({ entries: [] })) : { entries: [] },
      holds("backup.manage") ? get("/drives").catch(() => ({ drives: [] })) : { drives: [] },
      holds("network.configure") ? get("/network/leases").catch(() => ({ leases: [] })) : { leases: [] },
      holds("apps.manage") ? get("/apps").catch(() => ({ apps: [] })) : { apps: [] },
      get("/security/sessions").catch(() => null),
      get("/clock").catch(() => null),
    ]);
    // services are read after the rest: a service that keeps restarting is
    // told to the admin before systemd gives up on it (Track E §23.5)
    const svcList = holds("admin.console") ? (await get("/services").catch(() => null)) || {} : {};
    const svcs = svcList.services || [];
    const hist = holds("admin.console") ? await get("/health?hours=24").catch(() => null) : null;
    const log = audit.entries || [];
    // when the box was last backed up: the stamp a backup or a restore
    // writes (box-backup §7), however long ago; else the action log's
    // newest entries, for a box backed up before the stamp existed
    const logged = [...log].reverse().find((e) => e.action === "start_backup" && e.result === "ok");
    const lastBackup = status.last_backup || logged || null;
    // "Finish setting up" (base-addons-admin §8): the first-run steps the box
    // can tell are done; the card goes once all are
    const did = (a) => log.some((e) => e.action === a && e.result === "ok");
    const steps = [
      ["admin.setup.password", sec ? !sec.setup_password : null, () => openApp("settings")],
      ["admin.setup.wifi", did("configure_ap"), () => go("network")],
      // Box settings opens only over HTTPS, so this device already trusts the box
      ["admin.setup.cert", !!ctx.session.secure, () => go("security")],
      ["admin.setup.packs", (status.packs ?? 0) > 0, () => go("library")],
      ["admin.setup.admin", sec ? sec.password_admins > 1 : null, () => go("people")],
      ["admin.setup.backup", !!lastBackup, () => go("backups")],
    ].filter(([, done]) => done != null);
    const todo = steps.filter(([, done]) => !done).length;
    const needsRaw = needsOf({ status, services: svcList, clock, lastBackup, mayBackUp: holds("backup.manage") });
    const needs = needsRaw
      .map((n) => [t(n.key, n.args.why ? { ...n.args, why: t(n.args.why) } : n.args), n.section]);
    shownNeeds(needsRaw);
    return [
      head(t("admin.overview")),
      todo ? card(t("admin.setup", { done: steps.length - todo, n: steps.length }),
        h("progress.setupbar", { max: steps.length, value: steps.length - todo, "aria-label": t("admin.setup", { done: steps.length - todo, n: steps.length }) }),
        h("div.rows", steps.map(([key, done, open]) => h("button.row.setup", { type: "button", onclick: open, "aria-label": t(key) + " · " + t(done ? "admin.setup.done" : "admin.setup.todo") },
          h("span.lico" + (done ? ".ok" : ""), icon(done ? "check" : "fwd")), h("div.tx", h(done ? "s" : "b", t(key)))))),
        h("div.acts", btn(t("admin.guide.open"), "check", () => go("guide")))) : null,
      h("div.stats",
        stat(t("admin.working"), status.damaged_packs ? t("admin.working.some") : t("admin.working.yes"), status.damaged_packs ? "warn" : "ok"),
        stat(t("admin.packs"), String(status.packs ?? 0)),
        stat(t("admin.onNow"), t("admin.devices", { n: (leases.leases || []).length })),
        stat(t("admin.addons"), String((apps.apps || []).filter((a) => a.kind !== "base").length)),
        stat(t("admin.lastBackup"), lastBackup ? backupWhen(lastBackup) : t("admin.never"), lastBackup ? null : "warn")),
      card(t("admin.needsYou"), needs.length
        ? h("div.rows", needs.map(([text, sec]) => h("button.row", { type: "button", onclick: () => go(sec) }, h("span.lico.warn", icon("warn")), h("div.tx", h("b", text)), icon("fwd"))))
        : h("p.muted", t("admin.needsNothing"))),
      dayCard(hist),
      card(t("admin.recent"), log.length ? activityRows(log.slice(-5).reverse()) : h("p.muted", t("admin.noActivity")),
        log.length ? h("div", btn(t("admin.allActivity"), "clock", () => go("activity"))) : null),
      card(t("admin.thisBox"), h("dl.kv",
        h("dt", t("about.server")), h("dd.mono", `deltd ${status.version} · API ${status.api} · WAX ${status.format}`),
        h("dt", t("admin.drives")), h("dd", (drives.drives || []).map((d) => d.id).join(", ") || t("admin.noDrives")))),
    ];
  },

  async library({ redraw }) {
    const [served, installed, sources] = await Promise.all([loadPacks().then(() => ctx.packs), get("/installs"), get("/installs/sources")]);
    const by = Object.fromEntries((installed.packs || []).map((p) => [p.archive_uuid, p]));
    const rows = served.map((p) => {
      const mine = by[p.archive_uuid];
      return h("div.row.item",
        h("div.open", appIcon(byId.reader, { label: initials(p.name), colour: packColour(p.archive_uuid) }),
          h("div.tx", h("b", p.name), h("small", [p.version, (p.languages || []).map(languageName).join(", "), p.size_bytes != null ? bytesText(p.size_bytes) : null, p.guest_accessible ? t("admin.guestsSee") : null].filter(Boolean).join(" · ")))),
        h("div.acts",
          // the admin's choice over the pack's own; going back to the pack's
          // own choice clears it, so a later edition's manifest counts again
          btn(t(p.guest_accessible ? "admin.guest.close" : "admin.guest.open"), "people", async () => {
            const want = !p.guest_accessible;
            try {
              await change("PUT", `/packs/${enc(p.archive_uuid)}/guest-access`, { guest_accessible: want === !!p.guest_by_author ? null : want });
              toast(t(want ? "admin.guest.opened" : "admin.guest.closed", { name: p.name })); redraw();
            } catch (e) { failed(e); }
          }),
          mine?.can_roll_back ? btn(t("admin.rollBack"), "back", async () => {
            if (!(await ask({ title: t("admin.rollBack.ask", { name: p.name }), more: t("admin.rollBack.more"), ok: t("admin.rollBack") }))) return;
            try { await change("POST", `/packs/${enc(p.archive_uuid)}/rollback`, {}, { working: t("admin.working.job") }); toast(t("admin.rolledBack", { name: p.name })); redraw(); } catch (e) { failed(e); }
          }) : null,
          btn(t("admin.remove"), "trash", async () => {
            if (!(await ask({ title: t("admin.remove.ask", { name: p.name }), more: t("admin.remove.more"), ok: t("admin.remove"), danger: true }))) return;
            try { if (await change("DELETE", `/packs/${enc(p.archive_uuid)}`, {})) { toast(t("admin.removed", { name: p.name })); redraw(); } } catch (e) { failed(e); }
          }, ".danger")));
    });
    const offered = (sources.packs || []).map((s) => h("div.row",
      h("span.lico", icon("download")),
      h("div.tx", h("b", s.source.split("/").pop()), h("small", [t("admin.from", { where: s.source.split("/")[0] }), bytesText(s.bytes), s.signed ? t("admin.signed") : t("admin.unsigned")].join(" · "))),
      !s.archive_uuid
        ? h("span.pill.warn", { "data-tip": t("admin.notAPack.more") }, t("admin.notAPack"))
        : s.signed
        ? btn(t("admin.install"), "plus", async () => {
          const file = s.source.split("/").pop();
          if (!(await ask({ title: t("admin.install.title", { file }), more: t("admin.install.more"), ok: t("admin.install") }))) return;
          try { await change("POST", "/installs", { source: s.source, archive_uuid: s.archive_uuid }, { working: t("admin.installing") }); toast(t("admin.installed")); redraw(); } catch (e) { failed(e); }
        }, ".primary")
        : h("span.pill.warn", { "data-tip": t("admin.unsigned.more") }, t("admin.cannotInstall"))));
    // the one publisher whose packs this box installs (docs/shelld.md §7.3)
    const pk = installed.publisher_key;
    const trustKey = async () => {
      const key = await ask({ title: t("admin.publisher.ask"), more: t("admin.publisher.ask.more"), placeholder: "RW…", multiline: true, max: 1024, ok: t("admin.publisher.trust") });
      if (!key) return;
      try {
        const r = await change("PUT", "/installs/publisher-key", { key });
        if (r) { toast(t("admin.publisher.trusted", { id: r.key_id })); redraw(); }
      } catch (e) { failed(e); }
    };
    return [
      head(t("admin.library")),
      card(t("admin.onThisBox", { n: served.length }), served.length ? h("div.rows", rows) : empty("book", t("admin.noPacks"))),
      card(t("admin.publisher"),
        h("p.muted", t(pk?.key_id ? "admin.publisher.more" : "admin.publisher.none")),
        pk?.key_id ? h("dl.kv", h("dt", t("admin.publisher.id")), h("dd.mono", pk.key_id)) : null,
        h("div.acts", btn(t(pk?.key_id ? "admin.publisher.change" : "admin.publisher.trust"), "check", trustKey, pk?.key_id ? "" : ".primary"))),
      card(t("admin.addPacks"), h("p.muted", t("admin.addPacks.more")),
        offered.length ? h("div.rows", offered) : empty("download", t("admin.noSources"), t("admin.noSources.more"))),
    ];
  },

  async addons({ redraw }) {
    const [inst, offered] = await Promise.all([get("/apps"), get("/apps/sources")]);
    // the base services are in the listing too (each has a manifest); they
    // are Health and services' to show, not removable add-ons
    const apps = (inst.apps || []).filter((a) => a.kind !== "base"), bundles = offered.bundles || [];
    const appRow = (a) => h("div.row.item",
      h("div.open", h("span.lico", icon("grid")), h("div.tx", h("b", a.name || a.id), h("small", [a.version, a.wanted_running ? t("admin.running") : t("admin.stopped"), a.host].filter(Boolean).join(" · ")))),
      h("div.acts",
        // opened as anyone opens it: from the launcher's list (docs/addon-platform.md §15)
        a.host && a.wanted_running && byId["addon:" + a.id] ? btn(t("admin.openAddon"), "ext", () => openApp("addon:" + a.id)) : null,
        btn(a.wanted_running ? t("admin.stop") : t("admin.start"), a.wanted_running ? "x" : "fwd", async () => {
          try { await change("PUT", `/apps/${enc(a.id)}/running`, { on: !a.wanted_running }); redraw(); } catch (e) { failed(e); }
        }),
        a.previous ? btn(t("admin.rollBack"), "back", async () => {
          if (!(await ask({ title: t("admin.addons.rollBack", { name: a.name || a.id, version: a.previous }), more: t("admin.addons.rollBack.more"), ok: t("admin.rollBack") }))) return;
          try { await change("POST", `/apps/${enc(a.id)}/rollback`, { version: a.previous }, { working: t("admin.working.job") }); toast(t("admin.addons.wentBack", { version: a.previous })); redraw(); } catch (e) { failed(e); }
        }) : null,
        btn(t("admin.remove"), "trash", async () => {
          const v = await form({ title: t("admin.removeApp", { name: a.name || a.id }), danger: true, ok: t("admin.remove"),
            fields: [{ key: "keep_data", type: "switch", label: t("admin.keepData"), value: true, help: t("admin.keepData.help") }] });
          if (!v) return;
          try { await change("DELETE", `/apps/${enc(a.id)}`, { keep_data: v.keep_data }, { working: t("admin.working.job") }); redraw(); } catch (e) { failed(e); }
        }, ".danger")));
    // install or update (docs/addon-platform.md §17): when the box cannot
    // tell whether it fits, say why and go on only if the admin accepts it,
    // with their password (docs/shelld.md §4.4)
    const place = async (path, body, name, done) => {
      const go = (b) => change("POST", path, b, { working: t("admin.addons.installing") });
      try {
        if (await go(body) == null) return;
      } catch (e) {
        if (e.code !== "confirmation_required" || body.accept_unmeasured) return failed(e);
        if (!(await ask({ title: t("admin.addons.unmeasured", { name }), more: t("admin.addons.unmeasured.more"), ok: t("admin.addons.unmeasured.ok") }))) return;
        try { if (await go({ ...body, accept_unmeasured: true }) == null) return; } catch (e2) { return failed(e2); }
      }
      toast(done);
      redraw();
    };
    const have = Object.fromEntries(apps.map((a) => [a.id, a]));
    const bundleRow = (b) => {
      const cur = b.id && have[b.id], newer = cur && newerVersion(b.version, cur.version);
      return h("div.row",
        h("span.lico", icon("download")),
        h("div.tx", h("b", (cur && cur.name) || b.id || b.source), h("small", [b.version, cur && cur.version !== b.version ? t("admin.addons.have", { version: cur.version }) : null, b.source, b.signed === false ? t("admin.unsigned") : null].filter(Boolean).join(" · "))),
        !b.id || !b.version ? h("small.muted", t("admin.addons.unnamed"))
          : !cur ? btn(t("admin.install"), "plus", () => place("/apps", { source: b.source, id: b.id, version: b.version }, b.id, t("admin.installed")), ".primary")
          : newer ? btn(t("admin.addons.update"), "fwd", () => place(`/apps/${enc(b.id)}/update`, { source: b.source, version: b.version }, cur.name || b.id, t("admin.addons.updated", { version: b.version })), ".primary")
          : h("small.muted", cur.version === b.version ? t("admin.installed") : t("admin.addons.older")));
    };
    // drive folders an add-on reads, read-only (docs/media-hub.md §4): the
    // ones given, and each open drive's top-level folders to give
    const readers = apps.filter((a) => a.reads_drives);
    const lists = await Promise.all(readers.map((a) => get(`/apps/${enc(a.id)}/folders`).catch(() => null)));
    const setFolder = async (a, body, done) => {
      try { await change("PUT", `/apps/${enc(a.id)}/folders`, body); toast(done); redraw(); } catch (e) { failed(e); }
    };
    const folderCard = (a, l) => {
      if (!l) return null;
      const given = l.folders || [];
      // the kinds of folder this add-on reads, as its manifest names them
      const kinds = a.folder_kinds && a.folder_kinds.length ? a.folder_kinds : ["video", "music"];
      const kindIcon = { video: "film", music: "music", books: "book" };
      const givenRows = given.map((f) => h("div.row",
        h("span.lico", icon(kindIcon[f.kind] || "folder")),
        h("div.tx", h("b", f.folder), h("small", [t("admin.folders." + f.kind), f.drive_label, f.present ? null : t("admin.folders.away")].filter(Boolean).join(" · "))),
        h("div.acts", f.present ? btn(t("admin.remove"), "x", () => {
          const d = (l.drives || []).find((d) => d.drive_key === f.drive_key);
          if (d) setFolder(a, { drive: d.drive, folder: f.folder, kind: f.kind, on: false }, t("admin.folders.removed", { folder: f.folder }));
        }) : null)));
      const offerRows = (l.drives || []).flatMap((d) => (d.folders || [])
        .filter((name) => !given.some((f) => f.drive_key === d.drive_key && f.folder === name))
        .map((name) => h("div.row",
          h("span.lico", icon("folder")),
          h("div.tx", h("b", name), h("small", d.label || d.drive)),
          h("div.acts", kinds.map((k) =>
            btn(t("admin.folders.add." + k), "plus", () => setFolder(a, { drive: d.drive, folder: name, kind: k, on: true }, t("admin.folders.added", { folder: name }))))))));
      return card(t("admin.folders", { name: a.name || a.id }),
        h("p.muted", t("admin.folders.more")),
        givenRows.length ? h("div.rows", givenRows) : null,
        offerRows.length ? h("div.rows", offerRows) : h("p.muted", t("admin.folders.noDrive")));
    };
    return [
      head(t("admin.addons")),
      card(t("admin.addons.installed"), apps.length ? h("div.rows", apps.map(appRow)) : empty("grid", t("admin.addons.none"), t("admin.addons.none.more"))),
      ...readers.map((a, i) => folderCard(a, lists[i])),
      card(t("admin.addons.offered"), bundles.length ? h("div.rows", bundles.map(bundleRow)) : empty("download", t("admin.addons.noneOffered"), t("admin.addons.noneOffered.more"))),
    ];
  },

  async people({ redraw }) {
    const [list, guest, classes] = await Promise.all([get("/profiles"), get("/guest-access"), get("/classes").catch(() => ({ items: [] }))]);
    const all = list.items || [];
    const classNames = (classes.items || []).map((k) => k.name);
    const guestCard = card(t("admin.guest"),
      h("p.muted", t(guest.allowed ? "admin.guest.on" : "admin.guest.off")),
      h("div", btn(t(guest.allowed ? "admin.guest.stop" : "admin.guest.allow"), "user", async () => {
        if (guest.allowed && !(await ask({ title: t("admin.guest.stop.ask"), more: t("admin.guest.stop.more"), ok: t("admin.guest.stop"), danger: true }))) return;
        try {
          await change("PUT", "/guest-access", { allowed: !guest.allowed });
          toast(t(guest.allowed ? "admin.guest.stopped" : "admin.guest.allowed")); redraw();
        } catch (e) { failed(e); }
      }, guest.allowed ? "" : ".primary"),
      // one card for walk-in visitors' own phones; a new one stops the last
      guest.allowed ? btn(t("admin.guest.card"), "card", async () => {
        if (!(await ask({ title: t("admin.guest.card.ask"), more: t("admin.guest.card.more"), ok: t("admin.guest.card") }))) return;
        try { const c = await change("POST", "/guest-access/sign-in-card", {}); if (c) showCard(t("admin.guest.cardName"), c, null, t("admin.guest.card.note")); } catch (e) { failed(e); }
      }) : null));
    const roleText = (m) => (m.roles || []).map((g) => t("admin.role." + (ROLES.includes(g.role) ? g.role : "other"), { role: g.role, scope: g.scope || "" }) + (g.scope ? " · " + g.scope : "")).join(", ");
    const add = btn(t("admin.people.add"), "plus", async () => {
      const v = await form({ title: t("admin.people.add"), more: t("admin.people.add.more"), ok: t("admin.people.add.ok"),
        fields: [
          { key: "name", label: t("admin.people.name") },
          { key: "role", type: "select", label: t("admin.people.role"), value: "student", options: [["student", t("admin.role.student")], ["teacher", t("admin.role.teacher")], ["admin", t("admin.role.admin")]] },
          { key: "cls", label: t("admin.people.class"), help: t("admin.people.class.help"), suggest: classNames },
          { key: "sign_in_name", label: t("admin.people.signInName"), help: t("admin.people.signInName.help") },
          { key: "password", type: "password", label: t("admin.people.password"), help: t("admin.people.password.help") },
        ],
        check: (x) => {
          if (!x.name.trim()) return t("admin.people.name.bad");
          if (x.role !== "admin" && !x.cls.trim()) return t("admin.people.class.bad");
          if (x.role === "student") return "";
          if (!/^[a-z0-9._-]{1,32}$/.test(x.sign_in_name.trim())) return t("admin.people.signInName.bad");
          return [...x.password].length < 10 ? t("admin.people.password.bad") : "";
        } });
      if (!v) return;
      const cls = v.cls.trim() || null;
      const body = v.role === "student"
        ? { display_name: v.name.trim(), kind: "passwordless", class_or_group: cls, roles: [{ role: "student" }] }
        : { display_name: v.name.trim(), kind: "passworded", sign_in_name: v.sign_in_name.trim(), password: v.password, class_or_group: cls,
          roles: [{ role: v.role, scope: v.role === "teacher" ? cls : null }] };
      try { await change("POST", "/profiles", body); toast(t("admin.people.added", { name: body.display_name })); redraw(); } catch (e) { failed(e); }
    }, ".primary");
    const row = (m) => h("div.row.item",
      h("div.open", h("span.lico", icon(m.kind === "passworded" ? "key" : "user")),
        h("div.tx", h("b", m.display_name),
          h("small", [roleText(m), m.sign_in_name ? t("admin.people.signsInAs", { name: m.sign_in_name }) : null,
            m.kind === "passwordless" ? (m.card_expires_at ? t("class.cardUntil", { when: dateText(new Date(m.card_expires_at * 1000)) }) : t("admin.people.noCard")) : null,
            m.devices ? t("admin.people.devices", { n: m.devices }) : null].filter(Boolean).join(" · ")))),
      h("div.acts",
        m.kind === "passwordless" && m.class_or_group ? btn(t("class.newCard"), "card", async () => {
          if (!(await ask({ title: t("class.newCard.ask", { name: m.display_name }), more: t("class.newCard.more"), ok: t("class.newCard") }))) return;
          try { const c = await change("POST", `/classes/${enc(m.class_or_group)}/members/${enc(m.profile_id)}/sign-in-card`, {}); showCard(m.display_name, c, m.class_or_group); redraw(); } catch (e) { failed(e); }
        }) : null,
        m.kind === "passworded" && m.profile_id !== ctx.session.profile_id ? btn(t("admin.people.reset"), "key", async () => {
          const v = await form({ title: t("admin.people.reset.title", { name: m.display_name }), more: t("admin.people.reset.more"), ok: t("admin.people.reset"),
            fields: [{ key: "pw", type: "password", label: t("admin.people.password"), help: t("admin.people.password.help") }],
            check: (x) => ([...x.pw].length < 10 ? t("admin.people.password.bad") : "") });
          if (!v) return;
          try { await change("PUT", `/profiles/${enc(m.profile_id)}/password`, { new_password: v.pw }); toast(t("admin.people.resetDone", { name: m.display_name })); } catch (e) { failed(e); }
        }) : null,
        btn(t("admin.people.edit"), "edit", () => editPerson(m)),
        m.profile_id !== ctx.session.profile_id ? btn(t("admin.people.remove"), "trash", async () => {
          if (!(await ask({ title: t("admin.people.remove.ask", { name: m.display_name }), more: t("admin.people.remove.more"), ok: t("admin.people.remove"), danger: true }))) return;
          try {
            if ((await change("DELETE", `/profiles/${enc(m.profile_id)}`, {})) == null) return;
            toast(t("admin.people.removed", { name: m.display_name })); redraw();
          } catch (e) { failed(e); }
        }, ".danger") : null));
    // name, class and roles; a teacher teaches the class they are in
    const editPerson = async (m) => {
      const roles = ((await get("/roles")).items || []).filter((r) => r.name !== "guest");
      const held = new Map((m.roles || []).map((g) => [g.role, g.scope || null]));
      const v = await form({ title: t("admin.people.edit.title", { name: m.display_name }), more: t("admin.people.edit.more"), ok: t("save"),
        fields: [
          { key: "name", label: t("admin.people.name"), value: m.display_name },
          { key: "cls", label: t("admin.people.class"), value: m.class_or_group || "", help: t("admin.people.class.help"), suggest: classNames },
          ...roles.map((r, i) => ({ key: "r" + i, type: "switch", value: held.has(r.name), label: roleName(r.name) })),
        ],
        check: (x) => {
          if (!x.name.trim()) return t("admin.people.name.bad");
          const on = roles.filter((r, i) => x["r" + i]);
          if (on.some((r) => r.name === "teacher") && !x.cls.trim()) return t("admin.people.class.bad");
          return "";
        } });
      if (!v) return;
      const cls = v.cls.trim() || null;
      const grants = roles.filter((r, i) => v["r" + i]).map((r) => ({
        role: r.name,
        // kept as it was; a new teacher teaches their class
        scope: held.has(r.name) && r.name !== "teacher" ? held.get(r.name) : r.name === "teacher" ? cls : null,
      }));
      try {
        await change("PATCH", `/profiles/${enc(m.profile_id)}`, { display_name: v.name.trim(), class_or_group: cls, roles: grants });
        toast(t("admin.people.changed", { name: v.name.trim() })); redraw();
      } catch (e) { failed(e); }
    };
    const groups = new Map();
    for (const m of all) {
      const k = m.class_or_group || "";
      if (!groups.has(k)) groups.set(k, []);
      groups.get(k).push(m);
    }
    const keys = [...groups.keys()].sort((a, b) => (a === "" ? -1 : b === "" ? 1 : a.localeCompare(b)));
    return [
      head(t("admin.people"), add),
      h("p.muted", t("admin.people.more", { n: all.length })),
      guestCard,
      keys.map((k) => card(k ? t("class.name", { c: k }) : t("admin.people.noClass"), h("div.rows", groups.get(k).map(row)))),
    ];
  },

  // the box's classes as records (docs/identityd.md §5.5): a rename carries
  // the class's people, its teachers, its lists and a notice for it
  async classes({ redraw, go }) {
    const r = await get("/classes");
    const items = r.items || [];
    const named = async (title, value, ok) => {
      const v = await form({ title, ok, fields: [{ key: "name", label: t("admin.classes.name"), value, help: t("admin.classes.name.help") }],
        check: (x) => {
          const n = x.name.trim();
          if (!n || n.length > 64 || n.includes("/")) return t("admin.classes.name.bad");
          return items.some((k) => k.name === n && k.name !== value) ? t("admin.classes.name.taken") : "";
        } });
      return v ? v.name.trim() : null;
    };
    const add = btn(t("admin.classes.add"), "plus", async () => {
      const name = await named(t("admin.classes.add"), "", t("admin.classes.add.ok"));
      if (!name) return;
      try { await change("POST", "/classes", { name }); toast(t("admin.classes.added", { name })); redraw(); } catch (e) { failed(e); }
    }, ".primary");
    const row = (k) => {
      const staff = (k.staff || []).map((s) => s.display_name).join(", ");
      const busy = k.members > 0 || (k.staff || []).length > 0;
      return h("div.row.item",
        h("div.open", h("span.lico", icon("people")),
          h("div.tx", h("b", k.name),
            h("small", [t("admin.classes.members", { n: k.members }), staff ? t("admin.classes.staff", { names: staff }) : t("admin.classes.noStaff"),
              k.lists != null ? t("admin.classes.lists", { n: k.lists }) : null].filter(Boolean).join(" · ")))),
        h("div.acts",
          btn(t("admin.classes.rename"), "edit", async () => {
            const name = await named(t("admin.classes.rename.title", { name: k.name }), k.name, t("save"));
            if (!name || name === k.name) return;
            try { await change("PATCH", `/classes/${enc(k.name)}`, { name }); toast(t("admin.classes.renamed", { from: k.name, name })); redraw(); } catch (e) { failed(e); }
          }),
          btn(t("admin.classes.remove"), "trash", async () => {
            if (busy) { toast(t("admin.classes.notEmpty", { name: k.name }), { error: true, more: t("admin.classes.notEmpty.more") }); return; }
            if (!(await ask({ title: t("admin.classes.remove.ask", { name: k.name }), more: t("admin.classes.remove.more"), ok: t("admin.classes.remove"), danger: true }))) return;
            try { await change("DELETE", `/classes/${enc(k.name)}`, {}); toast(t("admin.classes.removed", { name: k.name })); redraw(); } catch (e) { failed(e); }
          }, ".danger")));
    };
    return [
      head(t("admin.classes"), add),
      h("p.muted", t("admin.classes.more")),
      items.length ? card(null, h("div.rows", items.map(row)))
        : empty("list", t("admin.classes.none"), t("admin.classes.none.more")),
      h("div.acts", btn(t("admin.classes.toPeople"), "people", () => go("people"))),
    ];
  },

  // the screen plugged into the box (docs/webos.md stage 22): which class's
  // names it lists, what opens after sign-in, and Simple mode
  async screen({ redraw }) {
    const [s, classes] = await Promise.all([get("/box-screen"), get("/classes").catch(() => ({ items: [] }))]);
    const OPENS = ["home", "library", "search", "saved", "classroom"];
    const opensText = (o) => (o === "home" ? t("admin.screen.opens.home") : t("app." + o));
    const classOpts = [["", t("admin.screen.class.everyone")], ...(classes.items || []).map((k) => [k.name, t("class.name", { c: k.name })])];
    if (s.class && !classOpts.some(([v]) => v === s.class)) classOpts.push([s.class, t("class.name", { c: s.class })]);
    const edit = async () => {
      const v = await form({ title: t("admin.screen.change"), more: t("admin.screen.change.more"), ok: t("save"),
        fields: [
          { key: "cls", type: "select", label: t("admin.screen.class"), options: classOpts, value: s.class || "", help: t("admin.screen.class.help") },
          { key: "opens", type: "select", label: t("admin.screen.opens"), options: OPENS.map((o) => [o, opensText(o)]), value: s.opens || "home" },
          { key: "simple", type: "switch", label: t("admin.screen.simple"), value: !!s.simple },
        ] });
      if (!v) return;
      try {
        await change("PUT", "/box-screen", { class: v.cls || null, opens: v.opens, simple: v.simple });
        toast(t("admin.screen.saved")); redraw();
      } catch (e) { failed(e); }
    };
    return [
      head(t("admin.screen"), btn(t("admin.screen.change"), "edit", edit, ".primary")),
      h("p.muted", t("admin.screen.more")),
      card(null,
        stat(t("admin.screen.class"), s.class ? t("class.name", { c: s.class }) : t("admin.screen.class.everyone")),
        stat(t("admin.screen.opens"), opensText(s.opens || "home")),
        stat(t("admin.screen.simple"), t(s.simple ? "admin.screen.simple.on" : "admin.screen.simple.off"))),
    ];
  },

  // roles are named bundles of permissions, stored on the box (contract §4.2)
  async roles({ redraw }) {
    const r = await get("/roles");
    const roles = r.items || [];
    const cat = r.permissions || [];
    const edit = async (role) => {
      const has = new Set(role?.permissions || []);
      const v = await form({ title: role ? t("admin.roles.edit.title", { role: roleName(role.name) }) : t("admin.roles.new"),
        more: t("admin.roles.edit.more"), ok: role ? t("save") : t("admin.roles.make"),
        fields: [
          ...(role ? [] : [{ key: "name", label: t("admin.roles.name"), help: t("admin.roles.name.help") }]),
          ...cat.map((p, i) => ({ key: "p" + i, type: "switch", value: has.has(p), label: permText(p) })),
        ],
        check: (x) => (role || /^[a-z0-9._-]{1,32}$/.test(x.name.trim()) ? (role || !["admin", "guest"].includes(x.name.trim()) ? "" : t("admin.roles.name.taken")) : t("admin.roles.name.bad")) });
      if (!v) return;
      const name = role ? role.name : v.name.trim();
      try {
        await change("PUT", `/roles/${enc(name)}`, { permissions: cat.filter((p, i) => v["p" + i]) });
        toast(t("admin.roles.saved", { role: roleName(name) })); redraw();
      } catch (e) { failed(e); }
    };
    const row = (role) => h("div.row.item",
      h("div.open", h("span.lico", icon(role.all_permissions ? "shield" : "key")),
        h("div.tx", h("b", roleName(role.name), role.built_in ? h("span.tag", t("admin.roles.builtIn")) : null),
          h("small", role.all_permissions ? t("admin.roles.everything")
            : role.permissions.length ? role.permissions.map(permText).join(", ") : t("admin.roles.nothing")),
          h("small", t("admin.roles.holders", { n: role.holders })))),
      h("div.acts",
        role.name !== "admin" ? btn(t("admin.roles.change"), "edit", () => edit(role)) : null,
        !role.built_in ? btn(t("admin.roles.delete"), "trash", async () => {
          if (role.holders) { toast(t("admin.roles.held", { n: role.holders }), { error: true }); return; }
          if (!(await ask({ title: t("admin.roles.delete.ask", { role: role.name }), ok: t("admin.roles.delete"), danger: true }))) return;
          try { await change("DELETE", `/roles/${enc(role.name)}`, {}); toast(t("admin.roles.deleted", { role: role.name })); redraw(); } catch (e) { failed(e); }
        }, ".danger") : null));
    return [
      head(t("admin.roles"), btn(t("admin.roles.new"), "plus", () => edit(null), ".primary")),
      h("p.muted", t("admin.roles.more")),
      card(null, h("div.rows", roles.map(row))),
    ];
  },

  // what systemd says about every DeltOS service, in contract §7.1's words
  async services({ redraw }) {
    const [r, hist] = await Promise.all([get("/services"), get("/health?hours=168").catch(() => null)]);
    const titles = Object.fromEntries(r.services.map((s) => [s.name, s.title]));
    const v = r.box || {};
    const DOT = { healthy: "ok", starting: "warn", restarting: "warn", unhealthy: "err", failed: "err", stopped: "off" };
    const pct = (a, b) => Math.round((100 * a) / b);
    const used = v.memory_total_bytes && v.memory_available_bytes != null ? v.memory_total_bytes - v.memory_available_bytes : null;
    const stats = h("div.stats",
      stat(t("admin.svc.working"), r.services.every((s) => s.health === "healthy") ? t("admin.working.yes") : t("admin.working.some"),
        r.services.every((s) => s.health === "healthy") ? "ok" : "warn"),
      stat(t("admin.svc.load"), v.load ? t("admin.svc.loadPct", { n: Math.min(999, pct(v.load[0], v.cpus || 1)) }) : t("admin.svc.unknown")),
      stat(t("admin.svc.memory"), used != null ? t("admin.svc.memoryOf", { used: bytesText(used), total: bytesText(v.memory_total_bytes) }) : t("admin.svc.unknown")),
      stat(t("admin.svc.temperature"), v.temperature_c != null ? t("admin.svc.degrees", { n: Math.round(v.temperature_c) }) : t("admin.svc.noSensor"),
        v.throttled ? "warn" : null),
      v.throttled != null ? stat(t("admin.svc.throttled"), v.throttled ? t("admin.svc.throttled.yes") : t("admin.svc.throttled.no"), v.throttled ? "warn" : "ok") : null);
    const canRestart = holds("service.restart");
    const row = (s) => {
      const log = h("pre.svclog", { hidden: true });
      return h("div.svc",
        h("div.row.item",
          h("div.open", h("span.lico", icon("sliders")),
            h("div.tx", h("b", s.title),
              h("small", [
                h("span.dot." + (DOT[s.health] || "off")), " ", t("admin.svc.health." + s.health),
                s.memory_bytes != null ? " · " + t(s.floor_bytes ? "admin.svc.memWithFloor" : "admin.svc.mem", { used: bytesText(s.memory_bytes), floor: s.floor_bytes ? bytesText(s.floor_bytes) : "" }) : "",
                s.restarts ? " · " + t("admin.svc.restarts", { n: s.restarts }) : "",
                s.stopped_because ? " · " + t("admin.svc.why." + s.stopped_because) : "",
                s.since_unix ? " · " + t("admin.svc.since", { when: when(s.since_unix) }) : "",
              ]))),
          h("div.acts",
            btn(t("admin.svc.log"), "list", async (e) => {
              if (!log.hidden) { log.hidden = true; return; }
              try { const l = await get(`/services/${enc(s.name)}/log`); log.textContent = (l.lines || []).join("\n") || t("admin.svc.noLog"); log.hidden = false; } catch (err) { failed(err); }
            }),
            canRestart ? btn(t("admin.svc.restart"), "reload", async () => {
              if (!(await ask({ title: t("admin.svc.restart.ask", { name: s.title }), more: t(s.name === "home" ? "admin.svc.restart.home" : "admin.svc.restart.more"), ok: t("admin.svc.restart") }))) return;
              try {
                const res = await change("POST", `/services/${enc(s.name)}/restart`, {}, { working: t("admin.svc.restarting", { name: s.title }) });
                if (res) { toast(t("admin.svc.restarted", { name: s.title })); redraw(); }
              } catch (err) { failed(err); }
            }) : null)),
        log);
    };
    return [
      head(t("admin.services")),
      h("p.muted", t("admin.svc.more")),
      stats,
      card(null, h("div.rows", r.services.map(row))),
      // the last week, from the health history: what each service did on its own
      hist ? card(t("admin.svc.week"), (hist.events || []).length
        ? h("div.rows", [...hist.events].reverse().slice(0, 30).map((e) => h("div.row.item.event",
          h("span.lico" + (e.event === "recovered" ? ".ok" : ".warn"), icon(e.event === "recovered" ? "check" : "warn")),
          h("div.tx", h("b", t("admin.svc.ev." + e.event, { name: titles[e.service] || e.service })),
            h("small", [when(e.t), e.detail && e.detail !== "success" && e.event !== "recovered" ? t("admin.svc.why." + whyOf(e.detail)) : null].filter(Boolean).join(" · "))))))
        : h("p.muted", t("admin.svc.weekQuiet"))) : null,
    ];
  },

  async network({ redraw }) {
    const [leases, wifi] = await Promise.all([
      get("/network/leases").then((r) => r.leases || []),
      get("/network/wifi").catch(() => null)]);
    const hotspot = btn(t("admin.hotspot.change"), "wifi", changeHotspot, ".primary");
    const sharing = (on) => btn(t(on ? "admin.sharing.on" : "admin.sharing.off"), "globe", async () => {
      if (on && !(await ask({ title: t("admin.sharing.ask"), more: t("admin.sharing.more"), ok: t("admin.sharing.on") }))) return;
      try { if (await change("PUT", "/network/uplink-sharing", { on })) toast(t(on ? "admin.sharing.done.on" : "admin.sharing.done.off")); } catch (e) { failed(e); }
    });
    const nameIt = (lease = null) => async () => {
      const v = await form({ title: t("admin.name.title"), more: t("admin.name.more"), ok: t("save"),
        fields: [{ key: "name", label: t("admin.name.label"), value: lease?.device_name || "", help: t("admin.name.help") },
          { key: "target", label: t("admin.name.address"), value: lease?.address || "" }],
        check: (x) => (/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(x.name.trim()) ? "" : t("admin.name.bad")) });
      if (!v) return;
      try { if (await change("POST", "/network/names", { name: v.name.trim(), target: v.target.trim(), requested_by: ctx.session.profile_id })) { toast(t("admin.name.done", { name: v.name.trim() })); redraw(); } } catch (e) { failed(e); }
    };
    const keep = (l) => async () => {
      try { if (await change("PUT", `/network/reservations/${enc(l.mac)}`, { address: l.address, label: l.device_name || l.mac })) toast(t("admin.keep.done", { address: l.address })); } catch (e) { failed(e); }
    };
    return [
      head(t("admin.network"), hotspot),
      card(t("admin.onNow"), leases.length
        ? h("div.rows", leases.map((l) => h("div.row.item",
          h("div.open", h("span.lico", icon("wifi")), h("div.tx", h("b", l.device_name || t("admin.unnamed")), h("small.mono", `${l.address} · ${l.mac}`))),
          h("div.acts", btn(t("admin.name.it"), "edit", nameIt(l)), btn(t("admin.keep"), "pin", keep(l))))))
        : empty("wifi", t("admin.noDevices"), t("admin.noDevices.more"))),
      card(t("admin.names"), h("p.muted", t("admin.names.more", { host: "deltos.lan" })), h("div", btn(t("admin.name.add"), "plus", nameIt()))),
      wifi ? wifiCard(wifi, redraw) : null,
      card(t("admin.sharing"), h("p.muted", t("admin.sharing.explain")), h("div.chips", sharing(true), sharing(false))),
    ];
  },

  // the box's own space, and drives: open to read, open for a backup, eject
  async storage({ redraw }) {
    const r = await get("/storage");
    const sp = r.space || {};
    const used = sp.total_bytes != null && sp.free_bytes != null ? sp.total_bytes - sp.free_bytes : null;
    const other = used != null ? Math.max(0, used - sp.packs_bytes - sp.pack_data_bytes - sp.addon_bytes) : null;
    const FS = { vfat: "FAT", exfat: "exFAT", ext4: "ext4", ntfs: "NTFS" };
    const fsName = (f) => FS[f] || f || t("admin.none");
    const act = async (path, body, okKey, name) => {
      try { await change("POST", path, body); toast(t(okKey, { name })); redraw(); } catch (e) { failed(e); }
    };
    const row = (d) => {
      const name = d.label || d.id;
      const state = d.busy ? t("admin.sto.busy") : !d.supported ? t("admin.sto.unsupported", { fs: fsName(d.fstype) }) : d.open ? t(d.writable ? "admin.sto.openRw" : "admin.sto.openRo") : t("admin.sto.closed");
      return h("div.row.item",
        h("div.open", h("span.lico" + (d.supported ? "" : ".warn"), icon(d.supported ? "box" : "warn")),
          h("div.tx", h("b", name), h("small", [d.label ? d.id : null, d.fstype ? fsName(d.fstype) : null, d.size_bytes != null ? bytesText(d.size_bytes) : null, state].filter(Boolean).join(" · ")))),
        h("div.acts",
          !d.open && d.supported && !d.busy && holds("content.install") ? btn(t("admin.sto.open"), "book", () => act(`/drives/${enc(d.id)}/mount`, {}, "admin.sto.opened", name)) : null,
          !d.open && d.supported && !d.busy && holds("backup.manage") ? btn(t("admin.sto.openBackup"), "shield", () => act(`/drives/${enc(d.id)}/mount`, { for_backup: true }, "admin.sto.opened", name)) : null,
          d.open && holds("content.install") ? btn(t("admin.sto.eject"), "up", () => act(`/drives/${enc(d.id)}/eject`, {}, "admin.sto.ejected", name)) : null));
    };
    return [
      head(t("admin.storage")),
      h("p.muted", t("admin.sto.more")),
      h("div.stats",
        stat(t("admin.sto.free"), sp.free_bytes != null ? bytesText(sp.free_bytes) : t("admin.svc.unknown"), sp.total_bytes && sp.free_bytes / sp.total_bytes < 0.1 ? "warn" : null),
        stat(t("admin.sto.packs"), bytesText(sp.packs_bytes || 0)),
        stat(t("admin.sto.packData"), bytesText(sp.pack_data_bytes || 0)),
        stat(t("admin.sto.addons"), bytesText(sp.addon_bytes || 0)),
        other != null ? stat(t("admin.sto.system"), bytesText(other)) : null),
      card(t("admin.drives"), (r.drives || []).length ? h("div.rows", r.drives.map(row)) : h("p.muted", t("admin.sto.noDrives")),
        h("p.muted", t("admin.sto.formats"))),
    ];
  },

  // the box's clock and time zone, set from this device; restart and shut down
  async power({ redraw }) {
    const c = await get("/clock");
    const zones = c.time_zones || [];
    const mine = (() => { try { return Intl.DateTimeFormat().resolvedOptions().timeZone; } catch { return null; } })();
    const at = (unix, zone) => { try { return new Date(unix * 1000).toLocaleString(undefined, { timeZone: zone || undefined, dateStyle: "medium", timeStyle: "short" }); } catch { return new Date(unix * 1000).toLocaleString(); } };
    const off = c.now_unix - Date.now() / 1000;
    const set = async (body, okKey) => {
      try { await change("POST", "/clock", body, { working: t("admin.pow.setting") }); toast(t(okKey)); redraw(); } catch (e) { failed(e); }
    };
    const useMine = () => set({ unix_seconds: Math.round(Date.now() / 1000), ...(mine && zones.includes(mine) && mine !== c.time_zone ? { time_zone: mine } : {}) }, "admin.pow.timeSet");
    const pickZone = async () => {
      const v = await form({ title: t("admin.pow.zone"), ok: t("save"),
        fields: [{ key: "zone", type: "select", label: t("admin.pow.zone"), options: zones.map((z) => [z, z.replace(/_/g, " ")]), value: c.time_zone }] });
      if (v?.zone && v.zone !== c.time_zone) set({ time_zone: v.zone }, "admin.pow.zoneSet");
    };
    const power = (what) => async () => {
      const sure = await ask({ title: t("admin.pow." + what), more: t("admin.pow." + what + ".more"), ok: t("admin.pow." + what), danger: true });
      if (!sure) return;
      try {
        if (await change("POST", "/power", { what }) == null) return;
        toast(t("admin.pow." + what + ".done"));
      } catch (e) { failed(e); }
    };
    const wrong = clockWrong(c);
    return [
      head(t("admin.power")),
      h("p.muted", t("admin.pow.more")),
      card(t("admin.pow.time"),
        wrong ? h("div.note.warn", icon("warn"), h("div.sp", t("admin.pow.wrong"))) : null,
        h("dl.kv",
          h("dt", t("admin.pow.onBox")), h("dd", at(c.now_unix, c.time_zone)),
          h("dt", t("admin.pow.onDevice")), h("dd", at(Date.now() / 1000, c.time_zone)),
          h("dt", t("admin.pow.zone")), h("dd", (c.time_zone || t("admin.none")).replace(/_/g, " ")),
          h("dt", t("admin.pow.source")), h("dd", t(c.ntp_synchronized ? "admin.pow.source.net" : c.ntp_on ? "admin.pow.source.waiting" : "admin.pow.source.none"))),
        h("div.acts",
          c.ntp_synchronized ? null : btn(t("admin.pow.useMine"), "clock", useMine, Math.abs(off) > 60 ? ".primary" : ""),
          zones.length ? btn(t("admin.pow.changeZone"), "globe", pickZone) : null),
        h("p.muted", t(c.ntp_synchronized ? "admin.pow.net.more" : "admin.pow.useMine.more"))),
      card(t("admin.pow.power"),
        h("p.muted", t("admin.pow.power.more")),
        h("div.acts", btn(t("admin.pow.restart"), "reload", power("restart")), btn(t("admin.pow.shut_down"), "power", power("shut_down"), ".danger"))),
    ];
  },

  // other boxes on the same network: pair with the code one shows, then see how each is
  async boxes({ redraw }) {
    const [r, svcList] = await Promise.all([get("/fleet"), holds("admin.console") ? get("/services").catch(() => null) : null]);
    // the base services are the same on every box: their names in words
    const titles = Object.fromEntries(((svcList || {}).services || []).map((s) => [s.name, s.title]));
    // how a paired box is, from its health history (docs/fleet.md §3.5)
    const healthOf = (hl) => {
      if (!hl) return null;
      const bits = [];
      if (hl.stopped_now?.length) bits.push(t("admin.fleet.health.stopped", { names: hl.stopped_now.map((n) => titles[n] || n).join(", ") }));
      else if (hl.running) bits.push(t("admin.fleet.health.ok"));
      if (!hl.running) bits.push(t("admin.fleet.health.notWatched"));
      if (hl.temperature_c != null) bits.push(t("admin.svc.degrees", { n: Math.round(hl.temperature_c) }));
      if (hl.throttled) bits.push(t("admin.svc.throttled.yes"));
      if (hl.restarts_today) bits.push(t("admin.fleet.health.restarts", { n: hl.restarts_today }));
      const bad = !!hl.stopped_now?.length || !hl.running || !!hl.throttled;
      return [h("span.dot." + (bad ? "warn" : "ok")), " ", bits.join(" · ")];
    };
    const me = r.box || {};
    const sees = (r.peers || []).filter((p) => p.direction === "sees");
    const seenBy = (r.peers || []).filter((p) => p.direction === "seen_by");
    const rename = async () => {
      const v = await form({ title: t("admin.fleet.rename"), ok: t("save"),
        fields: [{ key: "name", label: t("admin.fleet.name"), value: me.name, help: t("admin.fleet.name.help") }],
        check: (x) => (!x.name.trim() ? t("admin.fleet.name.none") : x.name.trim().length > 60 ? t("admin.fleet.name.long") : "") });
      if (!v) return;
      try { await change("PUT", "/fleet/name", { name: v.name.trim() }); redraw(); } catch (e) { failed(e); }
    };
    const makeCode = async () => { try { await change("POST", "/fleet/pairing-code"); redraw(); } catch (e) { failed(e); } };
    const stopCode = async () => { try { await change("DELETE", "/fleet/pairing-code"); redraw(); } catch (e) { failed(e); } };
    const pair = async () => {
      const v = await form({ title: t("admin.fleet.pair"), more: t("admin.fleet.pair.more"), ok: t("admin.fleet.pair.ok"),
        fields: [{ key: "address", label: t("admin.fleet.address"), placeholder: "192.168.4.2", help: t("admin.fleet.address.help") },
          { key: "code", label: t("admin.fleet.code"), placeholder: "123456", inputmode: "numeric", autocomplete: "one-time-code" }],
        check: (x) => (!x.address.trim() ? t("admin.fleet.address.none") : !/^\d{6}$/.test(x.code.trim()) ? t("admin.fleet.code.bad") : "") });
      if (!v) return;
      try {
        const p = await change("POST", "/fleet/peers", { address: v.address.trim(), code: v.code.trim() }, { working: t("admin.fleet.pairing") });
        if (p == null) return;
        toast(t("admin.fleet.paired", { name: p.name }));
        redraw();
      } catch (e) { failed(e); }
    };
    const unpair = (p) => async () => {
      const sure = await ask({ title: t("admin.fleet.unpair.ask", { name: p.name }), more: t(p.direction === "sees" ? "admin.fleet.unpair.more" : "admin.fleet.unpair.seenBy"), ok: t("admin.fleet.unpair"), danger: true });
      if (!sure) return;
      try { if (await change("DELETE", `/fleet/peers/${enc(p.id)}`) == null) return; toast(t("admin.fleet.unpaired", { name: p.name })); redraw(); } catch (e) { failed(e); }
    };
    // each box this one sees is asked once, as the page opens
    const peerRow = (p) => {
      const line = h("small", t("admin.fleet.asking"));
      const facts = h("div.facts");
      const show = (live) => {
        const s = live.status || {};
        const state = live.state === "answering" ? ["ok", t("admin.fleet.answering")]
          : live.state === "unpaired_by_other" ? ["warn", t("admin.fleet.unpairedThere")]
          : live.state === "unreachable" ? ["warn", t("admin.fleet.unreachable")] : ["warn", live.detail || t("admin.fleet.refused")];
        fill(line, h("span.dot." + state[0]), " ", state[1], live.last_seen ? " · " + t("admin.fleet.lastSeen", { when: when(live.last_seen) }) : "", " · ", p.address);
        const off = s.now_unix ? Math.abs(s.now_unix - Date.now() / 1000) : 0;
        fill(facts, s.version ? h("dl.kv",
          h("dt", t("admin.fleet.version")), h("dd", t("admin.upd.name", { v: s.version })),
          h("dt", t("admin.packs")), h("dd", String(s.packs ?? 0)),
          s.health ? h("dt", t("admin.fleet.health")) : null, s.health ? h("dd.health", healthOf(s.health)) : null,
          // a box older than this one does not say (fleet §3.5)
          "last_backup" in s ? h("dt", t("admin.lastBackup")) : null,
          "last_backup" in s ? h("dd.backup", s.last_backup ? backupWhen(s.last_backup) : h("span", h("span.dot.warn"), " ", t("admin.never"))) : null,
          s.storage ? h("dt", t("admin.storage")) : null, s.storage ? h("dd", t("admin.fleet.free", { free: bytesText(s.storage.free_bytes), total: bytesText(s.storage.total_bytes) })) : null,
          s.capability?.profile ? h("dt", t("admin.cap.profile")) : null, s.capability?.profile ? h("dd", t("admin.cap.profile." + s.capability.profile)) : null,
          off > 300 ? h("dt", t("admin.fleet.clock")) : null, off > 300 ? h("dd", t("admin.fleet.clockOff")) : null) : null);
      };
      show({ state: "asking", status: p.status, last_seen: p.last_seen });
      fill(line, t("admin.fleet.asking"));
      get(`/fleet/peers/${enc(p.id)}/status`).then(show, (e) => fill(line, h("span.dot.warn"), " ", e.title || t("admin.fleet.unreachable")));
      return h("div.row.item.peer",
        h("div.open", h("span.lico", icon("boxes")), h("div.tx", h("b", p.name), line, facts)),
        h("div.acts", btn(t("admin.fleet.unpair"), "x", unpair(p))));
    };
    const code = r.pairing_code;
    const left = code ? Math.max(0, Math.round((code.expires_at * 1000 - Date.now()) / 60000)) : 0;
    return [
      head(t("admin.boxes"), btn(t("admin.fleet.pair"), "plus", pair, ".primary")),
      h("p.muted", t("admin.fleet.more")),
      card(t("admin.fleet.this"),
        h("dl.kv", h("dt", t("admin.fleet.name")), h("dd", me.name), h("dt", t("trust.fingerprint")), h("dd.mono.fp", me.ca_fingerprint || t("admin.none"))),
        code ? h("div.pcode", h("small", t("admin.fleet.code.show")), h("b.mono", { "aria-label": code.code.split("").join(" ") }, code.code.slice(0, 3) + " " + code.code.slice(3)),
          h("small.muted", t("admin.fleet.code.left", { n: left, tries: code.tries_left }))) : null,
        h("div.acts", btn(t("admin.fleet.rename"), "edit", rename),
          code ? btn(t("admin.fleet.code.stop"), "x", stopCode) : btn(t("admin.fleet.code.make"), "key", makeCode))),
      card(t("admin.fleet.sees", { n: sees.length }), sees.length ? h("div.rows", sees.map(peerRow)) : empty("boxes", t("admin.fleet.none"), t("admin.fleet.none.more"))),
      seenBy.length ? card(t("admin.fleet.seenBy", { n: seenBy.length }), h("p.muted", t("admin.fleet.seenBy.more")),
        h("div.rows", seenBy.map((p) => h("div.row.item",
          h("div.open", h("span.lico", icon("eye")), h("div.tx", h("b", p.name), h("small", t("admin.fleet.pairedAt", { when: when(p.paired_at) }) + (p.last_seen ? " · " + t("admin.fleet.askedAt", { when: when(p.last_seen) }) : "")))),
          h("div.acts", btn(t("admin.fleet.unpair"), "x", unpair(p))))))) : null,
      card(t("admin.fleet.only"), h("p.muted", t("admin.fleet.only.more"))),
    ];
  },

  // what everyone sees first: packs featured in the admin's order, and one notice
  // "Set up this box" (base-addons-admin §8): one step at a time, each done
  // with the same action as its own section, any step skipped for later; the
  // admin's own password comes last, because changing it signs them in again
  async guide({ redraw, go }) {
    const [status, audit, sec, fleet] = await Promise.all([
      get("/status"),
      get("/audit").catch(() => ({ entries: [] })),
      get("/security/sessions").catch(() => null),
      holds("fleet.manage") ? get("/fleet").catch(() => null) : null,
    ]);
    const log = audit.entries || [];
    const did = (a) => log.some((e) => e.action === a && e.result === "ok");
    const steps = [
      { key: "welcome", ico: "logo", done: null },
      fleet ? { key: "name", ico: "edit", done: fleet.box?.name && fleet.box.name !== "DeltOS box", value: fleet.box?.name,
        act: [t("admin.wiz.name.do"), async () => {
          const v = await form({ title: t("admin.wiz.name"), ok: t("save"), fields: [{ key: "name", label: t("admin.fleet.name"), value: fleet.box?.name === "DeltOS box" ? "" : fleet.box?.name, help: t("admin.fleet.name.help") }],
            check: (x) => (!x.name.trim() ? t("admin.fleet.name.none") : x.name.trim().length > 60 ? t("admin.fleet.name.long") : "") });
          if (v) { try { await change("PUT", "/fleet/name", { name: v.name.trim() }); next(); } catch (e) { failed(e); } }
        }] } : null,
      holds("network.configure") ? { key: "wifi", ico: "wifi", done: did("configure_ap"), act: [t("admin.wiz.wifi.do"), async () => { if (await changeHotspot()) next(); }] } : null,
      { key: "cert", ico: "lock", done: !!ctx.session.secure, act: [t("admin.wiz.cert.do"), () => go("security")] },
      { key: "packs", ico: "book", done: (status.packs ?? 0) > 0, act: [t("admin.wiz.packs.do"), () => go("library")] },
      sec ? { key: "admin", ico: "people", done: sec.password_admins > 1, act: [t("admin.wiz.admin.do"), () => go("people")] } : null,
      holds("backup.manage") ? { key: "backup", ico: "shield", done: did("start_backup"), act: [t("admin.wiz.backup.do"), () => go("backups")] } : null,
      sec ? { key: "password", ico: "key", done: !sec.setup_password } : null,
      { key: "ready", ico: "check", done: null },
    ].filter(Boolean);
    const work = steps.filter((x) => x.done != null);
    const left = work.filter((x) => !x.done).length;
    if (wizAt == null || wizAt >= steps.length) wizAt = 0;
    const step = steps[wizAt];
    const next = () => { wizAt = Math.min(wizAt + 1, steps.length - 1); redraw(); };
    const back = () => { wizAt = Math.max(wizAt - 1, 0); redraw(); };
    let body;
    if (step.key === "password") {
      // the same change as Settings: every session of the admin ends, this one too
      const cur1 = h("input.field", { type: "password", autocomplete: "current-password", id: "wizcur" });
      const new1 = h("input.field", { type: "password", autocomplete: "new-password", id: "wiznew" });
      const msg = h("p.err", { role: "alert" });
      body = step.done ? h("p", h("span.dot.ok"), " ", t("admin.wiz.done")) : h("form.wizpw", { onsubmit: async (e) => {
        e.preventDefault();
        try {
          await api("PUT", "/me/password", { current_password: cur1.value, new_password: new1.value });
          toast(t("admin.wiz.password.changed"));
          setTimeout(() => location.replace(location.pathname), 1500);
        } catch (e2) { msg.textContent = e2.code === "sign_in_failed" ? t("err.signin") : (e2.detail || e2.title || t("err.signin")); }
      } }, h("label", { for: "wizcur" }, t("settings.password.current")), cur1, h("label", { for: "wiznew" }, t("settings.password.new")), new1,
      h("p.muted", t("settings.password.more")), msg, h("div.acts", h("button.btn.primary", { type: "submit" }, icon("key"), t("admin.wiz.password.do"))));
    } else if (step.key === "ready") {
      body = [h("p", t(left ? "admin.wiz.ready.some" : "admin.wiz.ready.all", { n: left })),
        h("ul.wizcan", [t("admin.wiz.can.read", { n: status.packs ?? 0 }), t("admin.wiz.can.join"), t("admin.wiz.can.people")].map((x) => h("li", icon("check"), x))),
        h("div.acts", btn(t("admin.wiz.toOverview"), "home", () => go("overview"), ".primary"))];
    } else {
      body = [step.done ? h("p", h("span.dot.ok"), " ", t("admin.wiz.done")) : null,
        step.act && !step.done ? h("div.acts", btn(step.act[0], step.ico, step.act[1], ".primary")) : null];
    }
    return [
      head(t("admin.guide")),
      h("ol.wizsteps", { "aria-label": t("admin.wiz.steps") }, steps.map((x, i) => h("li", { "aria-current": i === wizAt ? "step" : null, class: x.done ? "done" : null },
        h("button", { type: "button", onclick: () => { wizAt = i; redraw(); }, "aria-label": t("admin.wiz." + x.key) + (x.done ? " · " + t("admin.setup.done") : "") }, x.done ? icon("check") : String(i + 1))))),
      card(null,
        h("div.wizhead", h("span.lico" + (step.done ? ".ok" : ""), icon(step.ico)), h("div", h("small.muted", t("admin.wiz.of", { n: wizAt + 1, total: steps.length })), h("h3", t("admin.wiz." + step.key)))),
        h("p.muted", t("admin.wiz." + step.key + ".more")),
        body,
        h("div.wiznav",
          wizAt > 0 ? btn(t("admin.wiz.back"), "back", back) : h("span"),
          wizAt < steps.length - 1 ? btn(t(step.done === false ? "admin.wiz.skip" : "admin.wiz.next"), "fwd", next, step.done === false ? "" : ".primary") : null)),
    ];
  },

  async home({ redraw }) {
    // the classes need admin.console; someone holding only content.install
    // still sets a notice for everyone or for those who sign in
    const [r, packs, classes] = await Promise.all([get("/home"), loadPacks(), holds("admin.console") ? get("/classes").catch(() => ({ items: [] })) : { items: [] }]);
    const s = r.settings || { featured: [], notice: null };
    const byUuid = new Map((packs || []).map((p) => [p.archive_uuid, p]));
    const featured = (s.featured || []).filter((id) => byUuid.has(id));
    const keepNotice = (n) => (n ? { text: n.text, audience: n.audience, class: n.class ?? null, until: n.until && n.until > Date.now() / 1000 ? n.until : null } : null);
    // one choice for who sees it: everyone, those who sign in, or one class
    const AUD = [["everyone", t("admin.home.audience.everyone")], ["signed_in", t("admin.home.audience.signed_in")],
      ...(classes.items || []).map((k) => ["class:" + k.name, t("admin.home.audience.class", { c: k.name })])];
    if (s.notice?.audience === "class" && !AUD.some(([v]) => v === "class:" + s.notice.class)) AUD.push(["class:" + s.notice.class, t("admin.home.audience.class", { c: s.notice.class })]);
    const audText = (n) => (n.audience === "class" ? t("admin.home.audience.class", { c: n.class }) : t("admin.home.audience." + n.audience));
    const save = async (next, okKey) => {
      try { await change("PUT", "/home", next); toast(t(okKey)); redraw(); } catch (e) { failed(e); }
    };
    const putFeatured = (list) => save({ featured: list, notice: keepNotice(s.notice) }, "admin.home.saved");
    const move = (i, d) => () => { const l = featured.slice(); [l[i], l[i + d]] = [l[i + d], l[i]]; putFeatured(l); };
    const add = async () => {
      const left = (packs || []).filter((p) => !featured.includes(p.archive_uuid));
      const v = await form({ title: t("admin.home.add"), ok: t("admin.home.add.ok"),
        fields: [{ key: "pack", type: "select", label: t("admin.home.pack"), options: left.map((p) => [p.archive_uuid, p.name]), value: left[0]?.archive_uuid }] });
      if (v?.pack) putFeatured([...featured, v.pack]);
    };
    const DAYS = [["0", t("admin.home.until.none")], ["1", t("admin.home.until.day")], ["7", t("admin.home.until.week")], ["30", t("admin.home.until.month")]];
    const editNotice = async () => {
      const v = await form({ title: t("admin.home.notice"), more: t("admin.home.notice.more"), ok: t("save"),
        fields: [{ key: "text", label: t("admin.home.notice.text"), value: s.notice?.text || "", help: t("admin.home.notice.help") },
          { key: "audience", type: "select", label: t("admin.home.audience"), options: AUD, value: s.notice ? (s.notice.audience === "class" ? "class:" + s.notice.class : s.notice.audience) : "everyone" },
          { key: "days", type: "select", label: t("admin.home.until"), options: DAYS, value: "0" }],
        check: (x) => (!x.text.trim() ? t("admin.home.notice.none") : x.text.trim().length > 200 ? t("admin.home.notice.long") : "") });
      if (!v) return;
      const until = v.days === "0" ? null : Math.round(Date.now() / 1000) + Number(v.days) * 86400;
      const forClass = v.audience.startsWith("class:");
      save({ featured, notice: { text: v.text.trim(), audience: forClass ? "class" : v.audience, class: forClass ? v.audience.slice(6) : null, until } }, "admin.home.noticeSaved");
    };
    const removeNotice = () => save({ featured, notice: null }, "admin.home.noticeRemoved");
    const n = s.notice;
    return [
      head(t("admin.home")),
      h("p.muted", t("admin.home.more")),
      card(t("admin.home.notice"),
        n ? h("div.notice.preview", icon("note"), h("div.sp", h("p", n.text),
          h("small.muted", [audText(n), n.until ? t("admin.home.untilWhen", { when: new Date(n.until * 1000).toLocaleString() }) : t("admin.home.until.none")].join(" · ")))) : h("p.muted", t("admin.home.notice.empty")),
        h("div.acts", btn(t(n ? "admin.home.notice.change" : "admin.home.notice.add"), "note", editNotice, n ? "" : ".primary"),
          n ? btn(t("admin.home.notice.remove"), "trash", removeNotice) : null)),
      card(t("admin.home.featured", { n: featured.length, max: 6 }),
        h("p.muted", t("admin.home.featured.more")),
        featured.length ? h("div.rows", featured.map((id, i) => {
          const p = byUuid.get(id);
          return h("div.row.item",
            h("div.open", h("span.lico", icon("book")), h("div.tx", h("b", p.name), h("small", p.guest_accessible ? t("admin.home.guestToo") : t("admin.home.signedInOnly")))),
            h("div.acts",
              i > 0 ? h("button.btn", { type: "button", onclick: move(i, -1), "aria-label": t("admin.home.up", { name: p.name }), title: t("admin.home.up", { name: p.name }) }, icon("up")) : null,
              i < featured.length - 1 ? h("button.btn", { type: "button", onclick: move(i, 1), "aria-label": t("admin.home.down", { name: p.name }), title: t("admin.home.down", { name: p.name }) }, icon("down")) : null,
              btn(t("admin.home.unfeature"), "x", () => putFeatured(featured.filter((x) => x !== id)))));
        })) : h("p.muted", t("admin.home.featured.none")),
        featured.length < 6 && (packs || []).length > featured.length ? h("div.acts", btn(t("admin.home.add"), "plus", add)) : null),
    ];
  },

  async backups({ redraw }) {
    const drives = (await get("/drives")).drives || [];
    const opts = drives.map((d) => [d.id, `${d.id}${d.free_bytes != null ? " · " + t("admin.free", { size: bytesText(d.free_bytes) }) : ""}${d.writable ? "" : " · " + t("admin.readOnly")}`]);
    // a backup's summary stays on screen while the page redraws to list it
    const out = h("div.backupout", lastMade);
    lastMade = null;
    const make = btn(t("admin.backup.make"), "shield", async () => {
      const v = await form({ title: t("admin.backup.make"), more: t("admin.backup.more"), ok: t("admin.backup.go"),
        fields: [{ key: "drive", type: "select", label: t("admin.drive"), options: opts.filter((_, i) => drives[i].writable), value: drives.find((d) => d.writable)?.id },
          { key: "passphrase", type: "password", label: t("admin.passphrase"), help: t("admin.passphrase.help") },
          { key: "again", type: "password", label: t("admin.passphrase.again") }],
        check: (x) => (!x.drive ? t("admin.drive.none") : x.passphrase.length < 10 ? t("admin.passphrase.short") : x.passphrase !== x.again ? t("admin.passphrase.differ") : "") });
      if (!v) return;
      try {
        const r = await change("POST", "/backups", { drive: v.drive, passphrase: v.passphrase }, { working: t("admin.backup.working") });
        const c = r?.created || {};
        toast(t("admin.backup.done"), { more: c.backup_id || "" });
        lastMade = card(t("admin.backup.done"), h("dl.kv", h("dt", t("admin.backup.file")), h("dd.mono", c.backup_id || ""), h("dt", t("admin.drive")), h("dd", v.drive),
          h("dt", t("admin.size")), h("dd", bytesText(c.bytes || 0)), h("dt", t("admin.backup.packs")), h("dd", String(c.packs_listed ?? 0))),
          h("p.muted", t("admin.backup.keep")));
        redraw();
      } catch (e) { failed(e); }
    }, ".primary");
    const found = drives.flatMap((d) => (d.backups || []).map((b) => ({ ...b, drive: d.id })));
    const restore = btn(t("admin.restore"), "back", async () => {
      const v = await form({ title: t("admin.restore"), more: t("admin.restore.more"), ok: t("admin.restore.review"),
        fields: [{ key: "pick", type: "select", label: t("admin.backup.file"), options: found.map((b, i) => [String(i), `${madeText(b.made)} · ${b.drive} · ${bytesText(b.bytes)}`]), value: "0" },
          { key: "passphrase", type: "password", label: t("admin.passphrase") }],
        check: (x) => (!x.passphrase ? t("admin.passphrase.none") : "") });
      if (!v) return;
      const b = found[Number(v.pick)];
      v.drive = b.drive; v.file = b.backup_id;
      let review;
      try { review = (await change("POST", `/backups/${enc(v.file.trim())}/review`, { drive: v.drive, passphrase: v.passphrase }, { working: t("admin.restore.reading") }))?.review; } catch (e) { return failed(e); }
      if (!review) return;
      fill(out, card(t("admin.restore.whatChanges"),
        h("dl.kv",
          h("dt", t("admin.backup.file")), h("dd.mono", review.backup_id),
          h("dt", t("admin.restore.made")), h("dd", when(review.created_at)),
          h("dt", t("admin.restore.people")), h("dd", review.people ? t("admin.restore.peopleCount", { n: review.people.profiles }) + (review.people.admins?.length ? " · " + t("admin.restore.admins", { names: review.people.admins.join(", ") }) : "") : t("admin.none")),
          h("dt", t("admin.restore.packs")), h("dd", t("admin.restore.packsCount", { n: (review.packs || []).length, missing: (review.packs || []).filter((p) => !p.present).length })),
          h("dt", t("admin.restore.network")), h("dd", review.network?.ssid ? `${review.network.ssid}${review.network.country ? " · " + review.network.country : ""}` : t("admin.none")),
          h("dt", t("admin.restore.cert")), h("dd", !review.ca_fingerprint ? t("admin.none") : review.ca_fingerprint === review.current_ca_fingerprint ? t("admin.restore.cert.same") : t("admin.restore.cert.differs"))),
        (review.warnings || []).length ? h("div.rows", review.warnings.map((w) => h("div.notice", icon("warn"), h("span", w)))) : null,
        h("div.acts", btn(t("admin.restore.do"), "back", async () => {
          if (!(await ask({ title: t("admin.restore.ask"), more: t("admin.restore.ask.more"), ok: t("admin.restore.do"), danger: true }))) return;
          try { if (await change("POST", `/backups/${enc(review.backup_id)}/restore`, { review_id: review.review_id, review_digest: review.review_digest }, { working: t("admin.restore.working") })) toast(t("admin.restore.done")); } catch (e) { failed(e); }
        }, ".dangerfill"))));
    });
    return [
      head(t("admin.backups"), make),
      card(t("admin.drives"), drives.length
        ? h("div.rows", drives.map((d) => h("div.row", h("span.lico", icon("box")), h("div.tx", h("b", d.id), h("small", [d.free_bytes != null ? t("admin.free", { size: bytesText(d.free_bytes) }) : null, d.writable ? null : t("admin.readOnly")].filter(Boolean).join(" · "))))))
        : empty("box", t("admin.noDrives"), t("admin.noDrives.more"))),
      card(t("admin.restore"), h("p.muted", t("admin.restore.explain")),
        found.length
          ? [h("div.rows", found.map((b) => h("div.row", h("span.lico", icon("shield")), h("div.tx", h("b", madeText(b.made)), h("small.mono", `${b.backup_id} · ${b.drive} · ${bytesText(b.bytes)}`))))), h("div", restore)]
          : empty("shield", t("admin.restore.none"), t("admin.restore.none.more"))),
      out,
    ];
  },

  // the secure sessions open now, the certificate, and how long sign-ins last
  async security({ redraw, go }) {
    const [r, c] = await Promise.all([get("/security/sessions"), get("/certificate").catch(() => null)]);
    const L = r.lengths || {};
    const dur = (secs) => {
      const [n, u] = secs % 86400 === 0 ? [secs / 86400, "day"] : secs % 3600 === 0 ? [secs / 3600, "hour"] : [Math.round(secs / 60), "minute"];
      return t("admin.sec.dur." + u, { n });
    };
    const sessionRow = (x) => h("div.row.item",
      h("div.open", h("span.lico", icon(x.kiosk ? "home" : "user")),
        h("div.tx", h("b", x.display_name, x.this_session ? h("span.tag", t("admin.sec.thisDevice")) : null),
          h("small", [
            t(x.kiosk ? "admin.sec.onScreen" : "admin.sec.onDevice"),
            " · ", t("admin.sec.started", { when: when(x.started_at) }),
            " · ", t("admin.sec.active", { when: when(x.last_active) }),
          ]))),
      x.this_session ? null : h("div.acts", btn(t("admin.sec.end"), "out", async () => {
        if (!(await ask({ title: t("admin.sec.end.ask", { name: x.display_name }), more: t("admin.sec.end.more"), ok: t("admin.sec.end") }))) return;
        try { await change("DELETE", `/security/sessions/${enc(x.session_id)}`); toast(t("admin.sec.ended", { name: x.display_name })); redraw(); } catch (err) { failed(err); }
      })));
    return [
      head(t("admin.security")),
      h("p.muted", t("admin.sec.more")),
      r.password_admins < 2 ? h("div.note.warn", icon("warn"), h("div.sp", h("b", t("admin.sec.oneAdmin")), h("div.muted", t("admin.sec.oneAdmin.more"))),
        btn(t("admin.sec.addAdmin"), "people", () => go("people"))) : null,
      card(t("admin.sec.sessions", { n: r.sessions.length }), r.sessions.length ? h("div.rows", r.sessions.map(sessionRow)) : h("p.muted", t("admin.sec.none"))),
      card(t("trust.title"), h("p.muted", t("admin.sec.cert.more")),
        c ? h("dl.kv", h("dt", t("trust.fingerprint")), h("dd.mono.fp", c.fingerprint_sha256)) : h("p.muted", t("trust.none")),
        c ? h("p", h("a.btn", { href: c.download, download: "deltos-box-ca.crt" }, icon("download"), t("trust.download"))) : null),
      card(t("admin.sec.lengths"), h("dl.kv",
        h("dt", t("admin.sec.len.secure")), h("dd", t("admin.sec.len.value", { idle: dur(L.secure_idle_seconds), most: dur(L.secure_absolute_seconds) })),
        h("dt", t("admin.sec.len.plain")), h("dd", t("admin.sec.len.value", { idle: dur(L.plain_idle_seconds), most: dur(L.plain_absolute_seconds) })),
        h("dt", t("admin.sec.len.kiosk")), h("dd", t("admin.sec.len.value", { idle: dur(L.kiosk_idle_seconds), most: dur(L.kiosk_absolute_seconds) })),
        h("dt", t("admin.sec.len.device")), h("dd", t("admin.sec.len.device.value", { unused: dur(L.device_unused_seconds), most: dur(L.device_absolute_seconds) })),
        h("dt", t("admin.sec.len.card")), h("dd", dur(L.card_valid_seconds))),
        h("p.muted", t("admin.sec.lengths.more"))),
    ];
  },

  // DeltOS's own programs: the release running, the one kept, updates on drives
  async updates({ redraw, go }) {
    const r = await get("/updates");
    const drive = (src) => src.split("/")[0].replace(/^drive-/, "");
    const apply = (u) => async () => {
      const sure = await ask({ title: t("admin.upd.apply", { v: u.version }), more: [u.notes, t("admin.upd.apply.more")].filter(Boolean).join("\n\n"), ok: t("admin.upd.apply.ok") });
      if (!sure) return;
      try {
        if (await change("POST", "/updates", { source: u.source }, { working: t("admin.upd.working") }) == null) return;
        toast(t("admin.upd.done", { v: u.version }), { more: t("admin.upd.restarting") });
        setTimeout(redraw, 8000);
      } catch (e) { failed(e); }
    };
    const back = async () => {
      const sure = await ask({ title: t("admin.upd.back", { v: r.previous }), more: t("admin.upd.back.more"), ok: t("admin.upd.back.ok"), danger: true });
      if (!sure) return;
      try {
        if (await change("POST", "/updates/rollback", {}) == null) return;
        toast(t("admin.upd.backDone", { v: r.previous }), { more: t("admin.upd.restarting") });
        setTimeout(redraw, 8000);
      } catch (e) { failed(e); }
    };
    const row = (u) => {
      const state = !u.signed ? t("admin.upd.unsigned") : u.problem ? u.problem : !u.newer ? t("admin.upd.older") : t("admin.upd.ready");
      return h("div.row.item.upd",
        h("div.open", h("span.lico" + (u.signed && !u.problem ? "" : ".warn"), icon(u.signed && !u.problem ? "download" : "warn")),
          h("div.tx", h("b", u.version ? t("admin.upd.name", { v: u.version }) : u.source.split("/").pop()),
            h("small", [t("admin.upd.on", { drive: drive(u.source) }), bytesText(u.bytes), state].join(" · ")),
            u.notes ? h("p.muted.notes", u.notes) : null)),
        h("div.acts", u.signed && u.newer && !u.problem ? btn(t("admin.upd.install"), "download", apply(u), ".primary") : null));
    };
    const list = r.updates || [];
    return [
      head(t("admin.updates")),
      h("p.muted", t("admin.upd.more")),
      r.problem ? h("div.note.warn", icon("warn"), h("div.sp", r.problem)) : null,
      card(t("admin.upd.box"), h("dl.kv",
        h("dt", t("admin.upd.running")), h("dd", r.current ? t("admin.upd.name", { v: r.current }) : t("admin.svc.unknown")),
        h("dt", t("admin.upd.kept")), h("dd", r.previous ? t("admin.upd.name", { v: r.previous }) : t("admin.upd.keptNone"))),
        r.previous ? h("div.acts", btn(t("admin.upd.back", { v: r.previous }), "back", back, ".danger")) : null),
      card(t("admin.upd.found"), list.length ? h("div.rows", list.map(row))
        : h("div", h("p.muted", t("admin.upd.none")), holds("admin.console") ? h("div.acts", btn(t("admin.storage"), "box", () => go("storage"))) : null)),
    ];
  },

  async activity({ go }) {
    const log = ((await get("/audit")).entries || []).slice().reverse();
    return [head(t("admin.activity"), btn(t("admin.toDrive.activity"), "download", () => saveToDrive("activity", go))),
      h("p.muted", t("admin.activity.more")), log.length ? activityRows(log) : empty("clock", t("admin.noActivity"))];
  },

  async about({ go }) {
    const [s, c] = await Promise.all([get("/status"), get("/certificate").catch(() => null)]);
    return [
      head(t("admin.about")),
      card(null, h("dl.kv",
        h("dt", t("about.server")), h("dd.mono", `deltd ${s.version} · API ${s.api} · WAX ${s.format}`),
        h("dt", t("admin.packs")), h("dd", String(s.packs ?? 0)),
        h("dt", t("admin.features")), h("dd", Object.entries(s.features || {}).filter(([, on]) => on).map(([k]) => k).join(", ")),
        c ? h("dt", t("trust.fingerprint")) : null, c ? h("dd.mono.fp", c.fingerprint_sha256) : null)),
      card(t("admin.cap"), measured(s.capability)),
      card(t("admin.support"), h("p.muted", t("admin.support.more")),
        h("div.acts", btn(t("admin.toDrive.support"), "download", () => saveToDrive("support-file", go)))),
      card(t("about.software"), h("p.muted", t("admin.licences.more")),
        h("div.acts", btn(t("about.software.show"), "info", () => openApp("about")))),
    ];
  },
};

/**
 * Write the support file or the action log to a drive open for writing
 * (docs/shelld.md §3.6). Nothing is sent anywhere: the admin carries it.
 */
async function saveToDrive(kind, go) {
  let drives = [];
  try { drives = ((await get("/storage")).drives || []).filter((d) => d.open && d.writable); } catch (e) { return failed(e); }
  if (!drives.length) {
    toast(t("admin.toDrive.none"), { error: true, more: t("admin.toDrive.none.more") });
    return go("storage");
  }
  let drive = drives[0].id;
  if (drives.length > 1) {
    const v = await form({ title: t(kind === "activity" ? "admin.toDrive.activity" : "admin.toDrive.support"), ok: t("admin.toDrive.ok"),
      fields: [{ key: "drive", type: "select", label: t("admin.toDrive.which"), options: drives.map((d) => [d.id, d.label || d.id]), value: drive }] });
    if (!v) return;
    drive = v.drive;
  }
  try {
    const r = await change("POST", `/drives/${enc(drive)}/${kind}`, {});
    if (r) toast(t("admin.toDrive.saved", { file: r.file }), { more: t("admin.toDrive.saved.more") });
  } catch (e) { failed(e); }
}

/**
 * The box's clock needs the admin: it is before the clock floor (a box with no
 * clock battery), or more than a day from this device's, past the day the
 * box's certificates are dated back by (docs/box-certificates.md).
 */

/** What the box measured about itself (contract §9), in plain words. */
function measured(c) {
  if (!c) return h("p.muted", t("admin.cap.none"));
  const PROFILES = ["kiosk", "classroom", "community_hub", "field_ops"];
  const yes = (b) => t(b ? "admin.cap.yes" : "admin.cap.no");
  const rows = [
    ["admin.cap.profile", PROFILES.includes(c.profile) ? t("admin.cap.profile." + c.profile) : c.profile],
    // RAM is recorded as sold, a whole number of GiB, and said the way it is sold
    ["admin.cap.ram", c.ram_bytes != null ? `${Math.round(c.ram_bytes / 2 ** 30).toLocaleString()} GB` : null],
    ["admin.cap.osRam", c.os_ram_bytes != null ? bytesText(c.os_ram_bytes) : "has_rtc" in c ? t("admin.cap.notMeasured") : null],
    ["admin.cap.storage", c.storage_bytes != null ? bytesText(c.storage_bytes) : null],
    ["admin.cap.arch", c.arch === "aarch64" ? t("admin.cap.arch.arm") : c.arch === "x86_64" ? t("admin.cap.arch.x86") : c.arch],
    ["admin.cap.gpu", c.gpu == null ? null : c.gpu === "none" ? t("admin.cap.gpu.none") : c.gpu],
    ["admin.cap.wifi", "has_wifi" in c ? (c.has_wifi ? (c.can_ap ? t("admin.cap.wifi.ap") : t("admin.cap.wifi.noAp")) : t("admin.cap.wifi.none")) : null],
    ["admin.cap.rtc", "has_rtc" in c ? yes(c.has_rtc) : null],
  ].filter(([, v]) => v != null);
  return [h("dl.kv", rows.flatMap(([k, v]) => [h("dt", t(k)), h("dd", v)])), h("p.muted", t("admin.cap.more"))];
}

// shelld's closed action list (privilege boundary §8), in plain words
const ACTIONS = ["approve_name", "remove_name", "set_address_reservation", "remove_address_reservation", "set_uplink_sharing", "configure_ap", "join_network", "leave_network",
  "start_backup", "review_backup", "restore_backup", "install_addon", "update_addon", "roll_back_addon", "remove_addon", "set_addon_running", "set_addon_folder",
  "install_pack", "remove_pack", "roll_back_pack", "restart_service", "mount_removable", "eject_removable",
  "power_box", "set_clock", "apply_update", "roll_back_update", "save_support_file", "export_activity"];

function activityRows(entries) {
  const you = ctx.session.profile_id;
  return h("div.table", { role: "table" },
    h("div.tr.th", { role: "row" }, ["admin.when", "admin.who", "admin.what", "admin.result"].map((k) => h("span", { role: "columnheader" }, t(k)))),
    entries.map((e) => h("div.tr", { role: "row" },
      h("span", { role: "cell" }, when(e.at)),
      h("span", { role: "cell" }, e.by === you ? t("admin.you") : h("span.mono", String(e.by || "").slice(0, 8))),
      h("span", { role: "cell", title: [e.action, e.args].filter(Boolean).join(" ") }, ACTIONS.includes(e.action) ? t("admin.act." + e.action) : e.action),
      h("span", { role: "cell" }, h("span.dot." + (e.result === "ok" || e.result === "started" ? "ok" : "warn")), " ", e.result === "ok" || e.result === "started" ? t("admin.result." + e.result) : e.result, e.detail ? h("small.muted", " " + e.detail) : null))));
}
