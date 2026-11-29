// Reader: one page of a pack, exactly as the pack built it, in a sandboxed
// frame on the person's own pack hostname (deltd API §2, §4.4; Track C §5).
// The frame is another origin, so this page cannot read it; it learns which
// page is showing from the person's own history (§6.5), which the box writes
// as it serves each page. Guest has no history, so Guest's window shows the
// pack's name only.
//
// Frame rules (privilege boundary rule 15, Track C §5): scripts and the
// pack's own origin, nothing else: no top navigation, no popups, no forms.
import { h, fill, initials } from "../dom.js";
import { icon } from "../icons.js";
import { t } from "../i18n.js";
import { get, q } from "../api.js";
import { ctx, packColour, packName, toast } from "../shell.js";

const SANDBOX = "allow-scripts allow-same-origin";

export async function mount(win, arg) {
  win.app.width = 980;
  win.app.height = 680;
  const uuid = arg?.pack;
  const st = { stack: [], idx: -1, ownNav: false, base: "", pack: null, lastSeen: 0 };
  win.setTitle(packName(uuid), "", { label: initials(packName(uuid)), colour: packColour(uuid) });
  const title = h("span.ttl");
  const backB = h("button.ibtn", { type: "button", "aria-label": t("reader.back"), "data-tip": t("reader.back"), disabled: true, onclick: () => go(-1) }, icon("back"));
  const fwdB = h("button.ibtn", { type: "button", "aria-label": t("reader.forward"), "data-tip": t("reader.forward"), disabled: true, onclick: () => go(1) }, icon("fwd"));
  const homeB = h("button.ibtn", { type: "button", "aria-label": t("reader.packHome"), "data-tip": t("reader.packHome"), onclick: () => navigate(entry()) }, icon("home"));
  const outB = h("button.ibtn", { type: "button", "aria-label": t("reader.contents"), "data-tip": t("reader.contents"), "aria-pressed": "false", onclick: () => toggleOutline() }, icon("list"));
  const reloadB = h("button.ibtn", { type: "button", "aria-label": t("reader.reload"), "data-tip": t("reader.reload"), onclick: () => frame.contentWindow?.location.replace(urlOf(cur()?.path || entry())) }, icon("reload"));
  const frame = h("iframe", { sandbox: SANDBOX, referrerpolicy: "no-referrer", title: t("reader.frame") });
  const over = h("div.over", h("div.spin"));
  const outline = h("nav.outline", { hidden: true, "aria-label": t("reader.contents") });
  const stage = h("div.stage", frame, over, outline);
  fill(win.body, h("div.reader", h("div.tool", backB, fwdB, homeB, title, h("span.sp"), outB, reloadB), stage));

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

  function entry() { return st.pack?.manifest?.entry_point || ""; }
  function urlOf(path) { return st.base + "/" + String(path || "").split("/").map(encodeURIComponent).join("/").replace(/%23/g, "#"); }
  function cur() { return st.stack[st.idx]; }
  function buttons() { backB.disabled = st.idx <= 0; fwdB.disabled = st.idx >= st.stack.length - 1; }
  function show(page) {
    title.textContent = page?.title || "";
    win.setTitle(page?.title || name, page?.title ? name : "");
    buttons();
  }

  function navigate(path) {
    over.hidden = false;
    outline.hidden = true; outB.setAttribute("aria-pressed", "false");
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
    over.hidden = true;
    if (ctx.session.guest) return;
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
        const p = (page?.path || entry()).split("#")[0];
        st.ownNav = true;
        frame.contentWindow.location.replace(urlOf(p) + (s.anchor ? "#" + encodeURIComponent(s.anchor) : ""));
      } }, s.heading)) : h("p.muted", t("reader.noContents")));
    } catch (e) {
      fill(outline, h("p.muted", t(e.code === "page_not_found" ? "reader.noContents" : "reader.contentsFailed")));
    }
  }

  win.matches = (a) => a?.pack === uuid && (!a.path || a.path === cur()?.path);
  win.onArg = (a) => { if (a?.path && a.path !== cur()?.path) navigate(a.path); };
  win.onBack = () => { if (st.idx > 0) { go(-1); return true; } return false; };
  // Pack messages (Track C §5's bridge) are not accepted yet: the message
  // list is still to be fixed (docs/webos.md §7). Nothing a pack sends acts.

  if (!ctx.session.guest) {
    try { st.lastSeen = (await get("/me/history?limit=1")).items?.[0]?.visited_at || 0; } catch { /* none yet */ }
  }
  navigate(arg?.path || entry());
  if (!entry() && !arg?.path) toast(t("reader.noEntry"));
}
