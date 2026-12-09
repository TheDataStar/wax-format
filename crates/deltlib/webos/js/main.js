// DeltOS WebOS: the screen the box serves to every device (docs/webos.md).
import { $ } from "./dom.js";
import * as prefs from "./prefs.js";
import { setLanguage } from "./i18n.js";
import { setCsrf, whenSignedOut, del } from "./api.js";
import { signIn, markSignedOut } from "./signin.js";
import * as shell from "./shell.js";
import * as wm from "./wm.js";
import { loadAddons } from "./apps.js";

prefs.load();
setLanguage(prefs.prefs().language);

const root = $("#root");

async function run() {
  const session = await signIn(root);
  setCsrf(session.csrf_token);
  shell.ctx.signOut = signOut;
  shell.ctx.session = session;
  await loadAddons();
  shell.start(root, session);
}

async function signOut() {
  try { await del("/session"); } catch { /* signed out already */ }
  markSignedOut(true);
  backToSignIn();
}

let leaving = false;
function backToSignIn() {
  if (leaving) return;
  leaving = true;
  wm.closeAll();
  setCsrf(null);
  // a fresh page: nothing of the last person stays in memory
  location.replace(location.pathname);
}

whenSignedOut(backToSignIn);
run();
