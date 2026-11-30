// Every word the shell shows comes from a message table (contract §16: the
// interface is translatable, and a string baked into a component is a
// defect). English is the only table so far; a translation is one more file
// with the same keys, picked by the person's setting, then the browser's.
import EN from "./strings-en.js";

const TABLES = { en: EN };
let table = EN;
let lang = "en";

export function setLanguage(want) {
  const tries = [want, ...(navigator.languages || [navigator.language || "en"])].filter(Boolean);
  for (const l of tries) {
    const base = String(l).toLowerCase().split("-")[0];
    if (TABLES[base]) { table = TABLES[base]; lang = base; break; }
  }
  document.documentElement.lang = lang;
  return lang;
}

/** Add a part's messages, loaded with it (Box settings: `strings-en-admin.js`). */
export function addStrings(code, more) {
  Object.assign(TABLES[code] || (TABLES[code] = {}), more);
}

export const language = () => lang;
export const languages = () => Object.keys(TABLES);

/** t("library.pages", {n: 3}) — {name} placeholders; a {n} picks key.one / key.other. */
export function t(key, vars = {}) {
  let s = table[key];
  if (s == null && "n" in vars) s = table[`${key}.${pluralRule(vars.n)}`];
  if (s == null) s = EN[key] ?? (("n" in vars) ? EN[`${key}.${pluralRule(vars.n)}`] : null);
  if (s == null) { console.warn("missing message", key); return key; }
  return s.replace(/\{(\w+)\}/g, (_, k) => (k in vars ? formatVar(vars[k]) : `{${k}}`));
}

function pluralRule(n) {
  try { return new Intl.PluralRules(lang).select(n); } catch { return n === 1 ? "one" : "other"; }
}

function formatVar(v) {
  return typeof v === "number" ? v.toLocaleString(lang) : String(v);
}

export function timeText(d) {
  return d.toLocaleTimeString(lang, { hour: "numeric", minute: "2-digit" });
}
export function dateText(d) {
  return d.toLocaleDateString(lang, { weekday: "long", day: "numeric", month: "long" });
}
/** "3 minutes ago", "yesterday" — from a Unix time in seconds. */
export function agoText(unix) {
  const s = Math.round(unix - Date.now() / 1000);
  const rtf = new Intl.RelativeTimeFormat(lang, { numeric: "auto" });
  const a = Math.abs(s);
  if (a < 60) return rtf.format(0, "second");
  if (a < 3600) return rtf.format(Math.round(s / 60), "minute");
  if (a < 86400) return rtf.format(Math.round(s / 3600), "hour");
  if (a < 86400 * 30) return rtf.format(Math.round(s / 86400), "day");
  return new Date(unix * 1000).toLocaleDateString(lang, { day: "numeric", month: "short", year: "numeric" });
}
export function bytesText(n) {
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0, x = n;
  while (x >= 1000 && i < u.length - 1) { x /= 1000; i++; }
  return `${x.toLocaleString(lang, { maximumFractionDigits: x < 10 && i ? 1 : 0 })} ${u[i]}`;
}
export function languageName(code) {
  try { return new Intl.DisplayNames([lang], { type: "language" }).of(code) || code; } catch { return code; }
}
