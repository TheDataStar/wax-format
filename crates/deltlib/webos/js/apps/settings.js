// Settings: this device's look (kept in this browser) and the person's own
// sign-in (on the box). Box-wide settings are the Admin Dashboard's ("Box
// settings", docs/base-addons-admin.md §8), over HTTPS only.
import { h, fill } from "../dom.js";
import { icon } from "../icons.js";
import { t, languages, languageName, setLanguage } from "../i18n.js";
import { del, api, ApiError } from "../api.js";
import * as prefs from "../prefs.js";
import { ctx, toast } from "../shell.js";
import * as wm from "../wm.js";

const SECTIONS = ["appearance", "access", "language", "account", "device"];

export function mount(win, arg) {
  win.app.width = 820;
  const side = h("nav.side", { "aria-label": t("settings.sections") });
  const main = h("div.scroll");
  fill(win.body, h("div.split", side, h("div.pane", main)));
  let cur = SECTIONS.includes(arg) ? arg : "appearance";

  function nav() {
    fill(side, h("div.sh", t("app.settings")), SECTIONS.map((s) => h("button", { type: "button", "aria-current": s === cur ? "page" : null, onclick: () => { cur = s; draw(); } },
      icon({ appearance: "moon", access: "eye", language: "globe", account: "user", device: "box" }[s]), t("settings." + s))));
  }

  const toggleRow = (label, more, on, set) => {
    const sw = h("button.toggle", { type: "button", role: "switch", "aria-checked": String(on), "aria-label": label, onclick: () => set(!on) });
    return h("div.srow", h("div.tx", h("b", label), more ? h("small", more) : null), sw);
  };

  function draw() {
    nav();
    const p = prefs.prefs();
    const s = ctx.session;
    const body = h("div.set");
    if (cur === "appearance") {
      const choice = (k, label) => h("button.choice", { type: "button", "aria-pressed": String((p.theme || "dark") === k), onclick: () => { prefs.set("theme", k); draw(); } },
        h("span.sw." + k), h("b", label));
      body.append(h("h2", t("settings.appearance")), h("p", t("settings.appearance.more")),
        h("div.choices", choice("dark", t("theme.dark")), choice("light", t("theme.light"))),
        toggleRow(t("qs.cb"), t("settings.cb.more"), !!p.colourblind, (v) => { prefs.set("colourblind", v); draw(); }),
        toggleRow(t("qs.flat"), t("settings.flat.more"), !!p.flat, (v) => { prefs.set("flat", v); draw(); }),
        wm.S.mode !== "phone" || wm.S.forceTablet
          ? toggleRow(t("qs.tablet"), t("settings.tablet.more"), wm.S.mode === "tablet", (v) => { wm.S.forceTablet = v; wm.computeMode(); draw(); })
          : null);
    } else if (cur === "access") {
      body.append(h("h2", t("settings.access")),
        toggleRow(t("qs.large"), t("settings.large.more"), p.text === "large", (v) => { prefs.set("text", v ? "large" : "normal"); draw(); }),
        toggleRow(t("qs.still"), t("settings.still.more"), !!p.still, (v) => { prefs.set("still", v); draw(); }),
        h("p", t("settings.access.later")));
    } else if (cur === "language") {
      body.append(h("h2", t("settings.language")), h("p", t("settings.language.more")),
        h("div.choices", languages().map((l) => h("button.choice", { type: "button", "aria-pressed": String(true), onclick: () => { prefs.set("language", l); setLanguage(l); } }, h("b", languageName(l))))),
        h("p.muted", t("settings.language.only")));
    } else if (cur === "account") {
      body.append(h("h2", t("settings.account")),
        h("dl.kv", h("dt", t("settings.name")), h("dd", s.display_name),
          h("dt", t("settings.kind")), h("dd", t("kind." + (s.kind || "unknown"))),
          h("dt", t("settings.connection")), h("dd", t(s.secure ? "who.secure" : "who.plain")),
          s.expires_at ? h("dt", t("settings.until")) : null, s.expires_at ? h("dd", new Date(s.expires_at * 1000).toLocaleString()) : null),
        h("div.srow", h("div.tx", h("b", t("signout")), h("small", t("settings.signout.more"))), h("button.btn", { type: "button", onclick: () => ctx.signOut() }, icon("out"), t("signout"))));
      if (!s.guest) {
        body.append(
          h("div.srow", h("div.tx", h("b", t("settings.everywhere")), h("small", t("settings.everywhere.more"))),
            h("button.btn", { type: "button", onclick: async () => { try { await del("/me/sessions"); } catch { /* ended anyway */ } location.replace(location.pathname); } }, t("settings.everywhere.go"))),
          h("div.srow", h("div.tx", h("b", t("settings.forget")), h("small", t("settings.forget.more"))),
            h("button.btn", { type: "button", onclick: async () => { try { await del("/me/device"); } catch { /* not remembered */ } location.replace(location.pathname); } }, t("settings.forget.go"))));
        body.append(passwordBlock(s));
      }
    } else if (cur === "device") {
      body.append(h("h2", t("settings.device")), h("p", t("settings.device.more")),
        h("div.srow", h("div.tx", h("b", t("settings.reset")), h("small", t("settings.reset.more"))),
          h("button.btn", { type: "button", onclick: () => { prefs.reset(); toast(t("settings.reset.done")); draw(); } }, t("settings.reset.go"))));
    }
    fill(main, body);
  }

  function passwordBlock(s) {
    if (!s.secure) return h("div.note", icon("lock"), h("div", h("b", t("settings.password")), h("div.muted", t("settings.password.secureOnly"))));
    const cur1 = h("input.field", { type: "password", autocomplete: "current-password", id: "pwcur" });
    const new1 = h("input.field", { type: "password", autocomplete: "new-password", id: "pwnew" });
    const msg = h("p.err", { role: "alert" });
    return h("form", { style: { "margin-top": "24px", "max-width": "480px", display: "grid", gap: "8px" }, onsubmit: async (e) => {
      e.preventDefault();
      try {
        await api("PUT", "/me/password", { current_password: cur1.value, new_password: new1.value });
        location.replace(location.pathname);
      } catch (e2) { msg.textContent = e2 instanceof ApiError && e2.code === "sign_in_failed" ? t("err.signin") : (e2.detail || e2.title || t("err.signin")); }
    } }, h("h3", t("settings.password")), h("label", { for: "pwcur" }, t("settings.password.current")), cur1,
    h("label", { for: "pwnew" }, t("settings.password.new")), new1, h("p.muted", t("settings.password.more")), msg,
    h("div", h("button.btn.primary", { type: "submit" }, t("settings.password.go"))));
  }

  win.onArg = (a) => { if (SECTIONS.includes(a)) { cur = a; draw(); } };
  draw();
}
