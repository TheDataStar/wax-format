// The apps base DeltOS has (docs/webos.md §4). Each opens in a window and is
// loaded only when first opened. Add-ons join this list from their manifests
// (contract §15) once the platform can start them (Track G, G1); nothing here
// is a picture of an app that does not exist.
import { t } from "./i18n.js";
import { ctx } from "./shell.js";

export const GROUPS = ["learn", "system"];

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
export const appName = (a) => t(`app.${a.id}`);
export const appDesc = (a) => t(`app.${a.id}.desc`);
/** Apps a person can start from the launcher (the reader opens from a page). */
// Guest keeps nothing, so the apps that only show what is kept are left out.
export const available = (a) => !!a && !(a.personal && ctx.session?.guest) && (!a.when || a.when(ctx.session));
export const launchable = () => APPS.filter((a) => a.group && available(a));
export const DEFAULT_PINS = ["library", "search", "saved", "classroom", "settings"];
