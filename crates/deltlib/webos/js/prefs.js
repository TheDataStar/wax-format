// This device's appearance choices. They are about the screen, not the
// person, so they stay in this browser (localStorage), never on the box, and
// a shared screen keeps them across people. Anything that may be missing or
// blocked (a private window) falls back to the defaults: dark, normal text,
// motion as the device says.

const KEY = "deltos.prefs.v1";
const DEFAULTS = { theme: "dark", colourblind: false, text: "normal", still: false, flat: false, pinned: null, language: "" };
let P = { ...DEFAULTS };
const listeners = new Set();

export function load() {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) || "{}");
    P = { ...DEFAULTS, ...(v && typeof v === "object" ? v : {}) };
  } catch { P = { ...DEFAULTS }; }
  apply();
  return P;
}

export const prefs = () => P;

export function set(k, v) {
  P = { ...P, [k]: v };
  try { localStorage.setItem(KEY, JSON.stringify(P)); } catch { /* private window: this visit only */ }
  apply();
  for (const f of listeners) f(P);
}

export function reset() {
  try { localStorage.removeItem(KEY); } catch { /* nothing kept */ }
  P = { ...DEFAULTS };
  apply();
  for (const f of listeners) f(P);
}

export const onChange = (f) => listeners.add(f);

function apply() {
  const r = document.documentElement;
  r.dataset.theme = P.theme === "light" ? "light" : "dark";
  r.toggleAttribute("data-cb", !!P.colourblind);
  if (P.text === "large") r.dataset.text = "large"; else delete r.dataset.text;
  r.toggleAttribute("data-still", !!P.still);
  r.toggleAttribute("data-flat", !!P.flat);
}
