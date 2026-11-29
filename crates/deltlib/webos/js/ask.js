// A small question in front of the screen: a name to type, or "are you sure"
// before something that cannot be undone. Never the browser's own prompt(),
// which blocks the page and cannot be styled or translated.
import { h } from "./dom.js";
import { t } from "./i18n.js";

/**
 * ask({title, more, value, placeholder, ok, danger, input}) resolves to the
 * typed text (input: true, the default when `value` or `placeholder` is
 * given), true when confirmed without a field, or null when cancelled.
 */
export function ask({ title, more = "", value = "", placeholder = "", ok = t("ok"), danger = false, input, max = 300, multiline = false }) {
  const wantsText = input ?? (value !== "" || placeholder !== "");
  return new Promise((resolve) => {
    const prev = document.activeElement;
    const field = !wantsText ? null : multiline
      ? h("textarea.field.multi", { placeholder, "aria-label": title, maxlength: String(max), rows: "5" }, value)
      : h("input.field", { value, placeholder, "aria-label": title, maxlength: String(max), enterkeyhint: "done" });
    const done = (v) => {
      scrim.remove();
      document.removeEventListener("keydown", onKey, true);
      prev?.focus?.({ preventScroll: true });
      resolve(v);
    };
    const onKey = (e) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); done(null); } };
    const form = h("form.sheet.glass.ask", { role: "dialog", "aria-modal": "true", "aria-label": title, onsubmit: (e) => {
      e.preventDefault();
      if (!wantsText) return done(true);
      const v = field.value.trim();
      if (v || multiline) done(v); else field.focus();
    } },
      h("h1", title),
      more ? h("p.muted", more) : null,
      field,
      h("div.acts", h("button.btn", { type: "button", onclick: () => done(null) }, t("cancel")),
        h("button.btn" + (danger ? ".dangerfill" : ".primary"), { type: "submit" }, ok)));
    const scrim = h("div.scrim", { onclick: (e) => { if (e.target === scrim) done(null); } }, form);
    document.body.append(scrim);
    document.addEventListener("keydown", onKey, true);
    (field || form.querySelector("button[type=submit]")).focus();
    field?.select();
  });
}
