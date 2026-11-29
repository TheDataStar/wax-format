// Signing in (docs/identityd.md, deltd API §6.1). In order:
//   1. a live session in this browser: straight in;
//   2. a sign-in card's QR code opened this page (http://home.deltos.lan/#card=…):
//      sign in with it, then wipe it from the address bar;
//   3. this browser is a remembered device: start a new session for its person;
//   4. otherwise ask: on the box's own screen, tap your name; anywhere else,
//      type the code on your sign-in card, or sign in with a password.
// Teacher and admin passwords never cross plain HTTP: the box is asked
// first (GET /sign-in/check), and over plain HTTP the person is told to use
// their device that trusts the box, before the password box is shown.
import { h, $, fill, hueOf, initials } from "./dom.js";
import { icon } from "./icons.js";
import { t, timeText } from "./i18n.js";
import { get, post, q, ApiError } from "./api.js";

/** Resolves with the session once someone is signed in. */
export async function signIn(root) {
  try { return await get("/session", { quiet401: true }); } catch (e) { if (!(e instanceof ApiError) || e.code !== "not_signed_in") return offline(root, e); }

  const card = cardFromAddress();
  if (card) {
    try { return await post("/session", { sign_in_code: card }); } catch (e) { return ask(root, { card, error: e }); }
  }
  // after "Sign out" in this tab, a remembered device waits to be asked
  if (!signedOutHere()) {
    try { return await post("/session", {}, { quiet401: true }); } catch { /* not a remembered device */ }
  }
  return ask(root, {});
}

const OUT_KEY = "deltos.signedOut";
function signedOutHere() { try { return sessionStorage.getItem(OUT_KEY) === "1"; } catch { return false; } }
export function markSignedOut(on) { try { if (on) sessionStorage.setItem(OUT_KEY, "1"); else sessionStorage.removeItem(OUT_KEY); } catch { /* private window */ } }

function cardFromAddress() {
  const m = /(?:^|[#&])card=([^&]+)/.exec(location.hash);
  if (!m) return null;
  // the code is a secret: keep it out of the address bar and its history
  history.replaceState(null, "", location.pathname + location.search);
  return decodeURIComponent(m[1]);
}

function offline(root, e) {
  return new Promise(() => {
    fill(root, h("div.lock", h("div.sheet.glass",
      h("h1", t("signin.offline")),
      h("p", t("signin.offline.more")),
      h("p.muted", e?.code || ""),
      h("div.acts", h("button.btn.primary.big", { type: "button", onclick: () => location.reload() }, icon("reload"), t("tryAgain"))))));
  });
}

function errorText(e) {
  const known = {
    secure_connection_required: "err.secure",
    too_many_requests: "err.rateLimited",
    sign_in_failed: "err.signin",
    sign_in_unavailable: "err.unavailable",
    request_rejected: "err.rejected",
    offline: "err.offline",
  };
  const key = known[e?.code];
  return key ? t(key) : (e?.title || t("err.signin"));
}

function ask(root, { card = "", error = null }) {
  return new Promise((resolve) => {
    const clock = h("div.t", timeText(new Date()));
    setInterval(() => { clock.textContent = timeText(new Date()); }, 15000);
    const sheet = h("div.sheet.glass");
    fill(root, h("div.lock", clock, h("div.brandline", icon("logo", 2), "DeltOS"), sheet,
      h("button.link", { type: "button", onclick: () => trust() }, t("signin.trust"))));

    const done = (s) => { removeEventListener("hashchange", onHash); markSignedOut(false); resolve(s); };
    // a QR code scanned while this sheet is open changes only the address's #part
    async function onHash() {
      const c = cardFromAddress();
      if (!c) return;
      try { done(await post("/session", { sign_in_code: c })); } catch (e) { cardForm(c, e); }
    }
    addEventListener("hashchange", onHash);
    const busy = (btn, on) => { btn.disabled = on; btn.replaceChildren(on ? h("span.spin") : btn.dataset.label); };

    // the box's own screen lists people to tap; anywhere else the list is refused
    get("/sign-in/profiles", { quiet401: true }).then((r) => (r.items?.length ? tapList(r.items) : cardForm(card, error)), () => cardForm(card, error));

    function tapList(people) {
      fill(sheet, h("h1", t("signin.tap")),
        h("div.people", people.map((p) => h("button.person", { type: "button", onclick: async () => {
          try { done(await post("/session", { profile_id: p.profile_id })); } catch (e) { fill(sheet.querySelector(".err") || sheet.appendChild(h("p.err")), errorText(e)); }
        } }, h("span.avatar", { style: { "--c": p.kind === "guest" ? "#666" : hueOf(p.profile_id) } }, initials(p.display_name)), h("b", p.display_name),
          h("small.muted", p.kind === "guest" ? t("who.guest") : p.class_or_group || "")))),
        h("button.link", { type: "button", onclick: () => passwordForm() }, t("signin.withPassword")));
    }

    function cardForm(value, err) {
      const input = h("input.field.code#code", { name: "code", autocomplete: "one-time-code", autocapitalize: "characters", spellcheck: "false", inputmode: "text", placeholder: "XXXXX-XXXXX", "aria-describedby": "codehelp", value });
      input.addEventListener("input", () => {
        // accept it typed any way: spaces, no dash, lower case (Postel's law)
        const raw = input.value.toUpperCase().replace(/[^A-Z0-9]/g, "").slice(0, 10);
        input.value = raw.length > 5 ? raw.slice(0, 5) + "-" + raw.slice(5) : raw;
      });
      const msg = h("p.err", { role: "alert" }, err ? errorText(err) : "");
      const go = h("button.btn.primary.big", { type: "submit", "data-label": t("signin.go") }, t("signin.go"));
      const form = h("form", { onsubmit: async (e) => {
        e.preventDefault();
        if (input.value.replace(/-/g, "").length < 10) { msg.textContent = t("err.cardShort"); input.focus(); return; }
        busy(go, true);
        try { done(await post("/session", { sign_in_code: input.value })); } catch (e2) { msg.textContent = errorText(e2); busy(go, false); }
      } }, h("label", { for: "code" }, t("signin.card")), input, h("p.muted#codehelp", t("signin.card.help")), msg, h("div.acts", go));
      const again = signedOutHere() ? h("button.btn.big", { type: "button", onclick: async () => {
        try { done(await post("/session", {}, { quiet401: true })); } catch { msg.textContent = t("signin.again.no"); }
      } }, t("signin.again")) : null;
      fill(sheet, h("h1", t("signin.title")), again, again ? h("p.muted", t("signin.again.or")) : null, form,
        h("button.link", { type: "button", onclick: () => passwordForm() }, t("signin.withPassword")));
      input.focus();
    }

    function passwordForm() {
      const name = h("input.field#who", { name: "username", autocomplete: "username", autocapitalize: "none", spellcheck: "false" });
      const msg = h("p.err", { role: "alert" });
      const next = h("button.btn.primary.big", { type: "submit", "data-label": t("next") }, t("next"));
      const form = h("form", { onsubmit: async (e) => {
        e.preventDefault();
        const n = name.value.trim();
        if (!n) { msg.textContent = t("err.nameEmpty"); name.focus(); return; }
        busy(next, true);
        try {
          await get("/sign-in/check?" + q({ sign_in_name: n }), { quiet401: true });
          passwordStep(n);
        } catch (e2) {
          busy(next, false);
          if (e2.code === "secure_connection_required") secureOnly(n); else msg.textContent = errorText(e2);
        }
      } }, h("label", { for: "who" }, t("signin.name")), name, msg, h("div.acts",
        h("button.btn.big", { type: "button", onclick: () => cardForm("", null) }, t("back")), next));
      fill(sheet, h("h1", t("signin.password.title")), form);
      name.focus();
    }

    function passwordStep(n) {
      const pw = h("input.field#pw", { type: "password", name: "password", autocomplete: "current-password" });
      const msg = h("p.err", { role: "alert" });
      const go = h("button.btn.primary.big", { type: "submit", "data-label": t("signin.go") }, t("signin.go"));
      const form = h("form", { onsubmit: async (e) => {
        e.preventDefault();
        busy(go, true);
        try { done(await post("/session", { sign_in_name: n, password: pw.value })); } catch (e2) { msg.textContent = errorText(e2); busy(go, false); pw.select(); }
      } },
      h("input", { type: "text", name: "username", autocomplete: "username", value: n, hidden: true, readonly: true }),
      h("p", n), h("label", { for: "pw" }, t("signin.password")), pw, msg,
      h("div.acts", h("button.btn.big", { type: "button", onclick: () => passwordForm() }, t("back")), go));
      fill(sheet, h("h1", t("signin.password.title")), form);
      pw.focus();
    }

    function secureOnly(n) {
      const secure = `https://${location.host}/`;
      fill(sheet, h("h1", t("signin.secureOnly")),
        h("p", t("signin.secureOnly.more", { name: n })),
        h("div.acts",
          h("a.btn.primary.big", { href: secure }, icon("lock"), t("signin.openSecure")),
          h("button.btn.big", { type: "button", onclick: () => cardForm("", null) }, t("back"))));
    }

    async function trust() {
      fill(sheet, h("h1", t("trust.title")), h("div.spin"));
      let c = null;
      try { c = await get("/certificate", { quiet401: true }); } catch { /* shown below */ }
      fill(sheet, h("h1", t("trust.title")),
        h("p", t("trust.more")),
        c ? h("dl.kv", h("dt", t("trust.fingerprint")), h("dd.mono", c.fingerprint_sha256)) : h("p.err", t("trust.none")),
        c ? h("a.btn.big", { href: c.download, download: "deltos-box-ca.crt" }, icon("download"), t("trust.download")) : null,
        h("p.muted", t("trust.check")),
        h("div.acts", h("button.btn.big", { type: "button", onclick: () => cardForm("", null) }, t("back"))));
    }
  });
}

export const signedInAs = (s) => $("#meBtn") && s?.display_name;
