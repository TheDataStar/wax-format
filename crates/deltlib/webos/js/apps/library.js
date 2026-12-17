// Library: every pack this person may see (deltd API §6.2). Guest sees only
// packs open to Guest; the box decides that, not this screen.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t, languageName, bytesText, agoText } from "../i18n.js";
import { loadPacks, openPage, packColour, packName, ctx } from "../shell.js";
import { get } from "../api.js";

export async function mount(win) {
  win.app.width = 960;
  const find = h("input.find", { type: "search", placeholder: t("library.find"), "aria-label": t("library.find") });
  const langs = h("div.chips", { role: "group", "aria-label": t("library.languages") });
  const grid = h("div.packs", { "aria-busy": "true" }, Array.from({ length: 6 }, () => h("div.skel")));
  const foot = h("div.foot");
  const reload = h("button.ibtn", { type: "button", "aria-label": t("library.reload"), "data-tip": t("library.reload"), onclick: () => draw(true) }, icon("reload"));
  // what the admin put first for everyone, and where this person left off
  // (once on the home screen; the desktop now keeps nothing fixed to it)
  const top = h("div.libtop");
  fill(win.body, h("div.pane", h("div.tool", find, h("span.sp"), reload), h("div.scroll", top, h("div", { style: { "margin-bottom": "12px" } }, langs), grid), foot));
  const row = (pack, path, title, sub) => h("button.row", { type: "button", onclick: (e) => openPage(pack, path, e.currentTarget) },
    h("span.cov.sm", { style: { "--c": packColour(pack) } }, initials(packName(pack))), h("span.tx", h("b", title), h("small", sub)));
  async function drawTop() {
    const [home, hist] = await Promise.all([
      get("/home").catch(() => ({})),
      ctx.session.guest ? Promise.resolve({}) : get("/me/history?limit=3").catch(() => ({})),
    ]);
    const first = (home.featured || []).map((id) => ctx.packs.find((p) => p.archive_uuid === id)).filter(Boolean);
    const recent = hist.items || [];
    fill(top,
      recent.length ? h("section", h("h3", t("home.continue")), h("div.rows.two", recent.map((v) => row(v.pack, v.path, v.title || v.path, `${packName(v.pack)} · ${agoText(v.visited_at / 1000)}`)))) : null,
      first.length ? h("section", h("h3", t("library.startHere")), h("div.rows.two", first.map((p) => row(p.archive_uuid, null, p.name, t("pack.pages", { n: p.live_entry_count || 0 }))))) : null);
  }
  let lang = "";
  find.addEventListener("input", () => render());

  async function draw(fresh) {
    if (fresh || !ctx.packs.length) await loadPacks();
    grid.removeAttribute("aria-busy");
    const all = [...new Set(ctx.packs.flatMap((p) => p.languages || []))].sort();
    fill(langs, all.length > 1 ? [
      h("button.chipbtn", { type: "button", "aria-pressed": String(!lang), onclick: () => { lang = ""; draw(); } }, t("library.allLanguages")),
      ...all.map((l) => h("button.chipbtn", { type: "button", "aria-pressed": String(lang === l), onclick: () => { lang = l; draw(); } }, languageName(l))),
    ] : []);
    render();
  }

  function render() {
    const s = find.value.trim().toLowerCase();
    const list = ctx.packs.filter((p) => (!lang || (p.languages || []).includes(lang)) && (!s || (p.name || "").toLowerCase().includes(s)));
    if (!ctx.packs.length) {
      fill(grid, h("div.empty", { style: { "grid-column": "1 / -1" } }, icon("book"), h("b", t("library.empty")), h("span", t(ctx.session.guest ? "library.empty.guest" : "library.empty.more"))));
    } else if (!list.length) {
      fill(grid, h("div.empty", { style: { "grid-column": "1 / -1" } }, icon("search"), h("b", t("library.none")), h("span", t("library.none.more"))));
    } else {
      fill(grid, list.map((p) => h("button.pack", { type: "button", onclick: (e) => openPage(p.archive_uuid, null, e.currentTarget) },
        h("span.cov", { style: { "--c": packColour(p.archive_uuid) } }, initials(p.name)),
        h("b", p.name || t("pack.unnamed")),
        h("small", [(p.languages || []).map(languageName).join(", "), t("pack.pages", { n: p.live_entry_count || 0 })].filter(Boolean).join(" · ")),
        p.version ? h("small.mono", p.version) : null)));
    }
    foot.textContent = t("library.showing", { shown: list.length, n: ctx.packs.length });
  }

  await draw(true);
  drawTop();
  win.onArg = () => { draw(true); drawTop(); };
}

export { bytesText };
