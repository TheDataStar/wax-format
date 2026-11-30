// Reader: one page of a pack, exactly as the pack built it, in a sandboxed
// frame on the person's own pack hostname (deltd API §2, §4.4; Track C §5).
// The frame is another origin, so this page cannot read it; it learns which
// page is showing from the person's own history (§6.5), which the box writes
// as it serves each page. Guest has no history, so Guest's window shows the
// pack's name only.
//
// Reader view draws the same page from the box's readable text (§6.4
// `reader`) in this page itself: larger, calmer text, and the one place a
// passage can be selected, so highlights and notes are made there.
//
// Frame rules (privilege boundary rule 15, Track C §5): scripts and the
// pack's own origin, nothing else: no top navigation, no popups, no forms.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t } from "../i18n.js";
import { get, post, patch, del, all, q } from "../api.js";
import { ctx, packColour, packName, toast } from "../shell.js";
import * as me from "../personal.js";
import { ask } from "../ask.js";

const SANDBOX = "allow-scripts allow-same-origin";
const QUOTE_MAX = 2000; // the box's limit (deltlib personal.rs)

export async function mount(win, arg) {
  win.app.width = 980;
  win.app.height = 680;
  const uuid = arg?.pack;
  const keeps = me.keeps();
  const st = { stack: [], idx: -1, ownNav: false, base: "", pack: null, lastSeen: 0, view: arg?.view === "read" ? "read" : "page", bookmark: null, progress: null };
  win.setTitle(packName(uuid), "", { label: initials(packName(uuid)), colour: packColour(uuid) });
  const title = h("span.ttl");
  const ib = (name, label, onclick, extra = {}) => h("button.ibtn", { type: "button", "aria-label": label, "data-tip": label, onclick, ...extra }, icon(name));
  const backB = ib("back", t("reader.back"), () => go(-1), { disabled: true });
  const fwdB = ib("fwd", t("reader.forward"), () => go(1), { disabled: true });
  const homeB = ib("home", t("reader.packHome"), () => navigate(entry()));
  const viewB = ib("aa", t("reader.view"), () => setView(st.view === "read" ? "page" : "read"), { "aria-pressed": "false" });
  const starB = keeps ? ib("star", t("reader.bookmark"), () => star(), { "aria-pressed": "false", disabled: true }) : null;
  const listB = keeps ? ib("listAdd", t("reader.addToList"), (e) => { const r = e.currentTarget.getBoundingClientRect(); const p = cur(); if (p) me.listMenu(r.left, r.bottom + 4, uuid, p.path); }, { disabled: true }) : null;
  const saveB = keeps ? ib("download", t("reader.export"), (e) => { const r = e.currentTarget.getBoundingClientRect(); const p = cur(); if (p) me.exportMenu(r.left, r.bottom + 4, { pack: uuid, path: p.path }); }, { disabled: true }) : null;
  const outB = ib("list", t("reader.contents"), () => toggleOutline(), { "aria-pressed": "false" });
  const reloadB = ib("reload", t("reader.reload"), () => { if (st.view === "read") drawRead(); else frame.contentWindow?.location.replace(urlOf(cur()?.path || entry())); });
  const frame = h("iframe", { sandbox: SANDBOX, referrerpolicy: "no-referrer", title: t("reader.frame") });
  const over = h("div.over", h("div.spin"));
  const outline = h("nav.outline", { hidden: true, "aria-label": t("reader.contents") });
  const read = h("div.readview", { hidden: true, tabindex: "-1" });
  const markB = h("button.btn.primary.markbtn", { type: "button", hidden: true, onpointerdown: (e) => e.preventDefault(), onclick: () => highlightSelection() }, icon("mark"), t("reader.highlight"));
  const stage = h("div.stage", frame, read, markB, over, outline);
  fill(win.body, h("div.reader", h("div.tool", backB, fwdB, homeB, title, h("span.sp"), starB, listB, saveB, viewB, outB, reloadB), stage));

  try {
    st.pack = await get(`/packs/${encodeURIComponent(uuid)}`);
  } catch (e) {
    fill(over, h("div.empty", icon("warn"), h("b", t(e.code === "guest_not_allowed" ? "reader.guest" : "reader.gone")), h("span", t("reader.gone.more"))));
    return;
  }
  if (!st.pack.pack_hostname) {
    fill(over, h("div.empty", icon("warn"), h("b", t("reader.noHost")), h("span", t("reader.noHost.more"))));
    return;
  }
  st.base = `${location.protocol}//${st.pack.pack_hostname}${location.port ? ":" + location.port : ""}`;
  const name = st.pack.name || packName(uuid);
  win.setTitle(name, "", { label: initials(name), colour: packColour(uuid) });
  st.progress = me.packOpened(st.pack.pack_hostname);
  win.onClose = () => me.packClosed(st.progress);

  function entry() { return st.pack?.manifest?.entry_point || ""; }
  function urlOf(path) { return st.base + "/" + String(path || "").split("/").map(encodeURIComponent).join("/").replace(/%23/g, "#"); }
  function cur() { return st.stack[st.idx]; }
  function buttons() {
    backB.disabled = st.idx <= 0; fwdB.disabled = st.idx >= st.stack.length - 1;
    for (const b of [starB, listB, saveB]) if (b) b.disabled = !cur();
  }
  function show(page) {
    title.textContent = page?.title || "";
    win.setTitle(page?.title || name, page?.title ? name : "");
    buttons();
    refreshStar();
    if (st.view === "read") drawRead();
  }

  function navigate(path) {
    outline.hidden = true; outB.setAttribute("aria-pressed", "false");
    if (st.view === "page") over.hidden = false;
    // replace(): the frame's moves stay out of this page's own history
    if (frame.isConnected && frame.src) frame.contentWindow.location.replace(urlOf(path));
    else frame.src = urlOf(path);
  }

  function go(step) {
    const i = st.idx + step;
    if (i < 0 || i >= st.stack.length) return;
    st.idx = i;
    st.ownNav = true;
    show(cur());
    navigate(cur().path);
  }

  frame.addEventListener("load", async () => {
    if (st.view === "page") over.hidden = true;
    if (!keeps) return;
    const page = await whatIsShowing();
    if (!page) return;
    if (st.ownNav) { st.ownNav = false; st.stack[st.idx] = page; }
    else if (cur()?.path !== page.path) { st.stack = [...st.stack.slice(0, st.idx + 1), page]; st.idx = st.stack.length - 1; }
    show(page);
  });

  // The newest history row for this pack, written as the page was served.
  // The write happens beside the answer, so it may land a moment later.
  async function whatIsShowing() {
    for (const wait of [60, 200, 500]) {
      if (wait) await new Promise((r) => setTimeout(r, wait));
      try {
        const r = await get("/me/history?limit=1");
        const v = r.items?.[0];
        // the box's clock, not this device's: compare rows, never times
        // newer than any row before this load (the box numbers them in order)
        if (v && v.pack === uuid && v.visited_at > st.lastSeen) { st.lastSeen = v.visited_at; return { path: v.path, title: v.title }; }
      } catch { return null; }
    }
    return null;
  }

  // ---------- bookmark ----------

  async function refreshStar() {
    if (!starB) return;
    const p = cur();
    st.bookmark = null;
    paintStar();
    if (!p) return;
    try { const b = await me.bookmarkOf(uuid, p.path); if (cur() === p) { st.bookmark = b; paintStar(); } } catch { /* stays unstarred */ }
  }
  function paintStar() {
    starB.setAttribute("aria-pressed", String(!!st.bookmark));
    const label = t(st.bookmark ? "reader.unbookmark" : "reader.bookmark");
    starB.setAttribute("aria-label", label); starB.dataset.tip = label;
    starB.replaceChildren(icon(st.bookmark ? "starOn" : "star"));
  }
  async function star() {
    const p = cur();
    if (!p) return;
    starB.disabled = true;
    try { st.bookmark = await me.toggleBookmark(uuid, p.path, st.bookmark); } catch (e) { me.failed(e); }
    starB.disabled = false;
    paintStar();
  }

  // ---------- reader view, highlights and notes ----------

  function setView(v) {
    st.view = v;
    viewB.setAttribute("aria-pressed", String(v === "read"));
    read.hidden = v !== "read";
    frame.hidden = v === "read";
    markB.hidden = true;
    if (v === "read") drawRead(); else over.hidden = true;
  }

  async function drawRead() {
    const path = cur()?.path || (keeps ? null : arg?.path) || entry();
    const my = (st.readSeq = (st.readSeq || 0) + 1);
    fill(read, h("div.spin"));
    markB.hidden = true;
    let r, marks = [];
    try {
      [r, marks] = await Promise.all([
        get(`/packs/${encodeURIComponent(uuid)}/reader?` + q({ path })),
        keeps ? all("/me/highlights?" + q({ pack: uuid, path, limit: 100 }), 500) : [],
      ]);
    } catch (e) {
      if (my === st.readSeq) fill(read, h("div.empty", icon("warn"), h("b", t("reader.viewFailed")), h("span", e.title || "")));
      return;
    }
    if (my !== st.readSeq) return;
    st.readPath = r.path;
    const lang = (r.languages || [])[0];
    const art = h("article.readtext", lang ? { lang } : {}, h("h1", r.title || ""));
    for (const s of r.sections || []) {
      const sec = h("section", { dataset: { sec: s.ordinal ?? "" } });
      if (s.heading && !(s.level === 1 && s.heading === r.title)) sec.append(h("h" + Math.min(6, Math.max(2, s.level || 2)), s.heading));
      const mine = marks.filter((m) => m.passage == null || m.passage === s.ordinal);
      for (const p of s.paragraphs || []) sec.append(paragraph(p, mine));
      // Pictures come through the API on this origin (the pack zone keeps
      // its files to itself, API §4.2); one that cannot load shows its words.
      for (const img of s.images || []) sec.append(picture(r.pack, img));
      art.append(sec);
    }
    const lost = marks.filter((m) => m.needs_attention);
    if (lost.length) art.prepend(h("div.notice", icon("warn"), h("span", t("reader.marksLost", { n: lost.length }))));
    if (keeps) art.append(h("p.muted.readhint", t("reader.highlightHint")));
    fill(read, art);
  }

  // A paragraph with this person's highlights in it marked. A highlight that
  // spans paragraphs is not marked here; it is still listed in Saved.
  function picture(pack, img) {
    const words = img.alt ? t("reader.picture", { alt: img.alt }) : t("reader.pictureNoAlt");
    const fig = h("figure.readimg");
    const pic = h("img", { src: `/api/v1/packs/${encodeURIComponent(pack)}/image?path=${encodeURIComponent(img.path)}`, alt: img.alt || "", loading: "lazy", decoding: "async",
      onerror: () => { fig.className = "noimg"; fill(fig, icon("page"), h("figcaption", words)); } });
    fig.append(pic);
    if (img.alt) fig.append(h("figcaption", img.alt));
    return fig;
  }

  function paragraph(text, marks) {
    const found = [];
    for (const m of marks) {
      const at = text.indexOf(m.quote);
      if (at >= 0 && !found.some((f) => at < f.end && at + m.quote.length > f.at)) found.push({ at, end: at + m.quote.length, m });
    }
    found.sort((a, b) => a.at - b.at);
    const p = h("p");
    let i = 0;
    for (const f of found) {
      if (f.at > i) p.append(text.slice(i, f.at));
      p.append(h("mark", { tabindex: "0", role: "button", "aria-label": t("reader.markOpen"), dataset: { note: f.m.note ? "1" : "" }, onclick: (e) => notePop(f.m, e.currentTarget), onkeydown: (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); notePop(f.m, e.currentTarget); } } }, text.slice(f.at, f.end)));
      i = f.end;
    }
    if (i < text.length) p.append(text.slice(i));
    return p;
  }

  function selected() {
    const sel = getSelection();
    if (!sel || sel.isCollapsed || !sel.rangeCount) return null;
    const r = sel.getRangeAt(0);
    if (!read.contains(r.commonAncestorContainer)) return null;
    const quote = sel.toString().replace(/\s+/g, " ").trim();
    if (!quote) return null;
    const el = r.startContainer.nodeType === 1 ? r.startContainer : r.startContainer.parentElement;
    const sec = el?.closest("section")?.dataset.sec;
    return { quote, passage: sec === "" || sec == null ? null : Number(sec), rect: r.getBoundingClientRect() };
  }

  const placeMark = () => {
    if (!keeps || st.view !== "read") return;
    const s = selected();
    if (!s) { markB.hidden = true; return; }
    const box = stage.getBoundingClientRect();
    markB.hidden = false;
    const w = markB.offsetWidth || 120;
    markB.style.left = Math.max(8, Math.min(box.width - w - 8, s.rect.left - box.left + s.rect.width / 2 - w / 2)) + "px";
    const above = s.rect.top - box.top - 44;
    markB.style.top = (above > 8 ? above : s.rect.bottom - box.top + 8) + "px";
  };
  document.addEventListener("selectionchange", () => { if (read.isConnected) requestAnimationFrame(placeMark); });
  read.addEventListener("scroll", () => { markB.hidden = true; });

  async function highlightSelection() {
    const s = selected();
    markB.hidden = true;
    if (!s) return;
    if (s.quote.length > QUOTE_MAX) { toast(t("reader.quoteLong")); return; }
    try {
      const m = await post("/me/highlights", { pack: uuid, path: st.readPath, quote: s.quote, passage: s.passage });
      getSelection()?.removeAllRanges();
      toast(t("reader.highlighted"), { action: { label: t("reader.addNote"), run: () => editNote(m) } });
      await drawRead();
    } catch (e) {
      toast(t(e.code === "invalid_request" ? "reader.quoteNotFound" : "saved.failed"), { error: true, more: e.code === "invalid_request" ? t("reader.quoteNotFound.more") : e.title || "" });
    }
  }

  let pop = null;
  function notePop(m, at) {
    pop?.remove();
    const box = stage.getBoundingClientRect(), r = at.getBoundingClientRect();
    pop = h("div.notepop.glass", { role: "dialog", "aria-label": t("reader.markOpen") },
      m.note ? h("p.mynote", m.note) : h("p.muted", t("reader.noNote")),
      h("div.acts",
        h("button.btn", { type: "button", onclick: () => { pop.remove(); editNote(m); } }, icon("note"), t(m.note ? "reader.editNote" : "reader.addNote")),
        h("button.btn.danger", { type: "button", onclick: async () => { pop.remove(); try { await del(`/me/highlights/${encodeURIComponent(m.id)}`); toast(t("reader.unhighlighted")); drawRead(); } catch (e) { me.failed(e); } } }, icon("trash"), t("reader.unhighlight"))));
    stage.append(pop);
    pop.style.left = Math.max(8, Math.min(box.width - pop.offsetWidth - 8, r.left - box.left)) + "px";
    pop.style.top = Math.min(box.height - pop.offsetHeight - 8, r.bottom - box.top + 6) + "px";
    pop.querySelector("button").focus();
    const off = (e) => { if (!pop?.contains(e.target) && e.target !== at) { pop?.remove(); document.removeEventListener("pointerdown", off, true); } };
    document.addEventListener("pointerdown", off, true);
  }

  async function editNote(m) {
    const note = await ask({ title: t(m.note ? "reader.editNote" : "reader.addNote"), more: "“" + m.quote + "”", value: m.note || "", placeholder: t("reader.notePlaceholder"), ok: t("save"), max: 10000, multiline: true });
    if (note == null) return;
    try { await patch(`/me/highlights/${encodeURIComponent(m.id)}`, { note }); toast(t("reader.noteSaved")); if (st.view === "read") drawRead(); } catch (e) { me.failed(e); }
  }

  // ---------- contents ----------

  async function toggleOutline() {
    if (!outline.hidden) { outline.hidden = true; outB.setAttribute("aria-pressed", "false"); return; }
    const page = cur();
    outline.hidden = false;
    outB.setAttribute("aria-pressed", "true");
    fill(outline, h("div.spin"));
    try {
      const r = await get(`/packs/${encodeURIComponent(uuid)}/outline?` + q({ path: page?.path || entry() }));
      const secs = (r.sections || []).filter((s) => s.heading);
      fill(outline, secs.length ? secs.map((s) => h("button.l" + (s.level || 1), { type: "button", onclick: () => {
        outline.hidden = true; outB.setAttribute("aria-pressed", "false");
        if (st.view === "read") {
          read.querySelector(`section[data-sec="${s.ordinal}"]`)?.scrollIntoView({ block: "start" });
          return;
        }
        const p = (page?.path || entry()).split("#")[0];
        st.ownNav = true;
        frame.contentWindow.location.replace(urlOf(p) + (s.anchor ? "#" + encodeURIComponent(s.anchor) : ""));
      } }, s.heading)) : h("p.muted", t("reader.noContents")));
    } catch (e) {
      fill(outline, h("p.muted", t(e.code === "page_not_found" ? "reader.noContents" : "reader.contentsFailed")));
    }
  }

  win.matches = (a) => a?.pack === uuid && (!a.path || a.path === cur()?.path);
  win.onArg = (a) => {
    if (a?.view) setView(a.view === "read" ? "read" : "page");
    if (a?.path && a.path !== cur()?.path) navigate(a.path);
  };
  win.onBack = () => { if (st.idx > 0) { go(-1); return true; } return false; };
  // Pack messages (Track C §5's bridge) are not accepted yet: the message
  // list is still to be fixed (docs/webos.md §7). Nothing a pack sends acts.

  if (keeps) {
    try { st.lastSeen = (await get("/me/history?limit=1")).items?.[0]?.visited_at || 0; } catch { /* none yet */ }
  }
  navigate(arg?.path || entry());
  if (st.view === "read") setView("read");
  if (!entry() && !arg?.path) toast(t("reader.noEntry"));
}
