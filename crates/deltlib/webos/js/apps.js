// The apps base DeltOS has (docs/webos.md §4). Each opens in a window and is
// loaded only when first opened. Add-ons the box runs join the list from
// GET /launcher (docs/addon-platform.md §9): only those this person may open,
// each opened at its own address in a new tab; nothing here is a picture of
// an app that does not exist.
import { t } from "./i18n.js";
import { get } from "./api.js";
import { hueOf } from "./dom.js";
import { ctx } from "./shell.js";

export const GROUPS = ["learn", "addons", "system"];

// Classroom is for people in a class or teaching one (a grant at a class's scope).
const TEACHING = ["lists.assign", "progress.view", "profile.manage"];
function inAClass(s) {
  return !!s?.class_or_group || (s?.permissions || []).some((p) => p.scope && TEACHING.includes(p.permission));
}

// Box settings is for people who may run the box (admin.console, box-wide).
export const boxWide = (s, p) => !!s && (s.all_permissions || (s.permissions || []).some((x) => x.permission === p && !x.scope));

export const APPS = [
  { id: "library", group: "learn", icon: "book", colour: "#c0612a", load: () => import("./apps/library.js") },
  { id: "reader", group: null, icon: "page", colour: "#3c6b9e", multi: true, load: () => import("./apps/reader.js") },
  { id: "saved", group: "learn", icon: "bookmarks", colour: "#8a5a9e", personal: true, load: () => import("./apps/saved.js") },
  { id: "classroom", group: "learn", icon: "people", colour: "#2f7d6d", personal: true, when: inAClass, load: () => import("./apps/classroom.js") },
  { id: "search", group: "learn", icon: "search", colour: "#2f6fb3", load: () => import("./apps/search.js") },
  { id: "settings", group: "system", icon: "gear", colour: "#555b66", load: () => import("./apps/settings.js") },
  { id: "admin", group: "system", icon: "sliders", colour: "#7a5c2e", when: (s) => boxWide(s, "admin.console"), load: () => import("./apps/admin.js") },
  { id: "about", group: "system", icon: "info", colour: "#3f7a63", load: () => import("./apps/about.js") },
];

export const byId = Object.fromEntries(APPS.map((a) => [a.id, a]));
export const appName = (a) => (a.addon ? a.addon.name : t(`app.${a.id}`));
export const appDesc = (a) => (a.addon ? a.addon.summary : t(`app.${a.id}.desc`));

/** The add-ons this person may open now, into APPS as `addon:<id>`. */
export async function loadAddons() {
  let list = [];
  try { list = (await get("/launcher", { quiet401: true }))?.apps || []; } catch { list = []; }
  for (let i = APPS.length - 1; i >= 0; i--) if (APPS[i].addon) { delete byId[APPS[i].id]; APPS.splice(i, 1); }
  for (const x of list) {
    const a = { id: "addon:" + x.id, group: "addons", icon: "boxes", colour: hueOf(x.id), addon: x };
    APPS.push(a);
    byId[a.id] = a;
  }
}
/** Apps a person can start from the launcher (the reader opens from a page). */
// Guest keeps nothing, so the apps that only show what is kept are left out.
export const available = (a) => !!a && !(a.personal && ctx.session?.guest) && (!a.when || a.when(ctx.session));
export const launchable = () => APPS.filter((a) => a.group && available(a));
export const DEFAULT_PINS = ["library", "search", "saved", "classroom", "settings"];
