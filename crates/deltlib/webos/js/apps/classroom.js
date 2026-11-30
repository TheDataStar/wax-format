// Classroom (deltd API §6.6, §6.1): a teacher gives a class copies of their
// reading lists and sees, item by item, who in the class opened or completed
// each one, and nothing else anyone read. Teachers also look after their
// students' sign-in cards and remembered devices. A student sees the lists
// their class was given, with the ones they have opened ticked.
//
// Who teaches which class comes from the session's permissions (a grant at a
// class's scope); a student's own class from the session's class_or_group.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t, agoText, dateText } from "../i18n.js";
import { get, post, del } from "../api.js";
import { ctx, openApp, openMenu, openPage, packColour, packName, toast } from "../shell.js";
import { appIcon } from "../wm.js";
import { byId } from "../apps.js";
import { ask } from "../ask.js";
import { qrSvg } from "../qr.js";
import * as me from "../personal.js";

const TEACHING = ["lists.assign", "progress.view", "profile.manage"];
const enc = encodeURIComponent;
const secs = (v) => (v > 1e11 ? v / 1000 : v);
const day = (v) => dateText(new Date(secs(v) * 1000));

/** The classes this person teaches, and the one they belong to. */
export function classesOf(s = ctx.session) {
  const teach = {};
  for (const p of s?.permissions || []) if (p.scope && TEACHING.includes(p.permission)) (teach[p.scope] ||= new Set()).add(p.permission);
  return { teach, member: s?.class_or_group || null };
}

export function mount(win, arg) {
  win.app.width = 900;
  const { teach, member } = classesOf();
  const classes = [...new Set([...Object.keys(teach), ...(member ? [member] : [])])].sort();
  if (!me.keeps() || !classes.length) {
    fill(win.body, h("div.empty", icon("user"), h("b", t("class.none")), h("span", t("class.none.more"))));
    return;
  }
  const side = h("nav.side", { "aria-label": t("class.sections") });
  const main = h("div.scroll");
  fill(win.body, h("div.split", side, h("div.pane", main)));
  let cur = { cls: classes[0], sec: "lists", list: null };
  if (arg?.cls && classes.includes(arg.cls)) cur = { cls: arg.cls, sec: arg.sec || "lists", list: null };
  const can = (c, p) => teach[c]?.has(p) || ctx.session.all_permissions;
  const teaches = (c) => !!teach[c];

  function nav() {
    const kids = [];
    for (const c of classes) {
      kids.push(h("div.sh", t("class.name", { c })));
      const secsFor = teaches(c) ? ["lists", ...(can(c, "profile.manage") ? ["students"] : [])] : ["lists"];
      for (const s of secsFor)
        kids.push(h("button", { type: "button", "aria-current": cur.cls === c && cur.sec === s ? "page" : null, onclick: () => { cur = { cls: c, sec: s, list: null }; draw(); } },
          icon(s === "lists" ? "list" : "user"), t(s === "lists" ? (teaches(c) ? "class.lists" : "class.myLists") : "class.students")));
    }
    fill(side, kids);
  }

  const head = (title, ...right) => h("div.head", h("h2", title), h("span.sp"), right);
  const empty = (ico, b, more) => h("div.empty", icon(ico), h("b", b), h("span", more));
  const packIcon = (pack) => appIcon(byId.reader, { label: initials(packName(pack)), colour: packColour(pack) });
  const pageRow = (it, extra = null) => h("div.row.item",
    h("button.open", { type: "button", onclick: (e) => openPage(it.pack, it.path, e.currentTarget) },
      packIcon(it.pack), h("div.tx", h("b", it.title || it.path), h("small", packName(it.pack)))), extra);

  async function draw() {
    nav();
    win.setTitle(t("app.classroom"), t("class.name", { c: cur.cls }));
    fill(main, h("div.spin"));
    try {
      const body = cur.list ? await progress(cur.cls, cur.list)
        : cur.sec === "students" ? await students(cur.cls)
        : teaches(cur.cls) ? await teacherLists(cur.cls) : await studentLists(cur.cls);
      fill(main, h("div.saved", body));
    } catch (e) {
      fill(main, e.code === "secure_connection_required"
        ? empty("lock", t("class.secure"), t("class.secure.more"))
        : empty("warn", t("saved.loadFailed"), e.title || ""));
    }
  }

  // ---------- lists, as a student ----------

  async function studentLists(c) {
    const [r, hist] = await Promise.all([get(`/classes/${enc(c)}/lists`), get("/me/history?limit=100").catch(() => ({ items: [] }))]);
    const seen = new Set((hist.items || []).map((v) => v.pack + "\n" + v.path));
    const lists = r.items || [];
    if (!lists.length) return [head(t("class.myLists")), empty("list", t("class.nothingYet"), t("class.nothingYet.more"))];
    return [head(t("class.myLists")), ...lists.map((l) => h("div.hl",
      h("div.head", h("h3", l.name), h("span.sp"), h("small.muted", t("class.given", { when: day(l.assigned_at) }))),
      h("div.rows", (l.items || []).map((it) => pageRow(it, seen.has(it.pack + "\n" + it.path)
        ? h("span.tick", { "aria-label": t("class.opened"), "data-tip": t("class.opened") }, icon("check")) : null)))))];
  }

  // ---------- lists, as a teacher ----------

  async function teacherLists(c) {
    const r = await get(`/classes/${enc(c)}/lists`);
    const lists = r.items || [];
    const give = can(c, "lists.assign") ? h("button.btn.primary", { type: "button", onclick: (e) => giveMenu(c, e.currentTarget) }, icon("plus"), t("class.give")) : null;
    if (!lists.length) return [head(t("class.lists"), give), empty("list", t("class.noLists"), t("class.noLists.more"))];
    return [head(t("class.lists"), give), ...lists.map((l) => h("div.hl",
      h("div.head", h("h3", l.name), h("span.sp"), h("small.muted", t("lists.pages", { n: (l.items || []).length }) + " · " + t("class.given", { when: day(l.assigned_at) }))),
      h("div.chips",
        can(c, "progress.view") ? h("button.btn", { type: "button", onclick: () => { cur.list = l.id; draw(); } }, icon("user"), t("class.whoRead")) : null,
        can(c, "lists.assign") ? h("button.btn.danger", { type: "button", onclick: async () => {
          if (!(await ask({ title: t("class.takeBack.ask", { name: l.name }), more: t("class.takeBack.more"), ok: t("class.takeBack"), danger: true }))) return;
          try { await del(`/classes/${enc(c)}/lists/${enc(l.id)}`); toast(t("class.takenBack", { name: l.name })); draw(); } catch (e) { me.failed(e); }
        } }, icon("x"), t("class.takeBack")) : null),
      h("div.rows", (l.items || []).map((it) => pageRow(it)))))];
  }

  async function giveMenu(c, el) {
    let mine;
    try { mine = await me.myLists(); } catch (e) { return me.failed(e); }
    const r = el.getBoundingClientRect();
    if (!mine.length) {
      toast(t("class.makeListFirst"), { action: { label: t("class.openSaved"), run: () => openApp("saved", "lists") } });
      return;
    }
    openMenu(r.left, r.bottom + 4, [{ head: t("class.giveWhich") }, ...mine.map((l) => ({
      label: `${l.name} (${t("lists.pages", { n: (l.items || []).length })})`, icon: "list", disabled: !(l.items || []).length,
      run: async () => {
        try { await post(`/classes/${enc(c)}/lists`, { list_id: l.id }); toast(t("class.given.toast", { name: l.name, c }), { more: t("class.given.more") }); draw(); } catch (e) { me.failed(e); }
      },
    }))]);
  }

  async function progress(c, id) {
    const p = await get(`/classes/${enc(c)}/lists/${enc(id)}/progress`);
    const members = p.members || [];
    const n = members.length;
    const names = (who) => who.map((w) => w.display_name || "?").join(", ");
    const back = h("button.btn", { type: "button", onclick: () => { cur.list = null; draw(); } }, icon("back"), t("class.lists"));
    const rows = (p.items || []).map((it) => {
      const opened = it.opened || [], done = it.completed || [];
      const notYet = members.filter((m) => !opened.some((o) => o.profile_id === m.profile_id));
      return h("div.hl",
        h("div.head", h("button.link", { type: "button", onclick: (e) => openPage(it.pack, it.path, e.currentTarget) }, it.title || it.path), h("span.sp"), h("small.muted", packName(it.pack))),
        h("div.meter", { role: "img", "aria-label": t("class.openedBy", { k: opened.length, n }) }, h("span", { style: { width: n ? `${(100 * opened.length) / n}%` : "0" } })),
        h("p.mynote", t("class.openedBy", { k: opened.length, n }) + (opened.length ? ": " + names(opened) : "")),
        notYet.length ? h("p.muted", t("class.notYet", { names: names(notYet) })) : null,
        done.length ? h("p.mynote", t("class.completedBy", { k: done.length, n }) + ": " + names(done)) : null);
    });
    return [h("div", back), head(p.list?.name || ""), h("p.muted", t("class.progress.more")), ...rows];
  }

  // ---------- students ----------

  async function students(c) {
    const r = await get(`/classes/${enc(c)}/members`);
    const people = (r.items || []).filter((m) => m.kind === "passwordless");
    const add = h("button.btn.primary", { type: "button", onclick: async () => {
      const name = await ask({ title: t("class.addStudent"), placeholder: t("class.studentName"), ok: t("class.add"), max: 100 });
      if (!name) return;
      try {
        const p = await post("/profiles", { display_name: name, kind: "passwordless", class_or_group: c, roles: [{ role: "student" }] });
        toast(t("class.added", { name }));
        await newCard(c, { profile_id: p.profile_id, display_name: name }, false);
        draw();
      } catch (e) { me.failed(e); }
    } }, icon("plus"), t("class.addStudent"));
    if (!people.length) return [head(t("class.students"), add), empty("user", t("class.noStudents"), t("class.noStudents.more"))];
    return [head(t("class.students"), add), h("p.muted", t("class.students.more")), h("div.rows", people.map((m) =>
      h("div.row.item",
        h("div.open", h("span.av", { style: { background: `hsl(${[...m.profile_id].reduce((a, ch) => a + ch.charCodeAt(0), 0) % 360} 42% 34%)` } }, initials(m.display_name)),
          h("div.tx", h("b", m.display_name), h("small", [
            m.card_expires_at ? t("class.cardUntil", { when: day(m.card_expires_at) }) : t("class.noCard"),
            t("class.devices", { n: m.devices || 0 }),
          ].join(" · ")))),
        h("div.acts",
          h("button.btn", { type: "button", onclick: () => newCard(c, m, !!m.card_expires_at).then(draw) }, icon("card"), t("class.newCard")),
          h("button.btn", { type: "button", disabled: !m.devices, onclick: () => devices(c, m) }, icon("wifi"), t("class.devicesBtn"))))))];
  }

  async function newCard(c, m, replacing) {
    if (replacing && !(await ask({ title: t("class.newCard.ask", { name: m.display_name }), more: t("class.newCard.more"), ok: t("class.newCard") }))) return;
    let card;
    try { card = await post(`/classes/${enc(c)}/members/${enc(m.profile_id)}/sign-in-card`); } catch (e) { return me.failed(e); }
    showCard(m.display_name, card, c);
  }

  async function devices(c, m) {
    let r;
    try { r = await get(`/classes/${enc(c)}/members/${enc(m.profile_id)}/devices`); } catch (e) { return me.failed(e); }
    const list = h("div.rows");
    const scrim = h("div.scrim", { onclick: (e) => { if (e.target === scrim) scrim.remove(); } },
      h("div.sheet.glass.ask", { role: "dialog", "aria-modal": "true", "aria-label": t("class.devicesOf", { name: m.display_name }) },
        h("h1", t("class.devicesOf", { name: m.display_name })), h("p.muted", t("class.devices.more")), list,
        h("div.acts", h("button.btn.primary", { type: "button", onclick: () => { scrim.remove(); draw(); } }, t("done")))));
    const paint = (items) => fill(list, items.length ? items.map((d) => h("div.row",
      h("span.lico", icon("wifi")), h("div.tx", h("b", t("class.device", { when: day(d.created_at) })), h("small", t("class.lastUsed", { when: agoText(secs(d.last_used)) }))),
      h("button.btn.danger", { type: "button", onclick: async () => {
        try { await del(`/classes/${enc(c)}/members/${enc(m.profile_id)}/devices/${enc(d.device_id)}`); toast(t("class.deviceRemoved")); paint(items.filter((x) => x !== d)); } catch (e) { me.failed(e); }
      } }, t("class.removeDevice")))) : h("p.muted", t("class.noDevices")));
    paint(r.items || []);
    document.body.append(scrim);
    scrim.querySelector("button")?.focus();
  }

  win.onArg = (a) => { if (a?.cls && classes.includes(a.cls)) { cur = { cls: a.cls, sec: a.sec || "lists", list: null }; draw(); } };
  win.onReopen = () => draw();
  draw();
}

/** A sign-in card to hand over or print: name, QR code and the typed code. */
export function showCard(name, card, cls, note = t("class.card.private")) {
  const sheet = h("div.printcard", { role: "group", "aria-label": t("class.cardFor", { name }) },
    h("div.pc-brand", icon("logo"), "DeltOS"),
    h("div.pc-name", name),
    cls ? h("div.pc-class", t("class.name", { c: cls })) : null,
    h("div.pc-qr", qrSvg(card.qr_text, t("class.qr"))),
    h("div.pc-code", card.code),
    h("p.pc-how", t("class.card.how", { host: location.host })),
    card.expires_at ? h("p.pc-until", t("class.cardUntil", { when: day(card.expires_at) })) : null);
  const close = () => { scrim.remove(); document.body.classList.remove("printing"); };
  const scrim = h("div.scrim.cardscrim", { onclick: (e) => { if (e.target === scrim) close(); } },
    h("div.sheet.glass.cardsheet", { role: "dialog", "aria-modal": "true", "aria-label": t("class.cardFor", { name }) },
      h("h1", t("class.cardFor", { name })),
      h("p.muted", note),
      sheet,
      h("div.acts",
        h("button.btn", { type: "button", onclick: () => { document.body.classList.add("printing"); window.print(); document.body.classList.remove("printing"); } }, icon("download"), t("class.print")),
        h("button.btn.primary", { type: "button", onclick: close }, t("done")))));
  document.body.append(scrim);
  scrim.querySelector(".acts .primary").focus();
  addEventListener("keydown", function esc(e) { if (e.key === "Escape") { close(); removeEventListener("keydown", esc); } });
}

