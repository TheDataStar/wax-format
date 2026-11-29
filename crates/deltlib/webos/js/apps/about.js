// About this box: what the box says about itself (GET /status), how this
// device is connected, and how to make this device trust the box so it can
// use the secure connection (docs/box-certificates.md §5).
import { h, fill } from "../dom.js";
import { icon } from "../icons.js";
import { t } from "../i18n.js";
import { get } from "../api.js";
import { ctx } from "../shell.js";

const WEBOS_VERSION = (/\/os\/([0-9a-f]+)\//.exec(import.meta.url) || [])[1] || "";

export async function mount(win) {
  win.app.width = 720;
  const main = h("div.scroll", h("div.spin"));
  fill(win.body, h("div.pane", main));
  const [st, cert] = await Promise.all([get("/status").catch(() => null), get("/certificate").catch(() => null)]);
  const secure = location.protocol === "https:";
  const body = h("div.set",
    h("h2", t("about.title")),
    h("dl.kv",
      h("dt", t("about.address")), h("dd.mono", location.host),
      h("dt", t("about.packs")), h("dd", st ? String(st.packs) : "—"),
      h("dt", t("about.server")), h("dd.mono", st ? `deltd ${st.version} · API ${st.api} · WAX ${st.format}` : "—"),
      h("dt", t("about.webos")), h("dd.mono", WEBOS_VERSION),
      st?.damaged_packs ? h("dt", t("about.damaged")) : null, st?.damaged_packs ? h("dd", String(st.damaged_packs)) : null),
    h("h3", t("about.connection")),
    h("div.note" + (secure ? "" : ".warn"), icon(secure ? "lock" : "unlock"),
      h("div", h("b", t(secure ? "conn.secure" : "conn.plain")), h("div.muted", t(secure ? "conn.secure.more" : "conn.plain.more")))),
    !secure && st?.features?.https ? h("p", h("a.btn", { href: `https://${location.host}/` }, icon("lock"), t("signin.openSecure"))) : null,
    h("h3", t("trust.title")),
    h("p", t("trust.more")),
    cert ? h("dl.kv", h("dt", t("trust.fingerprint")), h("dd.mono", cert.fingerprint_sha256)) : h("p.muted", t("trust.none")),
    cert ? h("p", h("a.btn", { href: cert.download, download: "deltos-box-ca.crt" }, icon("download"), t("trust.download"))) : null,
    h("p.muted", t("trust.check")),
    h("h3", t("about.you")),
    h("p", t("about.you.more", { name: ctx.session.display_name })),
    h("p.muted", t("about.private")));
  fill(main, body);
}
