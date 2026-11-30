// About this box: what the box says about itself (GET /status), how this
// device is connected, and how to make this device trust the box so it can
// use the secure connection (docs/box-certificates.md §5). Then where the
// reading comes from (each pack's licence and attribution, contract §11), the
// licences of the software itself (GET /notices, loaded only when asked), and
// where to get help (docs/webos.md, stage 25).
import { h, fill } from "../dom.js";
import { icon } from "../icons.js";
import { t } from "../i18n.js";
import { get } from "../api.js";
import { ctx } from "../shell.js";
import { boxWide } from "../apps.js";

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
    h("p.muted", t("about.private")),
    h("h3", t("about.help")),
    h("p", t(boxWide(ctx.session, "admin.console") ? "about.help.admin" : "about.help.more")),
    h("h3", t("about.reading")),
    h("p", t("about.reading.more")),
    packCredits(ctx.packs || []),
    h("h3", t("about.software")),
    h("p", t("about.software.more")),
    softwareNotices());
  fill(main, body);
}

/** Each pack this person can read, with its licence, credit and source. */
function packCredits(packs) {
  if (!packs.length) return h("p.muted", t("about.reading.none"));
  return h("div.rows.credits", packs.map((p) => h("div.row",
    h("div.tx",
      h("b", p.name + (p.version ? ` · ${p.version}` : "")),
      h("small", t("about.licence", { licence: p.license || t("about.notStated") })),
      h("small", t("about.credit", { credit: p.attribution || t("about.notStated") })),
      p.source_url ? h("small.mono", p.source_url) : null))));
}

/** DeltOS's own licence, then every outside crate it is built from. */
function softwareNotices() {
  const out = h("div.notices");
  const show = async () => {
    fill(out, h("div.spin"));
    let n;
    try { n = await get("/notices"); } catch { return fill(out, h("p.muted", t("about.software.failed")), button); }
    const filter = h("input.field", { type: "search", placeholder: t("about.software.find"), "aria-label": t("about.software.find") });
    const list = h("div.rows");
    const draw = () => {
      const q = filter.value.trim().toLowerCase();
      const ps = n.packages.filter((p) => !q || p.name.toLowerCase().includes(q) || p.licence.toLowerCase().includes(q));
      fill(list, ps.slice(0, 400).map((p) => notice(p, n.texts)));
    };
    filter.addEventListener("input", draw);
    fill(out,
      h("details.licitem", h("summary", h("b", "DeltOS"), h("small", n.deltos.licence)), h("pre.licence", n.deltos.text)),
      h("p.muted", t("about.software.count", { n: n.packages.length })),
      filter, list);
    draw();
  };
  const button = h("button.btn", { type: "button", onclick: show }, icon("info"), t("about.software.show"));
  fill(out, button);
  return out;
}

function notice(p, texts) {
  const d = h("details.licitem",
    h("summary", h("b", `${p.name} ${p.version}`), h("small", p.licence)));
  // the texts are long: put them in only when opened
  d.addEventListener("toggle", () => {
    if (!d.open || d.dataset.filled) return;
    d.dataset.filled = "1";
    d.append(h("div.noticebody",
      p.repository ? h("p.mono.muted", p.repository) : null,
      p.notices.length ? p.notices.map((i) => h("pre.licence", texts[i]))
        : h("p.muted", t("about.software.noFile", { licence: p.licence, authors: (p.authors || []).join(", ") || t("about.notStated") }))));
  });
  return d;
}
