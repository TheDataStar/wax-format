// Saved: what the box keeps for this person and no one else (deltd API
// §6.5): bookmarks, highlights with notes, reading lists, history, and all of
// it as one file to take away. Guest keeps nothing.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t, agoText, dateText } from "../i18n.js";
import { get, patch, del, all, q } from "../api.js";
import { openPage, packColour, packName, toast } from "../shell.js";
import { appIcon } from "../wm.js";
import { byId } from "../apps.js";
import { ask } from "../ask.js";
import * as me from "../personal.js";

const SECTIONS = ["bookmarks", "highlights", "lists", "history"];
const ICONS = { bookmarks: "bookmarks", highlights: "mark", lists: "list", history: "clock" };
const enc = encodeURIComponent;
// the box's times: created_at and updated_at in seconds, visited_at in ms
const secs = (v) => (v > 1e11 ? v / 1000 : v);

export function mount(win, arg) {
  win.app.width = 860;
  if (!me.keeps()) {
    fill(win.body, h("div.empty", icon("user"), h("b", t("saved.guest")), h("span", t("saved.guest.more"))));
    return;
  }
  const side = h("nav.side", { "aria-label": t("saved.sections") });
  const main = h("div.scroll");
  fill(win.body, h("div.split", side, h("div.pane", main)));
  let cur = SECTIONS.includes(arg) ? arg : "bookmarks";
  let openList = null;

  function nav() {
    fill(side, h("div.sh", t("app.saved")),
      SECTIONS.map((s) => h("button", { type: "button", "aria-current": s === cur ? "page" : null, onclick: () => { cur = s; openList = null; draw(); } }, icon(ICONS[s]), t("saved." + s))),
      h("hr"),
      h("a.btn.takeaway", { href: "/api/v1/me/export", download: "", "data-tip": t("saved.exportAll.more") }, icon("download"), t("saved.exportAll")));
  }

  const packIcon = (pack) => appIcon(byId.reader, { label: initials(packName(pack)), colour: packColour(pack) });
  const rowOf = ({ pack, path, title, sub, actions = [], onopen }) =>
    h("div.row.item",
      h("button.open", { type: "button", onclick: onopen || ((e) => openPage(pack, path, e.currentTarget)) },
        packIcon(pack), h("div.tx", h("b", title || path), h("small", sub))),
      actions.length ? h("div.acts", actions) : null);
  const act = (name, label, run, cls = "") => h("button.ibtn" + cls, { type: "button", "aria-label": label, "data-tip": label, onclick: run }, icon(name));
  const empty = (ico, b, more) => h("div.empty", icon(ico), h("b", b), h("span", more));
  const head = (title, ...right) => h("div.head", h("h2", title), h("span.sp"), right);

  async function draw() {
    nav();
    win.setTitle(t("app.saved"), t("saved." + cur));
    fill(main, h("div.spin"));
    try {
      const body = await ({ bookmarks, highlights, lists, history })[cur]();
      fill(main, h("div.saved", body));
    } catch (e) {
      fill(main, empty("warn", t("saved.loadFailed"), e.title || ""));
    }
  }

  async function bookmarks() {
    const items = await all("/me/bookmarks?limit=100", 1000);
    if (!items.length) return empty("bookmarks", t("saved.bookmarks.none"), t("saved.bookmarks.none.more"));
    return [head(t("saved.bookmarks")), h("div.rows", items.map((b) => rowOf({
      ...b, sub: `${packName(b.pack)} · ${agoText(secs(b.created_at))}`,
      actions: [
        act("edit", t("saved.rename"), async () => {
          const name = await ask({ title: t("saved.rename"), value: b.title });
          if (name && name !== b.title) { try { await patch(`/me/bookmarks/${enc(b.id)}`, { title: name }); draw(); } catch (e) { me.failed(e); } }
        }),
        act("trash", t("saved.remove"), async () => { try { await del(`/me/bookmarks/${enc(b.id)}`); toast(t("saved.bookmark.removed")); draw(); } catch (e) { me.failed(e); } }),
      ],
    })))];
  }

  async function highlights() {
    const [items, attention] = await Promise.all([all("/me/highlights?limit=100", 1000), get("/me/needs-attention")]);
    if (!items.length) return empty("mark", t("saved.highlights.none"), t("saved.highlights.none.more"));
    const flagged = new Set((attention.items || []).map((m) => m.id));
    const card = (m) => h("div.hl" + (flagged.has(m.id) ? ".flag" : ""),
      flagged.has(m.id) ? h("div.notice", icon("warn"), h("span", t("saved.highlights.changed"))) : null,
      h("blockquote", m.quote),
      m.note ? h("p.mynote", m.note) : null,
      h("div.foot",
        h("button.link", { type: "button", onclick: (e) => openPage(m.pack, m.path, e.currentTarget, "read") }, m.page_title || m.path),
        h("small", ` · ${packName(m.pack)} · ${agoText(secs(m.updated_at))}`), h("span.sp"),
        act("note", t(m.note ? "reader.editNote" : "reader.addNote"), async () => {
          const note = await ask({ title: t(m.note ? "reader.editNote" : "reader.addNote"), more: "“" + m.quote + "”", value: m.note || "", placeholder: t("reader.notePlaceholder"), ok: t("save"), max: 10000, multiline: true });
          if (note == null) return;
          try { await patch(`/me/highlights/${enc(m.id)}`, { note }); draw(); } catch (e) { me.failed(e); }
        }),
        act("trash", t("reader.unhighlight"), async () => { try { await del(`/me/highlights/${enc(m.id)}`); toast(t("reader.unhighlighted")); draw(); } catch (e) { me.failed(e); } })));
    const first = items.filter((m) => flagged.has(m.id)), rest = items.filter((m) => !flagged.has(m.id));
    return [head(t("saved.highlights")),
      first.length ? h("p.muted", t("saved.highlights.changed.more", { n: first.length })) : null,
      h("div.hls", [...first, ...rest].map(card))];
  }

  async function lists() {
    if (openList) return listDetail(openList);
    const items = await me.myLists();
    const newB = h("button.btn.primary", { type: "button", onclick: async () => { try { const l = await me.newList(); if (l) { openList = l.id; draw(); } } catch (e) { me.failed(e); } } }, icon("plus"), t("lists.new"));
    if (!items.length) return [head(t("saved.lists"), newB), empty("list", t("saved.lists.none"), t("saved.lists.none.more"))];
    return [head(t("saved.lists"), newB), h("div.rows", items.map((l) =>
      h("button.row", { type: "button", onclick: () => { openList = l.id; draw(); } },
        h("span.lico", icon("list")), h("div.tx", h("b", l.name), h("small", t("lists.pages", { n: (l.items || []).length }) + " · " + t("saved.updated", { when: agoText(secs(l.updated_at)) }))),
        icon("fwd")))) ];
  }

  async function listDetail(id) {
    let l;
    try { l = await get(`/me/lists/${enc(id)}`); } catch (e) { if (e.code === "item_not_found") { openList = null; return lists(); } throw e; }
    const items = l.items || [];
    const save = async (next) => { try { await patch(`/me/lists/${enc(l.id)}`, { items: next.map(({ pack, path }) => ({ pack, path })) }); draw(); } catch (e) { me.failed(e); } };
    const move = (i, d) => { const n = [...items]; [n[i], n[i + d]] = [n[i + d], n[i]]; save(n); };
    const back = h("button.btn", { type: "button", onclick: () => { openList = null; draw(); } }, icon("back"), t("saved.lists"));
    const tools = h("div.chips",
      h("button.btn", { type: "button", onclick: async () => {
        const name = await ask({ title: t("lists.rename"), value: l.name });
        if (name && name !== l.name) { try { await patch(`/me/lists/${enc(l.id)}`, { name }); draw(); } catch (e) { me.failed(e); } }
      } }, icon("edit"), t("lists.rename")),
      h("button.btn", { type: "button", disabled: !items.length, onclick: (e) => { const r = e.currentTarget.getBoundingClientRect(); me.exportMenu(r.left, r.bottom + 4, { list_id: l.id }, { list: true }); } }, icon("download"), t("lists.export")),
      h("button.btn.danger", { type: "button", onclick: async () => {
        if (!(await ask({ title: t("lists.delete.ask", { name: l.name }), more: t("lists.delete.more"), ok: t("lists.delete"), danger: true }))) return;
        try { await del(`/me/lists/${enc(l.id)}`); toast(t("lists.deleted", { name: l.name })); openList = null; draw(); } catch (e) { me.failed(e); }
      } }, icon("trash"), t("lists.delete")));
    return [h("div", back), head(l.name), h("p.muted", t("lists.pages", { n: items.length })), tools,
      items.length ? h("div.rows", items.map((it, i) => rowOf({
        ...it, sub: packName(it.pack),
        actions: [
          act("up", t("lists.up"), () => move(i, -1)),
          act("down", t("lists.down"), () => move(i, 1)),
          act("x", t("lists.removeItem"), () => save(items.filter((_, j) => j !== i))),
        ].map((b, k) => { if ((k === 0 && i === 0) || (k === 1 && i === items.length - 1)) b.disabled = true; return b; }),
      }))) : empty("list", t("lists.empty"), t("lists.empty.more"))];
  }

  async function history() {
    const r = await get("/me/history?limit=100");
    const items = r.items || [];
    const clear = h("button.btn.danger", { type: "button", disabled: !items.length, onclick: async () => {
      if (!(await ask({ title: t("saved.history.clear.ask"), more: t("saved.history.clear.more"), ok: t("saved.history.clear"), danger: true }))) return;
      try { await del("/me/history"); toast(t("saved.history.cleared")); draw(); } catch (e) { me.failed(e); }
    } }, icon("trash"), t("saved.history.clear"));
    if (!items.length) return [head(t("saved.history"), clear), empty("clock", t("saved.history.none"), t("saved.history.none.more"))];
    const out = [head(t("saved.history"), clear)];
    let day = "";
    let group = null;
    for (const v of items) {
      const d = dateText(new Date(secs(v.visited_at) * 1000));
      if (d !== day) { day = d; group = h("div.rows"); out.push(h("h3.day", d), group); }
      group.append(rowOf({ ...v, sub: `${packName(v.pack)} · ${agoText(secs(v.visited_at))}` }));
    }
    if (r.next) out.push(h("p.muted", t("saved.history.newest", { n: items.length })));
    return out;
  }

  win.onArg = (a) => { if (SECTIONS.includes(a)) { cur = a; openList = null; draw(); } };
  win.onReopen = () => draw();
  draw();
}
