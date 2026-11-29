// Library: every pack this person may see (deltd API §6.2). Guest sees only
// packs open to Guest; the box decides that, not this screen.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t, languageName, bytesText } from "../i18n.js";
import { loadPacks, openPage, packColour, ctx } from "../shell.js";

export async function mount(win) {
  win.app.width = 960;
  const find = h("input.find", { type: "search", placeholder: t("library.find"), "aria-label": t("library.find") });
  const langs = h("div.chips", { role: "group", "aria-label": t("library.languages") });
  const grid = h("div.packs", { "aria-busy": "true" }, Array.from({ length: 6 }, () => h("div.skel")));
  const foot = h("div.foot");
  const reload = h("button.ibtn", { type: "button", "aria-label": t("library.reload"), "data-tip": t("library.reload"), onclick: () => draw(true) }, icon("reload"));
  fill(win.body, h("div.pane", h("div.tool", find, h("span.sp"), reload), h("div.scroll", h("div", { style: { "margin-bottom": "12px" } }, langs), grid), foot));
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
  win.onArg = () => draw(true);
}

export { bytesText };
