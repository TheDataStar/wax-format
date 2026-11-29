// Search: one query across every pack this person may see (deltd API §6.3),
// ranked across packs by the box. Packs the box cannot search are named, never
// silently left out.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t } from "../i18n.js";
import { get, q } from "../api.js";
import { openPage, packColour, packName } from "../shell.js";
import { appIcon } from "../wm.js";
import { byId } from "../apps.js";

export async function mount(win, arg) {
  const input = h("input.find", { type: "search", placeholder: t("search.placeholderPacks"), "aria-label": t("search.placeholderPacks"), enterkeyhint: "search" });
  const form = h("form", { role: "search", style: { display: "contents" }, onsubmit: (e) => { e.preventDefault(); run(input.value); } }, input);
  const out = h("div.hits", { "aria-live": "polite" });
  const foot = h("div.foot");
  fill(win.body, h("div.pane", h("div.tool", form, h("button.btn", { type: "button", onclick: () => run(input.value) }, icon("search"), t("search.go"))),
    h("div.scroll", out), foot));
  input.focus();
  let seq = 0;

  async function run(text, cursor = null) {
    text = text.trim();
    if (!text) { fill(out, h("div.empty", icon("search"), h("b", t("search.start")), h("span", t("search.start.more")))); foot.textContent = ""; return; }
    input.value = text;
    win.setTitle(t("search.titleFor", { q: text }));
    const my = ++seq;
    if (!cursor) fill(out, h("div.spin"));
    let r;
    try { r = await get("/search?" + q({ q: text, limit: 20, cursor })); } catch (e) {
      if (my === seq) fill(out, h("div.empty", icon("warn"), h("b", t("search.failed")), h("span", e.title || "")));
      return;
    }
    if (my !== seq) return;
    if (!cursor) out.replaceChildren();
    out.querySelector(".more")?.remove();
    for (const it of r.items || []) {
      out.append(h("button.hit", { type: "button", onclick: (e) => openPage(it.pack, it.path, e.currentTarget) },
        h("div", { style: { display: "flex", gap: "10px", "align-items": "center" } },
          appIcon(byId.reader, { label: initials(it.pack_name || packName(it.pack)), colour: packColour(it.pack) }),
          h("div", { style: { "min-width": "0" } }, h("b", it.title || it.path), h("small", it.pack_name || packName(it.pack))))));
    }
    if (!out.children.length) out.append(h("div.empty", icon("search"), h("b", t("search.none", { q: text })), h("span", t("search.none.more"))));
    if (r.next) out.append(h("button.btn.more", { type: "button", onclick: () => run(text, r.next) }, t("search.more")));
    const skipped = r.skipped || [];
    foot.textContent = skipped.length ? t("search.skipped", { n: skipped.length, names: skipped.map((s) => s.name || s.pack).join(", ") }) : "";
  }

  win.onArg = (a) => { if (a?.q) run(a.q); };
  if (arg?.q) run(arg.q); else run("");
}
