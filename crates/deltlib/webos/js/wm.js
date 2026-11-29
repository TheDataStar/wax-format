// The window manager, carried over from the reviewed shell mock (2026-11-22):
// free windows on a laptop (drag, resize, snap to halves and quarters by
// dragging to an edge or corner, double-click to maximise, minimise into the
// shelf), full-size windows on a tablet, one app at a time on a phone.
// Everything here runs on the visitor's device; the box is never asked.
import { h, $, reducedMotion } from "./dom.js";
import { icon } from "./icons.js";
import { t } from "./i18n.js";
import { appName } from "./apps.js";

const GAP = 8;
export const S = { wins: [], mru: [], z: 100, seq: 0, mode: "desktop", forceTablet: false };
const listeners = new Set();
export const onChange = (f) => listeners.add(f);
const changed = () => { for (const f of listeners) f(); };
let layer = null;

export function init(container) {
  layer = container;
  addEventListener("resize", computeMode);
  computeMode();
}

export function computeMode() {
  const w = innerWidth;
  const coarse = matchMedia("(pointer: coarse)").matches;
  const m = w <= 700 ? "phone" : (S.forceTablet || (coarse && w <= 1366)) ? "tablet" : "desktop";
  const was = S.mode;
  S.mode = m;
  document.documentElement.dataset.mode = m;
  if (m !== was) for (const x of S.wins) if (m !== "desktop" && x.state === "normal") x.state = "max";
  if (m === "phone" && was !== "phone") {
    // one app at a time: keep only the front window showing
    const f = frontWin();
    for (const x of S.wins) if (x !== f && !x.min) hide(x);
  }
  for (const x of S.wins) applyGeom(x);
  changed();
}

function px(name) {
  return parseFloat(getComputedStyle(document.documentElement).getPropertyValue(name)) || 0;
}

export function area() {
  const top = px("--top"), shelf = px("--shelf");
  if (S.mode === "phone") return { x: 0, y: top, w: innerWidth, h: innerHeight - top - shelf };
  return { x: GAP, y: top + GAP, w: innerWidth - GAP * 2, h: innerHeight - top - GAP - shelf };
}

function rectFor(w) {
  const A = area();
  if (S.mode === "phone") return A;
  const hw = (A.w - GAP) / 2, hh = (A.h - GAP) / 2;
  switch (w.state) {
    case "max": return A;
    case "l": return { x: A.x, y: A.y, w: hw, h: A.h };
    case "r": return { x: A.x + hw + GAP, y: A.y, w: hw, h: A.h };
    case "tl": return { x: A.x, y: A.y, w: hw, h: hh };
    case "tr": return { x: A.x + hw + GAP, y: A.y, w: hw, h: hh };
    case "bl": return { x: A.x, y: A.y + hh + GAP, w: hw, h: hh };
    case "br": return { x: A.x + hw + GAP, y: A.y + hh + GAP, w: hw, h: hh };
    default: return w.rect;
  }
}

function applyGeom(w, animate) {
  const r = rectFor(w), el = w.el;
  if (animate && !reducedMotion()) {
    el.classList.add("anim");
    clearTimeout(w.at);
    w.at = setTimeout(() => el.classList.remove("anim"), 220);
  }
  Object.assign(el.style, { left: r.x + "px", top: r.y + "px", width: r.w + "px", height: r.h + "px" });
  el.classList.toggle("max", w.state === "max" || S.mode === "phone");
  el.classList.toggle("snapped", !["normal", "max"].includes(w.state));
  const mx = el.querySelector(".mx");
  const m = w.state !== "normal";
  mx.replaceChildren(icon(m ? "restore" : "max"));
  mx.setAttribute("aria-label", t(m ? "win.restore" : "win.maximise"));
  mx.dataset.tip = t(m ? "win.restore" : "win.maximise");
}

export const winsOf = (appId) => S.wins.filter((w) => w.app.id === appId);
export function frontWin() {
  const v = S.wins.filter((w) => !w.min);
  return v.length ? v.reduce((a, b) => (a.z > b.z ? a : b)) : null;
}

/** The app's icon tile; `label` replaces the app's own icon with text (a pack's initial). */
export function appIcon(app, { label, colour } = {}) {
  const el = h("span.ico", { style: { "--c": colour || app.colour } });
  if (label) { el.classList.add("txt"); el.textContent = label; } else el.append(icon(app.icon, 2));
  return el;
}

/**
 * Open a window for `app`. `app.load()` gives a module whose `mount(win, arg)`
 * draws into `win.body`; it may set `win.onArg(arg)` (opened again with a new
 * argument), `win.onBack()` (return true if it went back), `win.onClose()`
 * `win.matches(arg)` (this window already shows that argument) and
 * `win.onReopen()` (opened again with nothing new: show what is current).
 */
export async function openWindow(app, arg = null, fromEl = null, forceNew = false) {
  let w = forceNew ? null : S.wins.find((x) => x.app.id === app.id && (!app.multi || (arg != null && x.matches?.(arg))));
  if (w) {
    if (arg != null && w.onArg) w.onArg(arg);
    else w.onReopen?.();
    if (w.min) restore(w); else focus(w);
    return w;
  }
  if (S.mode === "phone") for (const x of S.wins) if (!x.min) hide(x);
  const A = area(), n = S.wins.filter((x) => !x.min).length;
  const W = Math.min(app.width || 880, A.w - 80), H = Math.min(app.height || 600, A.h - 40);
  w = {
    id: ++S.seq, app, arg, min: false, z: 0, title: appName(app), sub: "",
    state: S.mode === "desktop" ? "normal" : "max",
    rect: { x: Math.round(A.x + (A.w - W) / 2 - 80 + (n % 6) * 32), y: Math.round(A.y + 24 + (n % 6) * 28), w: W, h: H },
  };
  w.rect.x = Math.max(A.x, Math.min(w.rect.x, A.x + A.w - W));
  w.rect.y = Math.max(A.y, Math.min(w.rect.y, A.y + A.h - H));

  const ttl = h("span.ttl"), sub = h("span.sub"), tico = h("span");
  const mn = h("button.wc.mn", { type: "button", "aria-label": t("win.minimise"), "data-tip": t("win.minimise"), onclick: () => minimise(w) }, icon("min"));
  const mx = h("button.wc.mx", { type: "button", onclick: () => toggleMax(w) });
  const x = h("button.wc.x", { type: "button", "aria-label": t("win.close"), "data-tip": t("win.close"), onclick: () => close(w) }, icon("x"));
  const back = h("button.pback", { type: "button", "aria-label": t("win.back"), onclick: () => { if (!w.onBack?.()) goHome(); } }, icon("back"));
  const bar = h("div.tbar", back, tico, ttl, sub, h("span.sp"), mn, mx, x);
  w.body = h("div.wbody");
  w.el = h("section.win", { role: "dialog", tabindex: "-1" }, bar, w.body,
    ...["n", "s", "e", "w", "ne", "nw", "se", "sw"].map((d) => h(`span.rz.${d}`, { "data-rz": d })));
  w.setTitle = (title, subtitle = "", iconOpts) => {
    w.title = title || appName(app);
    w.sub = subtitle;
    if (iconOpts !== undefined) w.iconOpts = iconOpts;
    ttl.textContent = w.title;
    sub.textContent = subtitle ? "· " + subtitle : "";
    tico.replaceChildren(appIcon(app, w.iconOpts || {}));
    w.el.setAttribute("aria-label", w.title);
    changed();
  };
  w.setTitle(w.title);
  layer.append(w.el);
  S.wins.push(w);
  applyGeom(w);
  w.el.addEventListener("pointerdown", () => { if (frontWin() !== w) focus(w); });
  // a click inside a pack frame never reaches this page: focus follows the frame
  w.el.addEventListener("focusin", () => { if (frontWin() !== w) focus(w); });
  bar.addEventListener("dblclick", (e) => { if (e.target.closest("button") || S.mode === "phone") return; toggleMax(w); });
  bar.addEventListener("contextmenu", (e) => { e.preventDefault(); menuFor?.(w, e.clientX, e.clientY); });
  drag(w, bar);
  resize(w);
  focus(w);
  if (!reducedMotion()) {
    const src = fromEl?.getBoundingClientRect?.(), r = w.el.getBoundingClientRect();
    const from = src && src.width
      ? `translate(${src.left + src.width / 2 - (r.left + r.width / 2)}px,${src.top + src.height / 2 - (r.top + r.height / 2)}px) scale(.2)`
      : "translateY(10px) scale(.97)";
    w.el.animate([{ transform: from, opacity: 0 }, { transform: "none", opacity: 1 }], { duration: 220, easing: "cubic-bezier(.2,.8,.2,1)" });
  }
  try {
    const mod = await app.load();
    await mod.mount(w, arg);
  } catch (e) {
    console.error(e);
    w.body.replaceChildren(h("div.empty", icon("warn"), h("b", t("win.failed")), h("span", t("win.failed.more"))));
  }
  return w;
}

let menuFor = null;
export const setWindowMenu = (f) => { menuFor = f; };

export function toggleMax(w) { w.state = w.state === "normal" ? "max" : "normal"; applyGeom(w, true); }
export function snap(w, z) { w.state = z; applyGeom(w, true); focus(w); }

export function focus(w) {
  for (const x of S.wins) x.el.classList.remove("front");
  w.el.classList.add("front");
  w.z = ++S.z;
  w.el.style.zIndex = w.z;
  S.mru = [w.id, ...S.mru.filter((i) => i !== w.id)];
  if (!w.el.contains(document.activeElement)) w.el.focus({ preventScroll: true });
  changed();
}

function hide(w) { w.min = true; w.el.hidden = true; w.el.classList.remove("front"); }

function shelfTarget(w) {
  const b = document.querySelector(`[data-shelf="${w.app.id}"]`);
  if (b && S.mode !== "phone") return b.getBoundingClientRect();
  return { left: innerWidth / 2 - 20, top: innerHeight - 40, width: 40, height: 40 };
}

function genie(w, out) {
  if (reducedMotion()) return Promise.resolve();
  const r = w.el.getBoundingClientRect(), tg = shelfTarget(w);
  const k = Math.max(0.06, tg.width / Math.max(1, r.width));
  const to = `translate(${tg.left + tg.width / 2 - (r.left + r.width / 2)}px,${tg.top + tg.height / 2 - (r.top + r.height / 2)}px) scale(${k})`;
  const frames = out ? [{ transform: "none", opacity: 1 }, { transform: to, opacity: 0 }] : [{ transform: to, opacity: 0 }, { transform: "none", opacity: 1 }];
  return w.el.animate(frames, { duration: 240, easing: "cubic-bezier(.3,0,.2,1)" }).finished.catch(() => {});
}

export function minimise(w) {
  if (w.min) return;
  w.min = true;
  w.el.classList.remove("front");
  genie(w, true).then(() => { if (w.min) w.el.hidden = true; });
  const nf = frontWin();
  if (nf) nf.el.classList.add("front");
  changed();
}

export function restore(w) {
  if (S.mode === "phone") for (const x of S.wins) if (x !== w && !x.min) hide(x);
  w.min = false;
  w.el.hidden = false;
  focus(w);
  genie(w, false);
}

export function close(w, instant) {
  w.onClose?.();
  S.wins = S.wins.filter((x) => x !== w);
  S.mru = S.mru.filter((i) => i !== w.id);
  const nf = frontWin();
  if (nf) focus(nf); else changed();
  if (instant || reducedMotion() || w.min) { w.el.remove(); return; }
  w.el.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "scale(.96)" }], { duration: 140, easing: "ease-in" })
    .finished.catch(() => {}).then(() => w.el.remove());
}

export function closeAll() { for (const w of [...S.wins]) close(w, true); }
export function showDesktop() { for (const w of S.wins) if (!w.min) minimise(w); }
export function goHome() { for (const w of S.wins) if (!w.min) hide(w); changed(); }
export const mruWins = () => S.mru.map((id) => S.wins.find((w) => w.id === id)).filter(Boolean);

function drag(w, bar) {
  bar.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || e.target.closest("button") || S.mode !== "desktop") return;
    e.preventDefault();
    document.body.classList.add("dragging");
    const sx = e.clientX, sy = e.clientY;
    let r0 = { ...rectFor(w) }, moving = false, zone = null, hint = null, ox = sx, oy = sy;
    bar.setPointerCapture(e.pointerId);
    const A = area();
    const mv = (ev) => {
      if (!moving && Math.hypot(ev.clientX - sx, ev.clientY - sy) < 5) return;
      if (!moving) {
        moving = true;
        if (w.state !== "normal") {
          // pulled out of a snap: the old size, under the pointer at the same spot
          const frac = (sx - r0.x) / r0.w;
          w.state = "normal";
          w.rect.x = sx - frac * w.rect.w; w.rect.y = Math.max(A.y, sy - 18);
          r0 = { ...w.rect }; ox = sx; oy = sy;
        }
      }
      w.rect.x = r0.x + ev.clientX - ox;
      w.rect.y = Math.max(A.y, Math.min(A.y + A.h - 40, r0.y + ev.clientY - oy));
      applyGeom(w);
      const X = ev.clientX, Y = ev.clientY, edge = 14;
      zone = Y <= A.y - GAP + 4 ? "max"
        : X <= edge ? (Y < innerHeight * 0.25 ? "tl" : Y > innerHeight * 0.7 ? "bl" : "l")
        : X >= innerWidth - edge ? (Y < innerHeight * 0.25 ? "tr" : Y > innerHeight * 0.7 ? "br" : "r") : null;
      if (zone && !hint) { hint = h("div.snaphint"); document.body.append(hint); }
      if (!zone && hint) { hint.remove(); hint = null; }
      if (hint) {
        const hr = rectFor({ state: zone, rect: w.rect });
        Object.assign(hint.style, { left: hr.x + "px", top: hr.y + "px", width: hr.w + "px", height: hr.h + "px" });
      }
    };
    const up = () => {
      bar.removeEventListener("pointermove", mv);
      bar.removeEventListener("pointerup", up);
      bar.removeEventListener("pointercancel", up);
      document.body.classList.remove("dragging");
      if (hint) { hint.remove(); hint = null; }
      if (zone) { w.state = zone; applyGeom(w, true); }
    };
    bar.addEventListener("pointermove", mv);
    bar.addEventListener("pointerup", up);
    bar.addEventListener("pointercancel", up);
  });
}

function resize(w) {
  for (const hd of w.el.querySelectorAll("[data-rz]")) {
    hd.addEventListener("pointerdown", (e) => {
      e.stopPropagation(); e.preventDefault(); focus(w);
      document.body.classList.add("dragging");
      const d = hd.dataset.rz, sx = e.clientX, sy = e.clientY, r0 = { ...w.rect }, MW = 320, MH = 240, A = area();
      hd.setPointerCapture(e.pointerId);
      const mv = (ev) => {
        const dx = ev.clientX - sx, dy = ev.clientY - sy, r = { ...r0 };
        if (d.includes("e")) r.w = Math.max(MW, r0.w + dx);
        if (d.includes("s")) r.h = Math.max(MH, r0.h + dy);
        if (d.includes("w")) { r.w = Math.max(MW, r0.w - dx); r.x = r0.x + r0.w - r.w; }
        if (d.includes("n")) { r.h = Math.max(MH, r0.h - dy); r.y = Math.max(A.y, r0.y + r0.h - r.h); }
        w.rect = r;
        applyGeom(w);
      };
      const up = () => {
        document.body.classList.remove("dragging");
        hd.removeEventListener("pointermove", mv);
        hd.removeEventListener("pointerup", up);
      };
      hd.addEventListener("pointermove", mv);
      hd.addEventListener("pointerup", up);
    });
  }
}

export function layerEl() { return layer || $("#wins"); }
