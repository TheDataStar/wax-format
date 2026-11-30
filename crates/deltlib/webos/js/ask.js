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
export function ask({ title, more = "", value = "", placeholder = "", ok = t("ok"), danger = false, input, max = 300, multiline = false, type = "text" }) {
  const wantsText = input ?? (value !== "" || placeholder !== "" || type === "password");
  return new Promise((resolve) => {
    const prev = document.activeElement;
    const field = !wantsText ? null : multiline
      ? h("textarea.field.multi", { placeholder, "aria-label": title, maxlength: String(max), rows: "5" }, value)
      : h("input.field", { type, value, placeholder, "aria-label": title, maxlength: String(max), enterkeyhint: "done", autocomplete: type === "password" ? "current-password" : "off" });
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

/**
 * A short form in front of the screen. fields: [{key, label, type ("text",
 * "password", "number", "select", "switch"), value, options: [[value, label]],
 * suggest: [text] (offered while typing, any text still allowed), help, min,
 * max, minLength}]. `check(values)` returns a message to show, or
 * nothing when the values may be sent. Resolves to the values, or null.
 */
export function form({ title, more = "", fields, ok = t("ok"), danger = false, check = () => "" }) {
  return new Promise((resolve) => {
    const prev = document.activeElement;
    const inputs = {};
    const row = (f) => {
      const id = "f-" + f.key + "-" + Math.random().toString(36).slice(2, 7);
      let el;
      if (f.type === "select") el = h("select.field", { id }, (f.options || []).map(([v, l]) => h("option", { value: v, selected: v === f.value }, l)));
      else if (f.type === "switch") el = h("input", { id, type: "checkbox", checked: !!f.value });
      else el = h("input.field", { id, type: f.type || "text", value: f.value ?? "", min: f.min, max: f.max, minlength: f.minLength, placeholder: f.placeholder, inputmode: f.inputmode, autocomplete: f.autocomplete || (f.type === "password" ? "new-password" : "off"), list: f.suggest?.length ? id + "-s" : null });
      inputs[f.key] = el;
      const sug = f.suggest?.length ? h("datalist", { id: id + "-s" }, f.suggest.map((v) => h("option", { value: v }))) : null;
      return h("label.frow" + (f.type === "switch" ? ".sw" : ""), { for: id }, h("span.fl", f.label), el, sug, f.help ? h("small.muted", f.help) : null);
    };
    const err = h("p.err", { role: "alert", hidden: true });
    const values = () => Object.fromEntries(fields.map((f) => {
      const el = inputs[f.key];
      return [f.key, f.type === "switch" ? el.checked : f.type === "number" ? Number(el.value) : el.value];
    }));
    const done = (v) => { scrim.remove(); document.removeEventListener("keydown", onKey, true); prev?.focus?.({ preventScroll: true }); resolve(v); };
    const onKey = (e) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); done(null); } };
    const sheet = h("form.sheet.glass.ask.formsheet", { role: "dialog", "aria-modal": "true", "aria-label": title, onsubmit: (e) => {
      e.preventDefault();
      const v = values();
      const msg = check(v);
      if (msg) { err.textContent = msg; err.hidden = false; return; }
      done(v);
    } },
      h("h1", title), more ? h("p.muted", more) : null, fields.map(row), err,
      h("div.acts", h("button.btn", { type: "button", onclick: () => done(null) }, t("cancel")),
        h("button.btn" + (danger ? ".dangerfill" : ".primary"), { type: "submit" }, ok)));
    const scrim = h("div.scrim", { onclick: (e) => { if (e.target === scrim) done(null); } }, sheet);
    document.body.append(scrim);
    document.addEventListener("keydown", onKey, true);
    sheet.querySelector("input, select")?.focus();
  });
}
