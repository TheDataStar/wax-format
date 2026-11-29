// Small DOM helpers. Elements are built with h(), never from HTML strings, so
// text from packs and people is always text (no markup can slip in), and no
// inline style attribute is ever parsed (the page's CSP forbids them; styles
// set through el.style are allowed).

export const $ = (s, root = document) => root.querySelector(s);
export const $$ = (s, root = document) => [...root.querySelectorAll(s)];

/** h("button.btn.primary", {onclick, type: "button"}, "Sign in", child...) */
export function h(spec, attrs, ...kids) {
  if (attrs == null || typeof attrs !== "object" || attrs instanceof Node || Array.isArray(attrs)) {
    if (attrs != null) kids.unshift(attrs);
    attrs = {};
  }
  // "tag.class.class#id": the id may come anywhere after the tag
  let id = null;
  spec = spec.replace(/#([\w-]+)/, (_, x) => { id = x; return ""; });
  const [tag, ...classes] = spec.split(".");
  const el = document.createElement(tag || "div");
  if (classes.length) el.className = classes.join(" ");
  if (id) el.id = id;
  for (const [k, v] of Object.entries(attrs)) {
    if (v == null || v === false) continue;
    if (k.startsWith("on") && typeof v === "function") el.addEventListener(k.slice(2), v);
    else if (k === "style" && typeof v === "object") for (const [p, val] of Object.entries(v)) el.style.setProperty(p, val);
    else if (k === "dataset") Object.assign(el.dataset, v);
    else if (k === "class") el.className += (el.className ? " " : "") + v;
    else if (k in el && k !== "list" && typeof v !== "string") el[k] = v;
    else el.setAttribute(k, v === true ? "" : String(v));
  }
  add(el, kids);
  return el;
}

function add(el, kids) {
  for (const k of kids.flat(Infinity)) {
    if (k == null || k === false) continue;
    el.append(k instanceof Node ? k : document.createTextNode(String(k)));
  }
}

/** Replace an element's children. */
export function fill(el, ...kids) {
  el.replaceChildren();
  add(el, kids);
  return el;
}

/** An SVG from trusted markup (the shell's own icon paths only). */
export function svgEl(markup) {
  const t = document.createElement("template");
  t.innerHTML = markup;
  return t.content.firstElementChild;
}

export const reducedMotion = () =>
  document.documentElement.hasAttribute("data-still") || matchMedia("(prefers-reduced-motion: reduce)").matches;

/** A stable colour for something with no colour of its own (a pack). */
export function hueOf(s) {
  let x = 0;
  for (const ch of String(s)) x = (x * 31 + ch.codePointAt(0)) >>> 0;
  // dark enough under white text in both themes (lightness 34%)
  return `hsl(${x % 360} 42% 34%)`;
}

export function initials(name) {
  const s = String(name || "?").trim();
  const first = [...s][0] || "?";
  return first.toUpperCase();
}
