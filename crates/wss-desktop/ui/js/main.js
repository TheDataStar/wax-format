// Wax Service Shell for the desktop: the window.
// Screens: Home (start a pack, your packs), New website (check the site,
// say what the pack is, start), New from a file, a pack's page (live
// capture, result, preview, settings) and Settings.
// Laws of UX followed on purpose: one obvious first action (Hick), a URL
// bar and file tiles people already know (Jakob), steps that show how far
// along you are (goal gradient), answers within a few hundred milliseconds
// with the work shown as it happens (Doherty), the detailed crawl settings
// tucked away until wanted (progressive disclosure, Tesler).
import { call, pick } from "./bridge.js";
import { h, ic, $, bytes, num, ago, duration } from "./dom.js";
import { icon } from "./icons.js";

let OPTIONS = null;
let poll = null;

const KIND = {
  website: { icon: "globe", label: "Website" },
  zim: { icon: "archive", label: "ZIM file" },
  epub: { icon: "book", label: "EPUB book" },
  pdf: { icon: "pdf", label: "PDF" },
  folder: { icon: "folder", label: "Folder of web pages" },
};

const STATUS = {
  new: "Not built yet",
  building: "Building",
  needs_review: "Needs review",
  reviewed: "Ready for DeltOS",
  failed: "Didn't finish",
  stopped: "Stopped",
};

const PHASES = [
  ["checking", "Check the site's rules"],
  ["capturing", "Capture pages"],
  ["linking", "Fix links"],
  ["building", "Compress and index"],
];

// ---------------------------------------------------------------- helpers

function toast(msg, bad = false) {
  const t = $("#toast");
  t.textContent = msg;
  t.className = "toast" + (bad ? " bad" : "");
  t.hidden = false;
  clearTimeout(toast.t);
  toast.t = setTimeout(() => (t.hidden = true), bad ? 7000 : 3500);
}

async function attempt(f) {
  try {
    return await f();
  } catch (e) {
    toast(String(e.message || e), true);
    throw e;
  }
}

function chip(status) {
  return h("span.chip", { class: status }, STATUS[status] || status);
}

function render(...nodes) {
  stopPolling();
  const m = $("#main");
  m.replaceChildren(h("div.page", ...nodes));
  m.scrollTop = 0;
}

function stopPolling() {
  liveToken++;
  if (poll) clearTimeout(poll);
  poll = null;
}

function go(hash) {
  if (location.hash === hash) route();
  else location.hash = hash;
}

function hostOf(u) {
  try {
    const x = new URL(u);
    return x.host + (x.pathname === "/" ? "" : x.pathname);
  } catch {
    return u;
  }
}

function defaultVersion() {
  const d = new Date();
  return `${d.getFullYear()}.${String(d.getMonth() + 1).padStart(2, "0")}.1`;
}

// ---------------------------------------------------------------- sidebar

async function refreshSide() {
  const o = await call("overview");
  const list = $("#nav-projects");
  list.replaceChildren(
    ...o.projects.map(({ project: p, running }) =>
      h("li", h("a.nav", { href: `#/p/${p.id}`, "data-id": p.id, title: `${p.name} · ${STATUS[running ? "building" : p.status]}` },
        h("span.dot", { class: running ? "building" : p.status }),
        h("span.name", p.name)))
    )
  );
  if (!o.projects.length) list.append(h("li.navempty", "Packs you make show up here."));
  markNav();
  return o;
}

function markNav() {
  const hash = location.hash || "#/";
  for (const a of document.querySelectorAll(".side a.nav")) {
    const here = a.getAttribute("href") === hash || (a.dataset.id && hash.startsWith(`#/p/${a.dataset.id}`));
    if (here) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
}

// ---------------------------------------------------------------- home

async function home() {
  const o = await refreshSide();
  const url = h("input", { type: "url", id: "home-url", placeholder: "https://example.org/guide/", "aria-label": "Website address", autocomplete: "off", spellcheck: "false" });
  const start = () => {
    const v = url.value.trim();
    if (!v) return url.focus();
    go(`#/new/website?url=${encodeURIComponent(v)}`);
  };
  url.addEventListener("keydown", (e) => e.key === "Enter" && start());

  const tile = (kind, help) =>
    h("button.tile", { type: "button", onclick: () => go(`#/new/file/${kind}`) },
      h("span.ic", ic(KIND[kind].icon)), h("strong", KIND[kind].label), h("span.small", help));

  const cards = o.projects.map(({ project: p, running, pack_on_disk }) => {
    const b = p.last_build;
    const st = running ? "building" : p.status;
    return h("a.packcard", { href: `#/p/${p.id}` },
      h("div.top", h("span.kind", ic(KIND[p.kind].icon)),
        h("div", { style: "min-width:0;flex:1" }, h("div.name", p.name), h("div.src", hostOf(p.source)))),
      h("div", chip(st)),
      h("div.facts",
        b ? h("span", `${num(b.entries)} files`) : null,
        b && pack_on_disk ? h("span", bytes(b.pack_bytes)) : null,
        h("span", `Changed ${ago(p.updated_at)}`)));
  });

  render(
    h("section.hero",
      h("h1", "Capture a website"),
      h("p.muted", "Type a web address. We'll check what can be saved, then turn the site into a pack that works with no internet."),
      h("div.urlbar", url, h("button.primary.big", { type: "button", onclick: start }, ic("search"), "Check site")),
      h("div.examples", "Tip: start from the page that links to everything you want, like a guide's contents page.")),
    h("section",
      h("div.sectionhead", h("h2", "Or convert a file")),
      h("div.tiles",
        tile("zim", "An offline Wikipedia or other Kiwix file."),
        tile("epub", "An e-book."),
        tile("pdf", "A document or worksheet."),
        tile("folder", "A saved website or a folder of pages."))),
    h("section",
      h("div.sectionhead", h("h2", "Your packs"), h("span.muted.small", o.projects.length ? `${o.projects.length} in all` : "")),
      cards.length ? h("div.grid", cards) : h("div.empty", "Nothing here yet. Capture a website or convert a file to make your first pack."))
  );
  if (!o.projects.length) url.focus();
}

// ---------------------------------------------------------------- the pack form

/** "About this pack": name, kind, licence, credit, edition, who can run it. */
function aboutForm(init, { needsLicence = true, clues = null, site = false, stated = null } = {}) {
  // `stated`: what a file says about itself (check_file). What it states
  // goes into the pack as it is, so those fields are not asked; a ZIM also
  // fixes its name, edition and language.
  const fixed = !!(stated && stated.source_decides);
  const askLicence = !(stated && stated.licence);
  const askCredit = !(stated && stated.credit);
  const pack = init.pack || {};
  const name = h("input", { type: "text", id: "f-name", value: init.name || "", autocomplete: "off" });

  const cat = h("div.choices", { role: "radiogroup", "aria-labelledby": "f-cat-l" },
    OPTIONS.categories.map((c) =>
      h("label.choice", h("input", { type: "radio", name: "category", value: c.value, checked: pack.category === c.value }),
        h("strong", c.label), h("span", c.help))));

  const lic = h("select", { id: "f-lic" },
    h("option", { value: "" }, stated ? "Choose the licence it is shared under…" : "Choose the licence the site states…"),
    OPTIONS.licenses.map((l) => h("option", { value: l.value, selected: pack.license === l.value }, `${l.label}`)),
    h("option", { value: "other", selected: pack.license && !OPTIONS.licenses.some((l) => l.value === pack.license) }, "Something else (type it)"));
  const licOther = h("input", { type: "text", id: "f-lic-other", placeholder: "For example: © Garden Club, shared with permission", value: pack.license && !OPTIONS.licenses.some((l) => l.value === pack.license) ? pack.license : "" });
  const licHelp = h("div.hint");
  const syncLic = () => {
    licOther.hidden = lic.value !== "other";
    const l = OPTIONS.licenses.find((x) => x.value === lic.value);
    licHelp.textContent = l ? l.help : lic.value === "other" ? "Packs with a licence typed in are checked by a person before a box takes them." : (stated ? "Look where you got it: the download page or its notes. We never guess it for you." : "Look for it at the bottom of the site's pages. We never guess it for you.");
  };
  lic.addEventListener("change", syncLic);
  syncLic();

  const attr = h("input", { type: "text", id: "f-attr", value: pack.attribution || "", placeholder: "For example: Garden Club of Springfield, garden.example.org" });
  const version = h("input", { type: "text", id: "f-ver", value: pack.version || defaultVersion(), placeholder: "2026.12.1", inputmode: "numeric" });
  const langs = h("input", { type: "text", id: "f-lang", value: pack.languages || "", placeholder: "en" });

  const preset = OPTIONS.presets[0];
  const isPreset = !pack.min_ram_bytes || (pack.min_ram_bytes === preset.min_ram_bytes && pack.min_storage_bytes === preset.min_storage_bytes && pack.arch === preset.arch);
  const mib = (b) => (b ? Math.round(b / 1048576) : "");
  const ram = h("input", { type: "number", id: "f-ram", min: "1", value: mib(pack.min_ram_bytes ?? preset.min_ram_bytes) });
  const sto = h("input", { type: "number", id: "f-sto", min: "1", value: mib(pack.min_storage_bytes ?? preset.min_storage_bytes) });
  const arch = h("select", { id: "f-arch" }, OPTIONS.arches.map((a) => h("option", { value: a.value, selected: (pack.arch || "any") === a.value }, a.label)));
  const custom = h("div.row3",
    h("div", h("label", { for: "f-ram" }, "Memory it needs (MiB)"), ram),
    h("div", h("label", { for: "f-sto" }, "Free space beside it (MiB)"), sto),
    h("div", h("label", { for: "f-arch" }, "Processor"), arch));
  const reqs = h("div.choices", { role: "radiogroup", "aria-label": "Which boxes can use it", style: "grid-template-columns:1fr 1fr" },
    h("label.choice", h("input", { type: "radio", name: "req", value: "preset", checked: isPreset }), h("strong", preset.label), h("span", preset.help)),
    h("label.choice", h("input", { type: "radio", name: "req", value: "custom", checked: !isPreset }), h("strong", "Set it myself"), h("span", "For packs that hold programs or very large media.")));
  const syncReq = () => (custom.hidden = reqs.querySelector("input:checked").value !== "custom");
  reqs.addEventListener("change", syncReq);
  syncReq();

  // What the site itself says about its licence and credit: shown with
  // the site's own words and where, applied only when the person clicks.
  const found = h("div.found", { id: "lic-found", "aria-live": "polite" });
  const shortPage = (u) => { try { const x = new URL(u); return x.pathname + x.search; } catch { return u; } };
  function showClues(c, emptyNote) {
    const rows = [];
    for (const st of askLicence ? c.licences || [] : []) {
      const l = OPTIONS.licenses.find((x) => x.value === st.license);
      const says = stated ? `The file says “${st.said}” (${st.page})` : `The site says “${st.said}” on ${shortPage(st.page)}`;
      rows.push(l
        ? h("li.ok", ic("check"), h("span", `${says}. `,
            h("button.link.inline", { type: "button", "data-use": l.value, onclick: () => { lic.value = l.value; syncLic(); errs.license.hidden = true; lic.focus(); } }, `Use ${l.label}`)))
        : h("li.warn", ic("warn"), h("span", `${says}: ${st.why_not}.`)));
    }
    if (c.all_rights_reserved && !stated) rows.push(h("li.warn", ic("warn"), "The site says “All rights reserved” and names no licence packs carry. Ask the owner before sharing a pack of it."));
    if (c.credit && askCredit) rows.push(h("li.ok", ic("check"), h("span", stated ? `It credits “${c.credit}” (${c.credit_page}). ` : `It credits “${c.credit}” on ${shortPage(c.credit_page)}. `,
      h("button.link.inline", { type: "button", id: "use-credit", onclick: () => { attr.value = c.credit; errs.attribution.hidden = true; attr.focus(); } }, "Use it as the credit line"))));
    if (!rows.length && emptyNote) rows.push(h("li", ic("info"), emptyNote));
    found.replaceChildren(rows.length ? h("ul.checks", rows) : "");
  }
  if (clues && stated) showClues(clues, askLicence ? "Nothing inside the file says which licence it is under. Look where you got it, and choose it above." : null);
  else if (clues) showClues(clues, `Nothing about a licence on the ${clues.pages_read.length === 1 ? "start page" : `${clues.pages_read.length} pages read`}. If the site states it on another page, read it below.`);
  let readFrom = null;
  if (site) {
    const addr = h("input", { type: "url", id: "f-lic-page", placeholder: "https://example.org/about/licence", spellcheck: "false" });
    const readBtn = h("button", { type: "button", id: "f-lic-read" }, "Read it");
    const doRead = async () => {
      if (!addr.value.trim()) return addr.focus();
      readBtn.disabled = true;
      try {
        showClues(await call("read_licence", { url: addr.value.trim() }), "That page says nothing we can read about a licence or who made it.");
      } catch (e) {
        found.replaceChildren(h("ul.checks", h("li.bad", ic("warn"), String(e.message || e))));
      } finally {
        readBtn.disabled = false;
      }
    };
    readBtn.addEventListener("click", doRead);
    addr.addEventListener("keydown", (e) => e.key === "Enter" && (e.preventDefault(), doRead()));
    readFrom = h("div.field", h("label", { for: "f-lic-page" }, "Licence stated on another page?"),
      h("div.inline-row", addr, readBtn), h("div.hint", "Give the page's address and we'll show what it says. Nothing is chosen until you click."));
  }

  const errs = {};
  const err = (k) => (errs[k] = h("div.err", { role: "alert", hidden: true }));
  const el = h("div",
    h("div.field", { hidden: fixed }, h("label", { for: "f-name" }, "Name"), name, h("div.hint", "What people see in the DeltOS library."), err("name")),
    h("div.field", h("label", { id: "f-cat-l" }, "What kind of content is it?"), cat, err("category")),
    h("div.row2",
      h("div.field", { hidden: !askLicence }, h("label", { for: "f-lic" }, needsLicence ? "Licence" : "Licence, if the file doesn't say"), lic, licOther, licHelp, err("license")),
      h("div.field", { hidden: !askCredit }, h("label", { for: "f-attr" }, needsLicence ? "Credit line" : "Credit line, if the file doesn't say"), attr, h("div.hint", "Who made it, shown with the pack. Required by most licences."), err("attribution"))),
    found,
    readFrom,
    h("div.row2", { hidden: fixed },
      h("div.field", h("label", { for: "f-ver" }, "Edition"), version, h("div.hint", "Year, month and a number: the first edition this month is .1. A newer edition needs a higher one."), err("version")),
      h("div.field", h("label", { for: "f-lang" }, "Language"), langs, h("div.hint", "Language code, like en or es. Left empty, the site's own is used."))),
    h("div.field", h("label", "Which DeltOS boxes can use it"), reqs, custom, err("req")));

  function read() {
    for (const e of Object.values(errs)) e.hidden = true;
    let ok = true;
    const bad = (k, msg) => { errs[k].textContent = msg; errs[k].hidden = false; ok = false; };
    const v = (x) => x.value.trim();
    const category = el.querySelector("input[name=category]:checked")?.value;
    if (!v(name)) bad("name", "Give the pack a name.");
    if (!category) bad("category", "Choose what kind of content it is. We never pick one for you.");
    const license = lic.value === "other" ? v(licOther) : lic.value;
    if (needsLicence && askLicence && !license) bad("license", stated ? "Choose the licence it is shared under, or type it." : "Choose the licence the site states, or type it.");
    if (needsLicence && askCredit && !v(attr)) bad("attribution", "Say who made it.");
    if (!fixed && !/^\d{4}\.(0[1-9]|1[0-2])\.[1-9]\d*$/.test(v(version))) bad("version", "Write it as year.month.number, like 2026.12.1.");
    const useCustom = reqs.querySelector("input:checked").value === "custom";
    const r = useCustom ? Math.round(Number(ram.value) * 1048576) : preset.min_ram_bytes;
    const s = useCustom ? Math.round(Number(sto.value) * 1048576) : preset.min_storage_bytes;
    if (!(r > 0 && s > 0)) bad("req", "Memory and free space must be more than zero.");
    if (!ok) {
      el.querySelector(".err:not([hidden])")?.closest(".field")?.scrollIntoView({ block: "center", behavior: "smooth" });
      return null;
    }
    return {
      name: v(name),
      pack: {
        category,
        license: (askLicence && license) || null,
        attribution: (askCredit && v(attr)) || null,
        version: v(version),
        languages: v(langs) || null,
        min_ram_bytes: r,
        min_storage_bytes: s,
        arch: useCustom ? arch.value : preset.arch,
      },
    };
  }
  return { el, read };
}

/** When a capture stops, in words. No limit unless the person set one. */
function stopsAfter(c) {
  const parts = [];
  if (c.max_pages) parts.push(`${num(c.max_pages)} pages`);
  if (c.max_depth != null) parts.push(`at most ${c.max_depth} ${c.max_depth === 1 ? "click" : "clicks"} from the start page`);
  return parts.length ? parts.join(", ") : "Nothing left to find: every page in this part of the site, with no limit. Addresses that never end, like a calendar's next month, are noticed and not followed.";
}

/** The crawl settings, behind "Change what's captured". */
function crawlForm(c, probe) {
  const f = (id, label, input, hint) => h("div.field", h("label", { for: id }, label), input, hint ? h("div.hint", hint) : null);
  const prefix = h("input", { type: "text", id: "c-prefix", value: c.path_prefix ?? probe?.path_prefix ?? "/", spellcheck: "false" });
  const pages = h("input", { type: "number", id: "c-pages", min: "1", value: c.max_pages ?? "", placeholder: "No limit" });
  const depth = h("input", { type: "number", id: "c-depth", min: "0", value: c.max_depth ?? "", placeholder: "No limit" });
  const delay = h("input", { type: "number", id: "c-delay", min: "0", step: "0.1", value: c.delay_ms / 1000 });
  const excl = h("textarea", { id: "c-excl", rows: 3, spellcheck: "false", placeholder: "/login\n/search" }, (c.exclude || []).join("\n"));
  const hosts = h("textarea", { id: "c-hosts", rows: 2, spellcheck: "false", placeholder: "images.example.org" }, (c.file_hosts || []).join("\n"));
  const tick = (id, checked, label, hint) => {
    const box = h("input", { type: "checkbox", id });
    box.checked = !!checked;
    return [box, h("label.tick", { for: id }, box, h("span", h("span.t", label), h("span.hint", hint)))];
  };
  const [noScripts, noScriptsEl] = tick("c-noscripts", c.leave_out_scripts, "Leave out scripts",
    "Pages are saved without their scripts, showing what they show with scripts off. Good for sites whose pages already show their text; Things to check lists any page left almost empty.");
  const lookHint = (b) => b
    ? `Opens each page in ${b} on this computer, lets its scripts run, and saves what it then shows, without the scripts. For sites that build their pages in the browser. Each page takes a moment longer.`
    : "Needs Google Chrome, Microsoft Edge or Chromium on this computer, and none was found.";
  const [render, renderEl] = tick("c-render", c.render_pages, "Save pages as they look", lookHint(probe?.browser));
  const setBrowser = (b) => {
    renderEl.querySelector(".hint").textContent = lookHint(b);
    render.disabled = !b && !render.checked;
  };
  if (probe) setBrowser(probe.browser);
  else call("page_tools").then((t) => setBrowser(t.browser)).catch(() => {});
  const [sitemap, sitemapEl] = tick("c-sitemap", c.use_sitemap,
    probe && probe.sitemap_pages ? `Also start from the site's page list (${num(probe.sitemap_pages)} ${probe.sitemap_pages === 1 ? "page" : "pages"} here)` : "Also start from the site's page list",
    "Many sites list their pages in a sitemap. Pages there are saved even when no link leads to them, still inside this part of the site.");
  const el = h("div",
    f("c-prefix", "Stay inside this part of the site", prefix, "Only pages whose address starts with this are followed. Pictures and styles they use are saved from anywhere on the same site."),
    h("div.row3",
      f("c-pages", "Most pages to save", pages, "Leave empty to save the whole part of the site."),
      f("c-depth", "How many clicks deep", depth, "Counted from the start page. Leave empty for no limit."),
      f("c-delay", "Pause between requests (seconds)", delay, "Kinder to the site. Its robots.txt can only make this longer.")),
    f("c-excl", "Skip addresses containing", excl, "One per line, like /login or /search."),
    h("div.field", renderEl, noScriptsEl, sitemapEl),
    f("c-hosts", "Also save pictures and styles from these sites", hosts, "One per line, like images.example.org. Only files pages need are saved from them, never their pages."));
  return {
    el,
    read() {
      return {
        max_pages: pages.value.trim() === "" ? null : Math.max(1, parseInt(pages.value, 10) || 1),
        max_depth: depth.value.trim() === "" ? null : Math.max(0, parseInt(depth.value, 10) || 0),
        path_prefix: prefix.value.trim() || null,
        exclude: excl.value.split("\n").map((s) => s.trim()).filter(Boolean),
        delay_ms: Math.max(0, Math.round(Number(delay.value) * 1000) || 0),
        timeout_secs: c.timeout_secs,
        leave_out_scripts: noScripts.checked,
        use_sitemap: sitemap.checked,
        render_pages: render.checked,
        file_hosts: hosts.value.split("\n").map((s) => s.trim()).filter(Boolean),
      };
    },
  };
}

function steps(now) {
  const names = ["Check the site", "About the pack", "Capture"];
  return h("ol.steps", { "aria-label": "Steps" },
    names.map((n, i) => h("li", { class: i < now ? "done" : i === now ? "now" : "", "aria-current": i === now ? "step" : null },
      h("span.n", i < now ? ic("check") : String(i + 1)), n)));
}

// ---------------------------------------------------------------- new website

async function newWebsite(params) {
  await refreshSide();
  const url = h("input", { type: "url", id: "w-url", value: params.get("url") || "", placeholder: "https://example.org/guide/", "aria-label": "Website address", spellcheck: "false" });
  const checkBtn = h("button.primary.big", { type: "button" }, ic("search"), "Check site");
  const result = h("div.stack", { "aria-live": "polite" });
  const stepsBox = h("div", steps(0));
  let crawl = { ...OPTIONS.crawl_defaults };
  let probe = null;

  render(
    h("div.head", h("div.titles",
      h("div.crumb", h("a", { href: "#/" }, "Home"), h("span", "/"), h("span", "New website pack")),
      h("h1", "Capture a website"))),
    stepsBox,
    h("section.card",
      h("label", { for: "w-url" }, "Website address"),
      h("div.urlbar", { style: "margin-top:0" }, url, checkBtn)),
    result);

  async function check() {
    const v = url.value.trim();
    if (!v) return url.focus();
    checkBtn.disabled = true;
    result.replaceChildren(h("section.card", h("p.muted", "Checking the site's rules and reading its start page…"), h("div.progress.indet", h("div"))));
    try {
      probe = await call("check_site", { url: v, crawl });
    } catch (e) {
      result.replaceChildren(h("section.card", h("ul.checks", h("li.bad", ic("warn"), h("span", String(e.message || e))))));
      return;
    } finally {
      checkBtn.disabled = false;
    }
    showProbe();
  }
  checkBtn.addEventListener("click", check);
  url.addEventListener("keydown", (e) => e.key === "Enter" && check());

  // Pages built by scripts: say so, and offer saving them as they look.
  function scriptsLine(p) {
    const words = (n) => `${num(n)} ${n === 1 ? "word" : "words"}`;
    if (crawl.render_pages) {
      if (!p.browser) return h("li.bad", ic("warn"), "Saving pages as they look needs Google Chrome, Microsoft Edge or Chromium on this computer, and none was found.");
      return h("li.ok", ic("check"), `Each page is saved as it looks, opened in ${p.browser}${p.words_rendered != null ? ` (the start page shows ${words(p.words_rendered)})` : ""}.`);
    }
    if (!p.needs_scripts) return null;
    const empty = `This page builds its content with scripts. Saved as the site sends it, it shows ${words(p.words)}.`;
    if (!p.browser) return h("li.warn", ic("warn"), `${empty} Saving it as it looks needs Google Chrome, Microsoft Edge or Chromium on this computer.`);
    if (p.words_rendered != null && p.words_rendered < 8) {
      return h("li.warn", ic("warn"), `${empty} Even after its scripts run in ${p.browser} it shows ${words(p.words_rendered)}, so it may need a sign-in or a click.`);
    }
    const turnOn = h("button.link.inline", { type: "button", id: "use-render", onclick: () => { crawl = { ...crawl, render_pages: true }; showProbe(); } }, "Save pages as they look");
    return h("li.warn", ic("warn"), h("span", `${empty} Opened in ${p.browser}, it shows ${p.words_rendered != null ? words(p.words_rendered) : "more"}. `, turnOn));
  }

  function showProbe() {
    const p = probe;
    const okToGo = !p.problem;
    const sec = (ms) => (ms % 1000 ? (ms / 1000).toFixed(1) : ms / 1000);
    const scope = h("dl.scope",
      h("dt", "Start page"), h("dd.mono", p.final_url),
      h("dt", "Follows links in"), h("dd", h("span.mono", `${new URL(p.final_url).host}${p.path_prefix}`), " and below"),
      h("dt", "Stops after"), h("dd", stopsAfter(crawl)),
      h("dt", "Pace"), h("dd", `One request every ${sec(p.delay_ms)} s`, p.site_delay_ms && p.site_delay_ms > crawl.delay_ms ? " (the site asks for this)" : ""));
    const checks = h("ul.checks",
      p.has_robots_txt
        ? h("li.ok", ic("check"), "The site has a robots.txt with crawler rules. We follow them.")
        : h("li.ok", ic("check"), "The site sets no crawler rules (no robots.txt)."),
      p.problem
        ? h("li.bad", ic("warn"), `Can't start: ${p.problem}.`)
        : h("li.ok", ic("check"), `The start page opens${p.title ? `: “${p.title}”` : ""}.`),
      okToGo && h("li", { class: p.links_in_scope ? "ok" : "warn" }, ic(p.links_in_scope ? "check" : "warn"),
        p.links_in_scope ? `It links to ${num(p.links_in_scope)} pages we'll follow.` : "It links to no pages we would follow. Only this page would be saved; try a page higher up the site."),
      okToGo && p.links_elsewhere > 0 && h("li.warn", ic("ext"), `${num(p.links_elsewhere)} links go to other sites. Those stay as links and won't open offline.`),
      okToGo && p.sitemap_pages && h("li", { class: crawl.use_sitemap ? "ok" : "" }, ic(crawl.use_sitemap ? "check" : "info"),
        `The site lists ${num(p.sitemap_pages)} ${p.sitemap_pages === 1 ? "page" : "pages"} here in its sitemap. ${crawl.use_sitemap ? "We'll start from those too." : "Under “Change what's captured” you can start from that list too."}`),
      okToGo && scriptsLine(p),
      crawl.leave_out_scripts && !crawl.render_pages && h("li", ic("info"), "Scripts will be left out."));

    const cf = crawlForm(crawl, p);
    const apply = h("button", { type: "button", onclick: () => { crawl = cf.read(); check(); } }, ic("reload"), "Check again with these settings");
    const more = h("details.more", h("summary", ic("fwd"), "Change what's captured"), h("div.body", cf.el, h("div.bar", apply)));

    const next = h("button.primary.big", { type: "button", disabled: !okToGo }, "Continue", ic("fwd"));
    result.replaceChildren(
      h("section.card",
        h("div.sitehead", h("span.globe", ic("globe")),
          h("div", h("h2", p.title || new URL(p.final_url).host), h("div.muted.small", "This is what will be captured"))),
        scope, checks, more),
      h("div.bar", next));
    next.addEventListener("click", () => { crawl = cf.read(); about(); });
    next.focus();
  }

  function about() {
    stepsBox.replaceChildren(steps(1));
    const form = aboutForm({ name: probe.title || new URL(probe.final_url).host, pack: { languages: probe.language } }, { clues: probe.licence, site: true });
    const startBtn = h("button.primary.big", { type: "button" }, ic("play"), "Start capture");
    const back = h("button.quiet", { type: "button", onclick: () => { stepsBox.replaceChildren(steps(0)); showProbe(); } }, ic("back"), "Back");
    result.replaceChildren(
      h("section.card", h("h2", "About this pack"), h("p.muted", "DeltOS shows this with the pack. Nothing here is chosen for you: below the licence is what the site itself says about it, and you decide."), form.el),
      h("div.bar", back, h("span.grow"), startBtn));
    $("#f-name").focus();
    startBtn.addEventListener("click", async () => {
      const f = form.read();
      if (!f) return;
      startBtn.disabled = true;
      try {
        const p = await attempt(() => call("create_project", { name: f.name, source: probe.final_url, recipe: { pack: f.pack, crawl } }));
        await attempt(() => call("build", { id: p.id }));
        go(`#/p/${p.id}`);
      } catch {
        startBtn.disabled = false;
      }
    });
  }

  if (url.value) check();
  else url.focus();
}

// ---------------------------------------------------------------- new from a file

/** "120 pages, 40 pictures and 3 videos". */
function countWords(counts) {
  const one = { pages: "page", articles: "article", chapters: "chapter", pictures: "picture", videos: "video", "sound files": "sound file", PDFs: "PDF", "other files": "other file" };
  const parts = counts.map((c) => `${num(c.n)} ${c.n === 1 ? one[c.what] || c.what : c.what}`);
  return parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}` : parts[0] || "";
}

/** What a file says about itself (check_file), as a list. */
function fileChecks(c, kind) {
  const what = kind === "folder" ? "folder" : kind === "epub" ? "book" : "file";
  const rows = [];
  for (const p of c.problems) rows.push(h("li.bad", ic("warn"), p));
  rows.push(h("li.ok", ic("check"), c.title ? `It's called “${c.title}”.` : `It doesn't give itself a name; the ${what}'s name is used.`));
  if (c.counts.length) rows.push(h("li.ok", ic("check"), `It holds ${countWords(c.counts)} (${bytes(c.bytes)}).`));
  if (c.licence) {
    const l = OPTIONS.licenses.find((x) => x.value === c.licence_id);
    rows.push(l
      ? h("li.ok", ic("check"), `It states its licence: ${l.label}. The pack keeps it.`)
      : h("li.warn", ic("warn"), `It states its licence as “${c.licence}”. The pack keeps these words, and a person checks them before a box takes the pack.`));
  } else if (kind !== "zim") {
    rows.push(h("li.warn", ic("warn"), `It doesn't state a licence. Choose the one it is shared under below.`));
  }
  // "N/A" and the like are named in the notes instead
  if (c.credit && !/^(n\/?a|none|unknown|-)$/i.test(c.credit.trim())) rows.push(h("li.ok", ic("check"), `It credits “${c.credit}”.`));
  if (c.edition) rows.push(h("li.ok", ic("check"), `Its edition is ${c.edition}, from the date inside it.`));
  if (c.languages) rows.push(h("li.ok", ic("check"), `Its language is ${c.languages}.`));
  if (c.videos || c.sound) rows.push(h("li", ic("info"), `It has ${c.videos && c.sound ? "videos and sound" : c.videos ? "videos" : "sound"}; they are kept as they are unless you make videos smaller in the pack's settings.`));
  for (const n of c.notes) rows.push(h("li.warn", ic("warn"), n));
  return h("ul.checks", { id: "file-checks" }, rows);
}

async function newFile(kind) {
  await refreshSide();
  const k = KIND[kind];
  const chosen = h("div");
  let source = null;
  const choose = h("button.primary.big", { type: "button" }, ic(k.icon), kind === "folder" ? "Choose a folder…" : `Choose ${/^[AEIOU]/.test(k.label) ? "an" : "a"} ${k.label}…`);
  render(
    h("div.head", h("div.titles",
      h("div.crumb", h("a", { href: "#/" }, "Home"), h("span", "/"), h("span", `New pack from ${/^[AEIOU]/.test(k.label) ? "an" : "a"} ${k.label.replace(/^[A-Z](?=[a-z])/, (x) => x.toLowerCase())}`)),
      h("h1", `Convert ${/^[AEIOU]/.test(k.label) ? "an" : "a"} ${k.label.replace(/^[A-Z](?=[a-z])/, (x) => x.toLowerCase())}`))),
    h("section.card", h("p.muted", kind === "zim"
      ? "A ZIM file says its own name and edition. We read what it says first, then ask only for what it leaves out."
      : "Pick the file. We read what it says about itself, then ask only for what it leaves out."), choose, chosen));
  choose.addEventListener("click", async () => {
    source = await attempt(() => pick(kind));
    if (!source) return;
    chosen.replaceChildren(h("p.mono", { style: "margin-top:12px" }, source), h("p.muted", "Reading what it says about itself…"), h("div.progress.indet", h("div")));
    let c;
    try {
      c = await call("check_file", { source });
    } catch (e) {
      chosen.replaceChildren(h("p.mono", { style: "margin-top:12px" }, source), h("ul.checks", h("li.bad", ic("warn"), String(e.message || e))));
      return;
    }
    const fileName = source.split(/[\\/]/).pop().replace(/\.(zim|epub|pdf)$/i, "").replace(/[_-]+/g, " ");
    const form = aboutForm({ name: c.title || fileName, pack: { languages: c.languages } }, { stated: c, clues: c.clues });
    const startBtn = h("button.primary.big", { type: "button", disabled: c.problems.length > 0 }, ic("play"), "Build the pack");
    chosen.replaceChildren(
      h("p.mono", { style: "margin-top:12px" }, source),
      h("h2", { style: "margin-top:16px" }, `What the ${kind === "folder" ? "folder" : kind === "epub" ? "book" : "file"} says`),
      fileChecks(c, kind),
      h("hr", { style: "border:0;border-top:1px solid var(--line);margin:16px 0" }), form.el, h("div.bar", { style: "margin-top:16px" }, startBtn));
    startBtn.addEventListener("click", async () => {
      const f = form.read();
      if (!f) return;
      // a ZIM's name, edition and language are its own (zim2wax derives them)
      if (kind === "zim") { delete f.pack.version; delete f.pack.languages; }
      for (const key of ["license", "attribution"]) if (f.pack[key] == null) delete f.pack[key];
      startBtn.disabled = true;
      try {
        const p = await attempt(() => call("create_project", { name: f.name, source, recipe: { pack: f.pack } }));
        await attempt(() => call("build", { id: p.id }));
        go(`#/p/${p.id}`);
      } catch {
        startBtn.disabled = false;
      }
    });
  });
}

// ---------------------------------------------------------------- a pack's page

async function projectPage(id, tab, params = new URLSearchParams()) {
  await refreshSide();
  let data;
  try {
    data = await call("project", { id });
    data.publisher = await call("publisher_key");
  } catch (e) {
    render(h("div.empty", String(e.message || e)));
    return;
  }
  const P = data.project;
  const running = data.job && data.job.status === "running";
  const status = running ? "building" : P.status;
  const tabs = [["overview", "Overview"], ["pages", "Pages"], ["check", "Things to check"], ["search", "Search"], ["settings", "Settings"]];
  tab = tab || "overview";
  const tabBar = h("div.tabs", { role: "tablist" },
    tabs.map(([t, label]) => h("button", { type: "button", role: "tab", "aria-selected": String(t === tab), disabled: ["pages", "check", "search"].includes(t) && !data.pack, onclick: () => go(`#/p/${id}/${t}`) }, label)));

  const actions = h("div.actions");
  if (running) actions.append(h("button.danger", { type: "button", id: "stop", onclick: async () => { await call("stop", { project: id }); toast("Stopping after the current page…"); } }, ic("stop"), "Stop"));
  else {
    if (data.pack && P.status === "needs_review") actions.append(h("button.primary", { type: "button", onclick: async () => { await attempt(() => call("mark_reviewed", { id, reviewed: true })); toast("Marked ready for DeltOS."); projectPage(id, tab); } }, ic("check"), "Mark as reviewed"));
    if (P.status === "reviewed") actions.append(h("button", { type: "button", onclick: async () => { await call("mark_reviewed", { id, reviewed: false }); projectPage(id, tab); } }, "Needs another look"));
    actions.append(h("button", { type: "button", onclick: async () => { await attempt(() => call("build", { id })); go(`#/p/${id}`); } }, ic("reload"), P.last_build ? (P.kind === "website" ? "Capture again" : "Build again") : "Build"));
  }

  const body = h("div.stack");
  render(
    h("div.head",
      h("div.titles",
        h("div.crumb", h("a", { href: "#/" }, "Home"), h("span", "/"), h("span", KIND[P.kind].label)),
        h("h1", P.name),
        h("div", { style: "display:flex;gap:10px;align-items:center;margin-top:8px;flex-wrap:wrap" }, chip(status), h("span.muted.small.mono", P.source))),
      actions),
    tabBar, body);

  if (tab === "pages" && data.pack) return pagesTab(body, data, params);
  if (tab === "check" && data.pack) return checkTab(body, data);
  if (tab === "search" && data.pack) return searchTab(body, data, params);
  if (tab === "settings") return settingsTab(body, data);
  if (running) return liveTab(body, id, data);
  overviewTab(body, data);
}

function phaseList(phase, kind, finished, videos = false) {
  let list = kind === "website" ? PHASES : [["reading", "Read the source"], ["building", "Compress and index"]];
  if (videos || phase === "videos") list = [...list.slice(0, -1), ["videos", "Make videos smaller"], list[list.length - 1]];
  const at = list.findIndex(([p]) => p === phase);
  return h("ol.phases", { "aria-label": "Progress" },
    list.map(([p, label], i) => h("li", { class: finished || i < at ? "done" : i === at ? "now" : "" }, h("span.line"), label)));
}

function resultCell(r) {
  if (r.outcome === "captured") return h("td.r", h("span.res.captured", ic("check"), r.mime?.startsWith("text/html") ? "Saved page" : "Saved file"));
  if (r.outcome === "duplicate") return h("td.r", h("span.res.duplicate", ic("dup"), "Already saved"));
  return h("td.r", h("span.res.skipped", ic("warn"), "Skipped"), h("span.why", r.reason));
}

let liveToken = 0;

function liveTab(body, id, data) {
  const P = data.project;
  // A newer screen replaces this one: its answers in flight are dropped.
  const token = ++liveToken;
  const jobStart = data.job?.started_at;
  let since = 0;
  let filter = "all";
  const rows = [];
  const phaseBox = h("div");
  // How long a counted step has left, from its pace since we first saw it.
  // Said only once there is enough to go on (10 s and 2% in).
  const seen = {};
  function timeLeft(step, [done, total], elapsed) {
    const now = Date.now() / 1000;
    const first = (seen[step] ||= { t: now, done });
    const rate = (done - first.done) / Math.max(1e-9, now - first.t);
    const enough = now - first.t >= 10 && done - first.done > 0 && done / Math.max(1, total) >= 0.02;
    return enough && done < total ? `about ${duration((total - done) / rate)} left · ${duration(elapsed)}` : duration(elapsed);
  }
  const stats = h("div.stats");
  const bar = h("div.progress", h("div"));
  const line = h("div.progline");
  const tbody = h("tbody");
  const filters = h("div.filters", { role: "group", "aria-label": "Show" },
    [["all", "All"], ["captured", "Saved"], ["skipped", "Skipped"]].map(([f, label]) =>
      h("button", { type: "button", "aria-pressed": String(f === filter), onclick: (e) => { filter = f; for (const b of filters.children) b.setAttribute("aria-pressed", String(b === e.currentTarget)); draw(); } }, label)));
  body.replaceChildren(
    h("section.card", phaseBox, h("div", { style: "margin-top:18px" }, bar, line)),
    stats,
    P.kind === "website" ? h("section.card",
      h("div.sectionhead", h("h2", "What's happening"), filters),
      h("div.log", h("table", h("thead", h("tr", h("th", "Address"), h("th", "Result"), h("th", { style: "text-align:right" }, "Size"))), tbody))) : null);

  function draw() {
    const shown = rows.filter((r) => filter === "all" || (filter === "captured" ? r.outcome !== "skipped" : r.outcome === "skipped")).slice(-300).reverse();
    tbody.replaceChildren(...shown.map((r) =>
      h("tr", h("td.u", r.url.replace(/^https?:\/\/[^/]+/, "") || "/"), resultCell(r), h("td.sz", r.bytes != null ? bytes(r.bytes) : ""))));
  }

  async function tick() {
    let j;
    try {
      j = await call("job", { project: id, since });
    } catch {
      if (token === liveToken) poll = setTimeout(tick, 1000);
      return;
    }
    if (!j || token !== liveToken || !$("#stop")) return;
    if (jobStart && j.started_at !== jobStart) return;
    for (const r of j.rows) rows.push(r);
    if (rows.length > 2000) rows.splice(0, rows.length - 2000);
    since = j.last_seq;
    const c = j.counts;
    phaseBox.replaceChildren(phaseList(j.phase, P.kind, false, !!P.recipe.build?.smaller_videos));
    const elapsed = Date.now() / 1000 - j.started_at;
    if (P.kind === "website") {
      stats.replaceChildren(
        j.resumed != null
          ? h("div.stat", { id: "resumed" }, h("div.v.good", num(c.captured)), h("div.k", `Files saved, ${num(j.resumed)} of them before it stopped`))
          : h("div.stat", h("div.v.good", num(c.pages)), h("div.k", "Pages saved")),
        h("div.stat", h("div.v", num(c.queued)), h("div.k", "Waiting in line")),
        h("div.stat", h("div.v", { class: c.skipped ? "warn" : "" }, num(c.skipped)), h("div.k", "Skipped")),
        h("div.stat", h("div.v", bytes(c.bytes)), h("div.k", "Downloaded")));
    } else stats.replaceChildren();
    const capture = j.phase === "capturing" || j.phase === "checking";
    if (j.phase === "building" && j.built) {
      bar.className = "progress";
      bar.firstChild.style.width = `${Math.round((100 * j.built[0]) / Math.max(1, j.built[1]))}%`;
      line.replaceChildren(h("span", `Compressing and indexing: ${num(j.built[0])} of ${num(j.built[1])} files`), h("span", { id: "time-left" }, timeLeft("building", j.built, elapsed)));
    } else if (j.phase === "reading" && j.read) {
      bar.className = "progress";
      bar.firstChild.style.width = `${Math.round((100 * j.read[0]) / Math.max(1, j.read[1]))}%`;
      line.replaceChildren(h("span", `Reading the file's list of contents: ${num(j.read[0])} of ${num(j.read[1])} entries`), h("span", { id: "time-left" }, timeLeft("reading", j.read, elapsed)));
    } else if (j.phase === "videos" && j.videos) {
      bar.className = "progress";
      bar.firstChild.style.width = `${Math.round((100 * j.videos[0]) / Math.max(1, j.videos[1]))}%`;
      line.replaceChildren(h("span", `Making videos smaller: ${num(j.videos[0])} of ${num(j.videos[1])} done`), h("span", duration(elapsed)));
    } else if (capture && P.kind === "website") {
      const cap = data.project.recipe.crawl.max_pages;
      const total = cap ? Math.min(c.done + c.queued, cap) : c.done + c.queued;
      bar.className = c.done ? "progress" : "progress indet";
      bar.firstChild.style.width = `${Math.round((100 * c.done) / Math.max(1, total))}%`;
      line.replaceChildren(h("span", `${num(c.done)} addresses checked of ${num(total)} found so far`), h("span", duration(elapsed)));
    } else {
      bar.className = "progress indet";
      line.replaceChildren(h("span", j.phase === "linking" ? "Pointing every saved link at its page in the pack…" : "Working…"), h("span", duration(elapsed)));
    }
    if (j.rows.length) draw();
    if (j.status !== "running") {
      refreshSide();
      projectPage(id);
      const u = j.summary && j.summary.update;
      if (j.status === "done") toast(u ? (u.appended ? "Updated. Have a look at what changed." : "Nothing changed since the last capture.") : "The pack is ready to review.");
      return;
    }
    poll = setTimeout(tick, 400);
  }
  tick();
}

function overviewTab(body, data) {
  const P = data.project;
  const b = P.last_build;
  const kept = data.saved_capture;
  if (P.status === "failed" || P.status === "stopped") {
    const goOn = kept && h("div.bar", { id: "kept-capture" },
      h("button.primary", { type: "button", id: "go-on", onclick: async () => { await attempt(() => call("build", { id: P.id })); go(`#/p/${P.id}`); } }, ic("play"), "Go on with the capture"),
      h("button.quiet", { type: "button", id: "start-over", onclick: async () => { await attempt(() => call("build", { id: P.id, start_over: true })); go(`#/p/${P.id}`); } }, "Start over"));
    body.append(h("section.card", h("div.done-hero.fail", h("span.badge", ic(P.status === "failed" ? "warn" : "stop")),
      h("div", h("h2", P.status === "failed" ? "The build didn't finish" : "You stopped the build"),
        kept && P.status === "stopped" ? null : h("p.muted", P.last_error || ""),
        kept ? h("p.muted", `${num(kept.captured)} ${kept.captured === 1 ? "file was" : "files were"} saved before it stopped, with ${num(kept.queued)} ${kept.queued === 1 ? "address" : "addresses"} still to visit. Going on picks up from there without fetching them again.`) : null,
        b ? h("p.muted", "The pack from the last finished build is kept, unchanged.") : null)),
      goOn));
  }
  if (!b) {
    if (P.status === "new") body.append(h("div.empty", "This pack hasn't been built yet. Press Build to start."));
    return;
  }
  const problems = b.problems.filter((p) => p.count > 0);
  const u = b.update;
  const heroTitle = u && !u.appended ? "Nothing changed since the last capture"
    : P.status === "reviewed" ? "Ready for DeltOS"
    : u ? "Updated. Have a look at what changed" : "Built. Have a look through it";
  const heroText = u && !u.appended ? `Checked ${ago(b.finished_at)}: the source is the same, so the pack was left exactly as it was.`
    : u ? `${updateWords(u)} Finished ${ago(b.finished_at)} in ${duration(b.seconds)}.`
    : `Finished ${ago(b.finished_at)} in ${duration(b.seconds)}. ${P.status === "reviewed" ? "You marked it as reviewed." : "Open Pages to read it the way a DeltOS box will show it."}`;
  body.append(
    h("section.card", h("div.done-hero", h("span.badge", ic("pack")),
      h("div", h("h2", heroTitle), h("p.muted", heroText)))),
    h("div.stats",
      h("div.stat", h("div.v", num(b.indexed)), h("div.k", "Pages people can search")),
      h("div.stat", h("div.v", num(b.entries)), h("div.k", "Files in the pack")),
      h("div.stat", h("div.v", bytes(b.pack_bytes)), h("div.k", "Pack size")),
      sizeStat(b, data.sizes, P.kind)),
    mediaCard(P, b) || "",
    h("section.card",
      h("h2", "Things to check"),
      h("p.muted", "Nothing is dropped without telling you. These are the things that won't be in the pack, or won't work offline."),
      problems.length
        ? h("ul.problems", problems.map((p) => h("li", ic("warn"), h("span.count", num(p.count)), h("span", sentence(p)))))
        : h("ul.problems", h("li.none", ic("check"), h("span", "No problems: everything that was found was saved."))),
      b.license_review_required ? h("ul.checks", h("li.warn", ic("info"), `You chose the licence (${b.license}) because the source doesn't state one we can read, so a person checks it before a box takes the pack.`)) : null),
    data.pack ? h("div.bar",
      problems.length ? h("button.big", { type: "button", onclick: () => go(`#/p/${P.id}/check`) }, ic("warn"), "See every problem") : null,
      h("button.primary.big", { type: "button", onclick: () => go(`#/p/${P.id}/pages`) }, ic("eye"), "Look through the pages")) : null);
  if (data.pack) body.append(editionsCard(data), exportCard(data, data.publisher), notesCard(data));
}

/** What an update changed, in a sentence. */
function updateWords(u) {
  const parts = [];
  if (u.changed) parts.push(`${num(u.changed)} ${u.changed === 1 ? "file" : "files"} changed`);
  if (u.added) parts.push(`${num(u.added)} new`);
  if (u.removed) parts.push(`${num(u.removed)} gone`);
  const what = parts.length ? parts.join(", ") : "Only the details about the pack changed";
  return `${what[0].toUpperCase()}${what.slice(1)}. A box that has the last edition downloads ${bytes(u.download_bytes)}.`;
}

/** Every edition since the pack was built from nothing; the newest update can be undone. */
function editionsCard(data) {
  const P = data.project;
  const eds = [...(P.editions || [])].reverse();
  const n = eds.length;
  return h("section.card", { id: "editions" },
    h("h2", "Editions"),
    h("p.muted", P.kind === "website"
      ? "Capture again to bring the pack up to date. Only what changed is added, so a box downloads just the difference, and you can undo it."
      : "Build again to bring the pack up to date. Only what changed is added, so a box downloads just the difference, and you can undo it."),
    n ? h("ul.items", eds.map((e, i) => h("li",
      h("div", { style: "display:flex;gap:10px;align-items:center;flex-wrap:wrap" },
        h("strong.mono", e.version || "No edition number"),
        h("span.tag", i === 0 ? "Now" : "Earlier"),
        h("span.muted.small", ago(e.summary.finished_at)),
        h("span.grow"),
        i === 0 && e.is_update ? h("button", { type: "button", id: "undo-update", onclick: async (ev) => {
          const btn = ev.currentTarget;
          if (btn.dataset.armed !== "1") {
            btn.dataset.armed = "1";
            btn.replaceChildren(ic("back"), `Press again to go back to ${eds[1].version || "the edition before"}`);
            setTimeout(() => { if (btn.isConnected) { btn.dataset.armed = ""; btn.replaceChildren(ic("back"), "Undo this update"); } }, 4000);
            return;
          }
          const r = await attempt(() => call("undo_update", { id: P.id }));
          if (r) { toast(`Back to ${eds[1].version || "the edition before"}.`); projectPage(P.id); }
        } }, ic("back"), "Undo this update") : null),
      h("div.muted.small", e.is_update ? updateWords(e.summary.update) : `Built from nothing: ${num(e.summary.entries)} files, ${bytes(e.summary.pack_bytes)}.`))))
      : h("p.muted", "No editions yet."));
}

/** Save the pack to a folder or drive for a box, signed when a key is chosen. */
function exportCard(data, mine) {
  const P = data.project;
  // the person's publisher key signs by default, once they have made one
  let key = mine?.exists ? mine.key_file : null;
  const unsigned = "No key chosen: the pack is saved unsigned.";
  const keyName = h("span.muted.small", key ? `Your publisher key (${mine.key_id})` : unsigned);
  const pw = h("input", { type: "password", id: "key-password", placeholder: "Only if the key has one", autocomplete: "off" });
  const pwField = h("div.field", { hidden: !key }, h("label", { for: "key-password" }, key ? "Your publisher key's password" : "The key's password"), pw);
  const result = h("div", { role: "status" });
  const chooseKey = h("button", { type: "button", onclick: async () => {
    const k = await attempt(() => pick("key"));
    if (!k) return;
    key = k;
    keyName.textContent = k;
    pwField.hidden = false;
    clearKey.hidden = false;
  } }, ic("key"), key ? "Choose another key" : "Choose a signing key");
  const clearKey = h("button.link", { type: "button", hidden: !key, onclick: () => { key = null; keyName.textContent = unsigned; pwField.hidden = true; pw.value = ""; clearKey.hidden = true; } }, "Don't sign");
  const save = h("button.primary", { type: "button", id: "export", onclick: async () => {
    // the computer's own Save dialog, with the pack's name filled in
    const file = await attempt(() => pick("save", P.last_build?.pack_file || `${P.id}.wax`));
    if (!file) return;
    save.disabled = true;
    const r = await attempt(() => call("export", { id: P.id, file, key, password: pw.value || null }));
    save.disabled = false;
    pw.value = "";
    if (!r) return;
    result.replaceChildren(h("ul.checks",
      h("li.ok", ic("check"), `Saved ${bytes(r.bytes)} to ${r.path}.`),
      r.signed ? h("li.ok", ic("shield"), "Signed: a box can check it came from you, unchanged.")
        : h("li.warn", ic("info"), "Not signed. A DeltOS box only installs signed packs from a drive, so sign it before it goes to one.")));
    if (!r.signed && !mine?.exists) result.append(h("p.muted.small", "Make your publisher key in ", h("a", { href: "#/settings" }, "Settings"), " to sign your packs."));
    toast("Saved for a box.");
  } }, ic("download"), "Save to a folder or drive");
  return h("section.card", { id: "export-card" },
    h("h2", "Save for a box"),
    h("p.muted", "Copy the pack to a folder or a USB drive to install it on a DeltOS box. Signing it lets the box check it came from you and wasn't changed on the way."),
    P.status !== "reviewed" ? h("ul.checks", h("li.warn", ic("warn"), "You haven't marked this pack as reviewed yet. Look through it first.")) : null,
    h("div", { style: "display:flex;gap:10px;align-items:center;flex-wrap:wrap;margin:12px 0" }, chooseKey, keyName, clearKey),
    pwField,
    h("div.bar", h("span.grow"), save),
    result);
}

/** The person's own notes, saved as they type. */
function notesCard(data) {
  const P = data.project;
  const box = h("textarea", { id: "notes", rows: 4, placeholder: "Anything to remember about this pack: pages to fix, things to ask the site's owner…" });
  box.value = P.notes || "";
  const state = h("span.muted.small", { role: "status" });
  let timer;
  box.addEventListener("input", () => {
    clearTimeout(timer);
    state.textContent = "";
    timer = setTimeout(async () => {
      const r = await attempt(() => call("save_notes", { id: P.id, notes: box.value }));
      if (r) state.textContent = "Saved.";
    }, 600);
  });
  return h("section.card", h("div.sectionhead", h("h2", h("label", { for: "notes" }, "Your notes")), state), box);
}

/** Size against what was read, said honestly either way. */
/** Video and sound in the pack: how many, and how much of the pack they are. */
function mediaCard(P, b) {
  const m = b.media;
  if (!m || !(m.videos + m.sounds)) return null;
  const parts = [];
  if (m.videos) parts.push(`${num(m.videos)} ${m.videos === 1 ? "video" : "videos"}`);
  if (m.sounds) parts.push(`${num(m.sounds)} ${m.sounds === 1 ? "sound file" : "sound files"}`);
  const share = b.pack_bytes ? Math.round((100 * m.bytes) / b.pack_bytes) : 0;
  return h("section.card", { id: "media-card" },
    h("div.media-row", h("span.badge", ic("play")),
      h("div",
        h("h2", `${parts.join(" and ")}, ${bytes(m.bytes)}`),
        h("p.muted", m.made_smaller
          ? `${share >= 1 ? `That's ${Math.min(share, 100)}% of the pack. ` : ""}${num(m.made_smaller)} ${m.made_smaller === 1 ? "video was" : "videos were"} made smaller, saving ${bytes(m.saved_bytes)}. They play and skip ahead on a box without waiting for the whole file.`
          : `${share >= 1 ? `That's ${Math.min(share, 100)}% of the pack. ` : ""}They're kept exactly as they were, so they play and skip ahead on a box without waiting for the whole file. To fit more people on the box's Wi-Fi, turn on “Make videos smaller” in Settings.`)),
      h("button", { type: "button", onclick: () => go(`#/p/${P.id}/pages?kind=media`) }, ic("eye"), "See them")));
}

/** The pack against what it was made from, measured from the two files as
 * they are now (a website: what the capture read). Says "smaller" only when
 * it is, by at least 1%. */
function sizeStat(b, sizes, kind) {
  const pack = sizes?.pack_bytes ?? b.pack_bytes;
  const source = kind === "website" ? b.source_bytes : (sizes?.source_bytes ?? b.source_bytes);
  if (!source || !pack) return h("div.stat", h("div.v", "–"), h("div.k", "Space saved"));
  const what = { zim: "ZIM file", epub: "book", pdf: "PDF", folder: "folder" }[kind] || "site we read";
  const both = `${bytes(pack)} pack, from a ${bytes(source)} ${what}`;
  const pct = Math.round(100 * (1 - pack / source));
  if (pct >= 1) return h("div.stat", { id: "size-stat" }, h("div.v.good", `${pct}% smaller`), h("div.k", both));
  const why = kind === "zim"
    ? "A ZIM file is already compressed, so a pack is about the same size. It adds DeltOS's search and passages, which a box needs to search across every pack at once."
    : "A pack carries a search index and a compression dictionary. They cost the same on a small site as on a big one, so they pay off on bigger sites.";
  return h("div.stat", { id: "size-stat", title: why },
    h("div.v", pct > -1 ? "About the same size" : `${-pct}% bigger`), h("div.k", both));
}

function sentence(p) {
  const n = p.count;
  switch (p.kind) {
    case "uncaptured_page": return `${n === 1 ? "address was" : "addresses were"} not saved: blocked by the site's rules, missing, past a limit you set, or part of an endless set of addresses.`;
    case "external_reference": return `${n === 1 ? "site is" : "other sites are"} linked to. Those links stay as they are and won't open offline.`;
    case "unsupported_type": return `${n === 1 ? "file is" : "files are"} a kind packs can't carry yet.`;
    case "no_searchable_text": return `${n === 1 ? "file has" : "files have"} no text search can read, such as a scanned PDF.`;
    default: return p.plain;
  }
}

const FILE_KINDS = [
  ["page", "Pages", "page"],
  ["picture", "Pictures", "eye"],
  ["media", "Video and sound", "play"],
  ["all", "Everything", "list"],
];
const KIND_WORDS = { page: "Page", picture: "Picture", style: "Style", script: "Script", font: "Font", document: "Document", media: "Audio or video", alias: "Other name for a page", other: "File" };

function packUrl(pack, path) {
  return `${pack.origin}/${path.split("/").map(encodeURIComponent).join("/")}`;
}

/** Every file in the pack beside a preview of the one chosen. */
async function pagesTab(body, data, params) {
  const pack = data.pack;
  const P = data.project;
  const files = await call("files", { id: P.id });
  let kind = FILE_KINDS.some(([k]) => k === params.get("kind")) ? params.get("kind") : "page";
  let query = "";
  let current = params.get("path") || pack.entry_point || "";
  const list = h("ul.filelist", { role: "listbox", "aria-label": "Files in the pack" });
  const count = h("div.small.muted");
  const find = h("input", { type: "search", placeholder: "Find a page by name or address", "aria-label": "Find a page" });
  const chips = h("div.filters", { role: "group", "aria-label": "Show" },
    FILE_KINDS.map(([k, label]) => h("button", { type: "button", "aria-pressed": String(k === kind), onclick: (e) => { kind = k; for (const b of chips.children) b.setAttribute("aria-pressed", String(b === e.currentTarget)); draw(); } }, label)));
  const frame = h("iframe", { title: "Pack page", sandbox: "allow-scripts allow-forms allow-same-origin" });
  const addr = h("span.addr");
  const facts = h("span.small.muted");
  const open = (path) => {
    current = path;
    frame.src = packUrl(pack, path);
    addr.textContent = `/${path}`;
    const f = files.find((x) => x.path === path);
    facts.textContent = f ? `${KIND_WORDS[f.kind]} · ${bytes(f.bytes)}` : "";
    for (const li of list.children) li.setAttribute("aria-selected", String(li.dataset.path === current));
  };
  // The frame is another origin, so its address can't be read here; the app
  // remembers the last page it served to the preview instead. Only pages are
  // remembered, so a picture, video or sound file shown on its own keeps its
  // own address (it has no links to follow anyway).
  frame.addEventListener("load", async () => {
    const shown = files.find((x) => x.path === current);
    if (shown && shown.kind !== "page" && shown.kind !== "alias") return;
    const nav = await call("previewing").catch(() => null);
    if (!nav || nav.pack !== pack.archive_uuid || nav.path === current) return;
    current = nav.path;
    addr.textContent = `/${nav.path}`;
    for (const li of list.children) li.setAttribute("aria-selected", String(li.dataset.path === current));
  });
  find.addEventListener("input", () => { query = find.value.trim().toLowerCase(); draw(); });

  function draw() {
    const shown = files.filter((f) =>
      (kind === "all" || f.kind === kind) &&
      (!query || f.path.toLowerCase().includes(query) || (f.title || "").toLowerCase().includes(query)));
    count.textContent = `${num(shown.length)} of ${num(files.length)} files`;
    list.replaceChildren(...shown.slice(0, 1500).map((f) =>
      h("li", { role: "option", tabindex: "0", "data-path": f.path, "aria-selected": String(f.path === current),
        onclick: () => open(f.path), onkeydown: (e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), open(f.path)) },
        h("span.t", f.title || f.path.split("/").pop() || f.path),
        h("span.p", f.path, f.generated ? " · made by the builder" : ""))));
    if (!shown.length) list.append(h("li.none", "Nothing matches."));
  }
  draw();
  body.replaceChildren(
    h("div.review",
      h("div.files", find, chips, count, list),
      h("div.preview",
        h("div.chrome",
          h("button.quiet", { type: "button", "aria-label": "Back", onclick: () => frame.contentWindow.history.back() }, ic("back")),
          h("button.quiet", { type: "button", "aria-label": "Start page", onclick: () => open(pack.entry_point || "") }, ic("home")),
          addr, facts),
        frame)),
    h("p.small.muted", "Pages show exactly as a DeltOS box serves them, with no internet. Links that lead out of the pack won't open here either."));
  open(current);
}

/** Every problem, grouped, each one something you can open and look at. */
async function checkTab(body, data) {
  const P = data.project;
  body.replaceChildren(h("section.card", h("p.muted", "Checking every link on every page…"), h("div.progress.indet", h("div"))));
  const r = await call("review", { id: P.id });
  const openPage = (path) => go(`#/p/${P.id}/pages?path=${encodeURIComponent(path)}`);
  const pagesOf = (row) => h("div.where",
    h("span.small.muted", row.count === 1 ? "On " : `${num(row.count)} times, on `),
    row.pages.map((pg, i) => [i ? ", " : "", h("button.link", { type: "button", onclick: () => openPage(pg) }, pg)]),
    row.count > row.pages.length && row.pages.length >= 20 ? h("span.small.muted", " and more") : null);
  const group = (title, help, g, rowFn, open = false) => g.count === 0 ? null :
    h("details.group", { open },
      h("summary", h("span.count", num(g.count)), h("span.gt", title), ic("down")),
      h("p.small.muted", help),
      h("ul.items", g.rows.map(rowFn)),
      g.count > g.rows.length ? h("p.small.muted", `Showing the first ${num(g.rows.length)}. The full list is in the report beside the pack.`) : null);
  const notCarriedHelp = {
    uncaptured_page: ["Addresses not saved", "Pages and files the capture reached but did not keep. Each says why: the site's rules, an error from the site, a limit you set, or addresses that never end (a calendar that always links to next month)."],
    unsupported_type: ["Kinds of file packs can't carry yet", "Saved nowhere; listed so you know they existed."],
    no_searchable_text: ["Files search can't read", "Kept in the pack, but search won't find them (a scanned PDF, say)."],
    invalid_path: ["Names a pack can't use", "Files whose names can't be a path inside a pack."],
    reserved_prefix: ["Names reserved inside packs", "Files in folders packs keep for themselves."],
    not_expanded: ["Kept as downloads", "Files that are packs of their own (a ZIM, an EPUB) kept as downloads."],
    obfuscated_font: ["Scrambled fonts", "The book scrambles these fonts, so another font shows instead."],
    left_out: ["Left out, as you chose", "Things you asked the capture to leave out, such as scripts."],
  };
  const hostOfOrigin = (o) => { try { const u = new URL(o); return u.host; } catch { return o; } };
  const fileHosts = new Set((P.recipe.crawl.file_hosts || []).map((x) => x.trim().toLowerCase()));
  const addHost = async (origin, btn) => {
    const host = hostOfOrigin(origin);
    const recipe = { ...P.recipe, crawl: { ...P.recipe.crawl, file_hosts: [...(P.recipe.crawl.file_hosts || []), host] } };
    const ok = await attempt(() => call("save_project", { id: P.id, name: P.name, recipe }));
    if (!ok) return;
    P.recipe = ok.project.recipe;
    fileHosts.add(host.toLowerCase());
    btn.replaceWith(h("span.small.muted", ic("check"), " Added. Capture again to save them."));
  };
  const groups = [
    group("Links inside the pack that lead nowhere", "A page points at something that isn't in the pack. Pictures and styles come first: a page missing them looks broken. Open a page to see.", r.broken,
      (row) => h("li", h("div.what", ic(row.resource ? "eye" : "link"), h("span.mono", `/${row.target}`), h("span.tag", row.resource ? "File the page loads" : "Link")), pagesOf(row)), true),
    ...r.not_carried.map((g) => {
      const [t, help] = notCarriedHelp[g.kind] || [g.kind, ""];
      return group(t, help, g, (row) => h("li", h("div.what", ic("ban"), h("span.mono", row.item)), h("div.small.muted", row.detail)), g.kind === "uncaptured_page");
    }),
    group("Other sites linked to", "These links stay as they are. On a DeltOS box with no internet they won't open. If pictures come from one of these sites, they're missing from the pack.", r.elsewhere,
      (row) => h("li", h("div.what", ic("ext"), h("span.mono", row.target), row.resource ? h("span.tag.warn", "Files pages load come from here") : null,
        row.resource && P.kind === "website" && !fileHosts.has(hostOfOrigin(row.target).toLowerCase())
          ? h("button.link.add-host", { type: "button", onclick: (e) => addHost(row.target, e.currentTarget) }, "Save files from this site too") : null), pagesOf(row))),
    group("Pages that show almost nothing", `These pages have almost no words, or say they need JavaScript. Their content is probably built by scripts in the browser, so the pack holds an empty page. Open one to see.${P.kind === "website" && !P.recipe?.crawl?.render_pages ? " To save them as they look, turn on “Save pages as they look” in Settings and capture again." : ""}`, r.quiet,
      (row) => h("li", h("div.what", ic("page"), h("button.link", { type: "button", onclick: () => openPage(row.path) }, row.path),
        h("span.tag", row.asks_for_scripts ? "Says it needs JavaScript" : `${num(row.words)} ${row.words === 1 ? "word" : "words"}`)))),
  ].filter(Boolean);
  body.replaceChildren(
    h("section.card.tight",
      h("div.done-hero", h("span.badge", ic(groups.length ? "warn" : "check")),
        h("div", h("h2", groups.length ? "Things to check" : "Nothing to fix"),
          h("p.muted", `Every link on all ${num(r.pages_checked)} pages was checked against what's in the pack.${r.has_report ? "" : " The build's report is missing, so things the capture skipped can't be listed."}`)))),
    ...groups);
}

/** Search the pack exactly as DeltOS will. */
function searchTab(body, data, params) {
  const P = data.project;
  const q = h("input", { type: "search", id: "q", placeholder: "Try a word people would look for", value: params.get("q") || "", "aria-label": "Search this pack" });
  const out = h("div.stack");
  const run = async () => {
    const v = q.value.trim();
    if (!v) return out.replaceChildren();
    const r = await attempt(() => call("search", { id: P.id, q: v }));
    const items = r.items || [];
    out.replaceChildren(
      h("p.small.muted", items.length ? `${num(items.length)} pages found` : "Nothing found. If people would search for this, the page may be missing or have no readable text."),
      h("ul.hits", items.map((it) => h("li",
        h("button.link.big", { type: "button", onclick: () => go(`#/p/${P.id}/pages?path=${encodeURIComponent(it.path)}`) }, it.title || it.path),
        h("div.mono.small.muted", `/${it.path}`),
        it.snippet ? h("p.snip", it.snippet) : null))));
  };
  q.addEventListener("keydown", (e) => e.key === "Enter" && run());
  body.replaceChildren(
    h("section.card", h("h2", "Search this pack"), h("p.muted", "This is DeltOS's own search, on this pack only. Try what a reader would type, to be sure the right pages come up."),
      h("div.urlbar", { style: "margin-top:8px" }, q, h("button.primary", { type: "button", onclick: run }, ic("search"), "Search"))),
    out);
  if (q.value) run(); else q.focus();
}

/** "Videos": make them smaller, and how small. Says when ffmpeg is missing. */
function videoForm(b) {
  const box = h("input", { type: "checkbox", id: "v-smaller" });
  box.checked = !!b.smaller_videos;
  const height = h("select", { id: "v-height", "aria-label": "Tallest video" },
    [[360, "360 lines: smallest, fine on a phone"], [480, "480 lines: phones and tablets (recommended)"], [720, "720 lines: sharper, about twice the size of 480"]].map(([v, l]) =>
      h("option", { value: v, selected: (b.video_height || 480) === v }, l)));
  const status = h("p.small.muted", { id: "v-status" });
  call("video_tools").then((t) => {
    status.replaceChildren(t.ffmpeg
      ? "Uses ffmpeg, found on this computer."
      : h("span", ic("warn"), " This needs the free ffmpeg program, which isn't installed on this computer. Install it from ffmpeg.org, then build again."));
  }).catch(() => {});
  const el = h("section.card", { id: "videos-card" },
    h("h2", "Videos"),
    h("p.muted", "Video is usually most of a pack, and the box's Wi-Fi decides how many people can watch at once. A smaller copy plays on more phones at the same time. Each video keeps its name and links; the original is kept whenever the smaller copy wouldn't be smaller."),
    h("div.field", h("label.tick", { for: "v-smaller" }, box, h("span", h("span.t", "Make videos smaller"), h("span.hint", "WebM and MP4 videos are re-encoded no taller than the size below. Building takes longer: about as long as the videos play, sometimes more.")))),
    h("div.field", h("label", { for: "v-height" }, "Tallest video"), height),
    status);
  return { el, read: () => ({ smaller_videos: box.checked, video_height: parseInt(height.value, 10) }) };
}

/** The file a pack is made from, and choosing a newer copy of it. */
function sourceCard(P) {
  const k = KIND[P.kind];
  const what = P.kind === "folder" ? "folder" : P.kind === "epub" ? "book" : "file";
  const found = h("div", { id: "new-source" });
  const choose = h("button", { type: "button", id: "choose-source" }, ic(k.icon), P.kind === "folder" ? "Choose another folder…" : `Choose a newer ${k.label.replace(/^[A-Z](?=[a-z])/, (x) => x.toLowerCase())}…`);
  choose.addEventListener("click", async () => {
    const source = await attempt(() => pick(P.kind));
    if (!source) return;
    found.replaceChildren(h("p.mono", source), h("p.muted", "Reading what it says about itself…"));
    let c;
    try {
      c = await call("check_file", { source });
    } catch (e) {
      found.replaceChildren(h("p.mono", source), h("ul.checks", h("li.bad", ic("warn"), String(e.message || e))));
      return;
    }
    const use = h("button.primary", { type: "button", id: "use-source", disabled: c.problems.length > 0 || c.kind !== P.kind }, ic("check"), `Use this ${what}`);
    use.addEventListener("click", async () => {
      if (!(await attempt(() => call("set_source", { id: P.id, source })))) return;
      toast(`Now made from the newer ${what}. Build again to add what changed as the next edition.`);
      go(`#/p/${P.id}`);
    });
    found.replaceChildren(h("p.mono", source),
      c.kind !== P.kind ? h("ul.checks", h("li.bad", ic("warn"), `That is not a ${k.label.toLowerCase()}.`)) : fileChecks(c, P.kind),
      h("div.bar", h("span.grow"), use));
  });
  return h("section.card", h("h2", `The ${what} it's made from`),
    h("p.mono", P.source),
    h("p.muted", `When a newer copy comes out (next month's ZIM, a corrected book), choose it here. The next build adds only what changed, as the next edition of the same pack, so a box downloads just the difference.`),
    h("div.bar", choose), found);
}

function settingsTab(body, data) {
  const P = data.project;
  const R = P.recipe;
  const form = aboutForm({ name: P.name, pack: R.pack }, { needsLicence: P.kind === "website", site: P.kind === "website" });
  const cf = P.kind === "website" ? crawlForm(R.crawl, null) : null;
  const vf = videoForm(R.build || {});
  const save = h("button.primary", { type: "button" }, "Save changes");
  const del = h("button.danger", { type: "button" }, ic("trash"), "Delete this pack");
  body.replaceChildren(
    h("section.card", h("h2", "About this pack"), h("p.muted", "Changes apply the next time it's built."), form.el),
    cf ? h("section.card", h("h2", "What's captured"), cf.el) : null,
    P.kind !== "website" ? sourceCard(P) : null,
    vf.el,
    h("section.card", h("h2", "The recipe file"), h("p.muted", "Everything above is saved in one file the command-line tool reads too, so the same pack can be built again anywhere:"), h("p.mono", data.recipe_file)),
    P.last_build ? h("section.card", h("h2", "Start over"),
      h("p.muted", "Build the whole pack again from nothing instead of adding only what changed. It stays the same pack with a newer edition, but a box downloads all of it, and earlier editions can no longer be brought back."),
      h("div.bar", h("span.grow"), h("button", { type: "button", id: "build-fresh", onclick: async () => { const r = await attempt(() => call("build", { id: P.id, fresh: true })); if (r) go(`#/p/${P.id}`); } }, ic("reload"), "Build from nothing"))) : null,
    h("div.bar", del, h("span.grow"), save));
  save.addEventListener("click", async () => {
    const f = form.read();
    if (!f) return;
    // a ZIM's edition and language are its own; a licence or credit given
    // for one that states none is kept unless changed
    if (P.kind === "zim") { delete f.pack.version; delete f.pack.languages; }
    for (const key of ["license", "attribution"]) if (f.pack[key] == null) delete f.pack[key];
    const recipe = { ...R, pack: { ...R.pack, ...f.pack } };
    if (cf) recipe.crawl = cf.read();
    recipe.build = { ...R.build, ...vf.read() };
    await attempt(() => call("save_project", { id: P.id, name: f.name, recipe }));
    toast("Saved. Build again to use the changes.");
    refreshSide();
  });
  let armed = false;
  del.addEventListener("click", async () => {
    if (!armed) {
      armed = true;
      del.replaceChildren(ic("trash"), "Press again to delete it and its pack");
      setTimeout(() => { armed = false; del.replaceChildren(ic("trash"), "Delete this pack"); }, 4000);
      return;
    }
    await attempt(() => call("delete_project", { id: P.id }));
    toast(`Deleted “${P.name}”.`);
    go("#/");
  });
}

// ---------------------------------------------------------------- settings

async function settingsPage() {
  await refreshSide();
  const s = await call("settings");
  const o = await call("overview");
  const theme = h("div.choices", { role: "radiogroup", "aria-label": "Look" },
    [["dark", "Dark", "The standard look."], ["light", "Light", "Dark text on a light page."], ["system", "Match this computer", "Follows your computer's setting."]].map(([v, l, help]) =>
      h("label.choice", h("input", { type: "radio", name: "theme", value: v, checked: s.theme === v }), h("strong", l), h("span", help))));
  const cb = h("input", { type: "checkbox", id: "s-cb", checked: s.colorblind });
  const save = async () => {
    const t = theme.querySelector("input:checked").value;
    applyLook(await call("save_appearance", { theme: t, colorblind: cb.checked }));
  };
  theme.addEventListener("change", save);
  cb.addEventListener("change", save);
  render(
    h("div.head", h("div.titles", h("h1", "Settings"))),
    h("section.card", h("h2", "Look"), h("div.field", theme),
      h("label", { style: "display:flex;gap:10px;align-items:center;font-weight:400;min-height:44px" }, cb, "Colour-blind friendly colours (success shows in blue, not green)")),
    await publisherCard(),
    h("section.card", h("h2", "Where packs are kept"), h("p.muted", "Finished packs are saved here, ready to copy to a DeltOS box:"), h("p.mono", o.library)));
}

/** The person's publisher key: made once, here, with a password. Boxes that
 * trust it install the packs it signs. */
async function publisherCard() {
  const k = await call("publisher_key");
  const card = h("section.card", { id: "publisher-card" }, h("h2", "Your publisher key"));
  if (!k.exists) {
    const pw = h("input", { type: "password", id: "pk-password", autocomplete: "new-password", minlength: 10 });
    const again = h("input", { type: "password", id: "pk-again", autocomplete: "new-password" });
    const err = h("p.err", { role: "alert", hidden: true });
    const make = h("button.primary", { type: "button", id: "make-key", onclick: async () => {
      err.hidden = true;
      const bad = pw.value.length < 10 ? "The password needs at least 10 characters." : pw.value !== again.value ? "The two passwords are not the same." : "";
      if (bad) { err.textContent = bad; err.hidden = false; return; }
      make.disabled = true;
      const r = await attempt(() => call("make_publisher_key", { password: pw.value }));
      make.disabled = false;
      pw.value = again.value = "";
      if (!r) return;
      toast("Your publisher key is made.");
      card.replaceWith(await publisherCard());
    } }, ic("key"), "Make my publisher key");
    card.append(
      h("p.muted", "A DeltOS box installs a pack only when it is signed with a key the box trusts. Make your key once, here: it signs every pack you save for a box, and each box you set up trusts it."),
      h("ul.checks",
        h("li", ic("shield"), "It has two halves. The secret half stays on this computer, locked with your password. The public half is what you give to a box."),
        h("li.warn", ic("warn"), "Choose a password you will remember. No one can get it back for you, and without it you cannot sign.")),
      h("div.field", h("label", { for: "pk-password" }, "Password (at least 10 characters)"), pw),
      h("div.field", h("label", { for: "pk-again" }, "The same password again"), again),
      err,
      h("div.bar", h("span.grow"), make));
    return card;
  }
  const shown = h("p.mono", { id: "public-key", style: "word-break:break-all;user-select:all" }, k.public_key);
  const copied = h("span.muted.small", { role: "status" });
  card.append(
    h("p.muted", `Your key is ${k.key_id}. Packs you save for a box are signed with it.`),
    h("h3", "Give this to each box"),
    h("p.muted", "In the box's Box settings, open Packs, then Trusted publisher, and paste this. It is safe to share: it can only check your signature, never make one."),
    shown,
    h("div.bar",
      h("button", { type: "button", id: "copy-public", onclick: async () => {
        try { await navigator.clipboard.writeText(k.public_key); copied.textContent = "Copied."; }
        catch { copied.textContent = "Select the key above and copy it."; }
      } }, ic("copy"), "Copy the public key"),
      copied, h("span.grow"),
      h("button", { type: "button", id: "copy-key", onclick: async () => {
        const folder = await attempt(() => pick("folder"));
        if (!folder) return;
        const r = await attempt(() => call("copy_publisher_key", { folder }));
        if (r) toast(`Saved a copy in ${folder}.`);
      } }, ic("download"), "Save a copy of the key")),
    h("ul.checks", h("li.warn", ic("warn"), "Keep a copy on a USB stick somewhere safe. If this computer is lost, the copy (and your password) lets you go on signing updates that boxes accept.")));
  return card;
}

function applyLook(s) {
  const root = document.documentElement;
  if (s.theme === "system") {
    root.removeAttribute("data-theme");
    if (matchMedia("(prefers-color-scheme: light)").matches) root.setAttribute("data-theme", "light");
  } else root.setAttribute("data-theme", s.theme);
  if (s.colorblind) root.setAttribute("data-colorblind", "on");
  else root.removeAttribute("data-colorblind");
}

// ---------------------------------------------------------------- router

async function route() {
  stopPolling();
  const hash = location.hash || "#/";
  const [path, query] = hash.slice(1).split("?");
  const parts = path.split("/").filter(Boolean);
  const params = new URLSearchParams(query || "");
  markNav();
  try {
    if (!parts.length) return await home();
    if (parts[0] === "new" && parts[1] === "website") return await newWebsite(params);
    if (parts[0] === "new" && parts[1] === "file" && KIND[parts[2]]) return await newFile(parts[2]);
    if (parts[0] === "p" && parts[1]) return await projectPage(parts[1], parts[2], params);
    if (parts[0] === "settings") return await settingsPage();
    return await home();
  } catch (e) {
    toast(String(e.message || e), true);
  }
}

async function start() {
  for (const el of document.querySelectorAll("[data-icon]")) el.append(icon(el.dataset.icon));
  $("#tokens").textContent = await call("theme_css");
  OPTIONS = await call("options");
  applyLook(await call("settings"));
  $("#nav-new").addEventListener("click", () => go("#/"));
  addEventListener("hashchange", route);
  await route();
}

start();
