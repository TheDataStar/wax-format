// The WebOS in real browsers against the rig (rig.sh): a laptop, a phone and a
// teacher's trusted device. TAP-style lines; exits 1 if any check failed.
//
//   node e2e.mjs DIR [SHOTS_DIR]
//
// Every *.lan name goes to the rig's address (the box's own DNS does this on
// a box). Not 127.0.0.1: deltd treats loopback as the box's own screen.
import { createRequire } from "node:module";
import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import https from "node:https";

// CommonJS require finds a Playwright installed anywhere on NODE_PATH or globally
const { chromium, devices } = createRequire(import.meta.url)("playwright");

const DIR = process.argv[2];
const SHOTS = process.argv[3] || path.join(DIR, "shots");
fs.mkdirSync(SHOTS, { recursive: true });
const state = JSON.parse(fs.readFileSync(path.join(DIR, "state.json"), "utf8"));
const HOME = "http://home.deltos.lan/";
let fails = 0, n = 0;
const results = { checks: [], bytes: {} };

function check(what, ok, detail = "") {
  n++;
  results.checks.push({ what, ok: !!ok });
  if (ok) console.log(`ok ${n} - ${what}`);
  else { fails++; console.log(`not ok ${n} - ${what}`); if (detail) console.log(`# ${String(detail).slice(0, 500)}`); }
  return !!ok;
}
let current = null; // the page a step is driving, shot when the step fails
async function step(name, fn) {
  try { await fn(); } catch (e) {
    check(`${name} ran to the end`, false, e.stack || e);
    await current?.screenshot({ path: path.join(SHOTS, `failed-${name}.png`) }).catch(() => {});
  }
}

// this machine's own web proxy must not be used for the box's names
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(https?|all)_proxy$/i.test(k)));
const browser = await chromium.launch({ env, args: [`--host-resolver-rules=MAP *.lan ${state.addr}`, "--no-proxy-server"] });

function watch(page, label) {
  const bad = [];
  page.on("console", (m) => {
    const t = m.text();
    const fromShell = !m.location()?.url || m.location().url.startsWith("http://home.deltos.lan") || m.location().url.startsWith("https://home.deltos.lan");
    // an expected refusal (no session yet, not a remembered device) is logged
    // by the browser as a failed load; those are checked by status instead
    if (/^Failed to load resource/.test(t)) return;
    if (fromShell && (m.type() === "error" || /Refused to|missing message|Content Security Policy/i.test(t))) bad.push(t);
  });
  page.on("pageerror", (e) => bad.push(String(e)));
  page.on("response", (r) => { if (r.status() >= 500) bad.push(`${r.status()} ${r.url()}`); });
  return () => check(`${label}: no script errors, missing messages or CSP refusals in the shell`, !bad.length, bad.join(" | "));
}

async function signInWithCard(page, code) {
  await page.goto(HOME + "#card=" + encodeURIComponent(code));
  await page.waitForSelector("#meBtn .avatar", { timeout: 15000 });
}

const shot = (page, name) => page.screenshot({ path: path.join(SHOTS, name) });
const frameOf = async (page) => {
  const el = await page.waitForSelector(".win.front iframe");
  return el.contentFrame();
};
const titleOf = (page) => page.locator(".win.front .tbar .ttl").textContent();

// The second box (rig.sh, port 8443), driven by its API: its admin makes the
// pairing code there while the browser pairs from the first box.
const BOX2 = { cookie: "", csrf: "" };
function box2(method, p, body) {
  return new Promise((resolve, reject) => {
    const data = body ? JSON.stringify(body) : null;
    const headers = { host: "home.deltos.lan", origin: "https://home.deltos.lan", cookie: BOX2.cookie };
    if (data) { headers["content-type"] = "application/json"; headers["content-length"] = Buffer.byteLength(data); }
    if (method !== "GET" && BOX2.csrf) headers["x-delt-csrf"] = BOX2.csrf;
    const req = https.request({ host: state.addr, port: 8443, path: "/api/v1" + p, method, servername: "home.deltos.lan", headers,
      ca: fs.readFileSync(path.join(DIR, "tls2/ca.crt")) }, (res) => {
      let b = "";
      res.on("data", (c) => (b += c));
      res.on("end", () => {
        const set = res.headers["set-cookie"] || [];
        if (set.length) BOX2.cookie = set.map((c) => c.split(";")[0]).join("; ");
        let j = null;
        try { j = JSON.parse(b); } catch {}
        resolve({ status: res.statusCode, json: j });
      });
    });
    req.on("error", reject);
    if (data) req.write(data);
    req.end();
  });
}

// ---------- laptop ----------
await step("laptop", async () => {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const page = await ctx.newPage();
  const done = watch(page, "laptop");
  current = page;
  const progress = [];
  page.on("response", (r) => { if (r.url().endsWith("/api/v1/progress-events")) progress.push({ type: r.request().postDataJSON()?.event_type, status: r.status() }); });
  let bytes = 0, files = 0;
  page.on("requestfinished", async (r) => {
    if (!r.url().startsWith("http://home.deltos.lan/") || r.url().includes("/api/")) return;
    const s = await r.sizes().catch(() => null);
    if (s) { bytes += s.responseBodySize + s.responseHeadersSize; files++; }
  });
  await page.goto(HOME);
  await page.waitForSelector(".sheet #code");
  check("a device that never signed in gets the sign-in sheet, asking for the card's code", await page.isVisible("#code"));
  await page.waitForLoadState("networkidle");
  results.bytes.first_visit = { bytes, files };
  check(`first visit fetched the screen in ${bytes} bytes over ${files} files (budget 60 kB; apps load when opened)`, bytes > 0 && bytes < 60_000);
  await shot(page, "01-sign-in-card.png");

  // a second visit asks again for the page only; everything else is kept
  bytes = 0; files = 0;
  await page.goto("about:blank");
  await page.goto(HOME);
  await page.waitForSelector(".sheet #code");
  await page.waitForLoadState("networkidle");
  results.bytes.second_visit = { bytes, files };
  check(`a second visit costs the page's revalidation only (${bytes} bytes)`, bytes < 2000, `${files} files`);

  await page.fill("#code", "abcde 12345");
  check("a code typed any way is tidied to XXXXX-XXXXX", (await page.inputValue("#code")) === "ABCDE-12345");
  await page.click("form button[type=submit]");
  await page.waitForSelector(".sheet .err:not(:empty)");
  check("a wrong code says it did not work, in plain words", /did not work/.test(await page.textContent(".sheet .err")));

  await signInWithCard(page, state.chidi.card);
  check("the card in the QR address signs Chidi in", (await page.textContent("#meBtn")).includes("Chidi"));
  check("the card's code is wiped from the address bar", !page.url().includes("card="), page.url());
  check("the top bar says DeltOS at the top left", (await page.textContent("#brandBtn")).trim() === "DeltOS");
  check("dark is the default look", (await page.getAttribute("html", "data-theme")) === "dark");
  await page.waitForTimeout(300);
  await shot(page, "02-home-dark.png");
  // the desktop keeps nothing fixed to it: apps open from the shelf, the launcher and search
  check("the desktop holds no fixed panels", !(await page.isVisible("#home")) && (await page.locator(".widget").count()) === 0);
  // the name at the top right is the person's own: no display switches there
  await page.click("#meBtn");
  const me = await page.textContent("#qs");
  check("the name menu holds the person and their account only", me.includes("Chidi") && me.includes("Sign out") && !/Dark mode|Larger text|Solid panels|Less motion|Colour-blind/.test(me), me);
  await page.keyboard.press("Escape");
  check("Notifications have their own bell in the top bar, apart from Box settings", await page.isVisible("#noteBtn"));
  await page.click("#noteBtn");
  check("and say there is nothing new for a student on a new box", (await page.textContent("#notes")).includes("Nothing new"));
  await page.keyboard.press("Escape");

  await page.click('[data-shelf="library"]');
  await page.waitForSelector(".win.front .pack");
  const packs = await page.locator(".win.front .pack").count();
  check("Library shows the three packs on the box", packs === 3, packs);
  check("Library offers a language filter when packs differ in language", (await page.locator(".win.front .chipbtn").count()) === 3);
  await shot(page, "03-library.png");

  await page.locator(".win.front .pack", { hasText: "Rivers of the World" }).click();
  let fr = await frameOf(page);
  await fr.waitForSelector("h1");
  check("the pack's own page shows in the reader frame", (await fr.textContent("h1")) === "Rivers of the World");
  check("the frame is on the person's own pack hostname", /^http:\/\/pack-\d+-g\d+-[0-9a-f]+\.deltos-packs\.lan\//.test(fr.url()), fr.url());
  const sandbox = await page.getAttribute(".win.front iframe", "sandbox");
  check("the frame's sandbox is scripts and same-origin only (no top navigation, popups or forms)", sandbox === "allow-scripts allow-same-origin", sandbox);
  await page.waitForFunction(() => document.querySelector(".win.front .tbar .ttl")?.textContent === "Rivers of the World");
  check("the window is titled with the page showing", (await titleOf(page)) === "Rivers of the World");

  await fr.click("text=The Nile");
  await page.waitForFunction(() => document.querySelector(".win.front .tool .ttl")?.textContent === "The Nile", null, { timeout: 8000 });
  check("following a link inside the pack updates the window's title", (await titleOf(page)) === "The Nile");
  await page.click('.win.front [aria-label="Contents of this page"]');
  await page.waitForSelector(".win.front .outline button");
  const secs = await page.locator(".win.front .outline button").allTextContents();
  check("Contents lists the page's sections from the box", secs.includes("Course") && secs.includes("Floods"), secs.join(","));
  await shot(page, "04-reader-contents.png");
  await page.locator(".win.front .outline button", { hasText: "Floods" }).click();
  await page.click('.win.front .tool [aria-label="Back"]');
  await page.waitForFunction(() => document.querySelector(".win.front .tool .ttl")?.textContent === "Rivers of the World", null, { timeout: 8000 });
  check("Back returns to the page before", (await titleOf(page)) === "Rivers of the World");

  // search everything: titles as you type, from every pack
  await page.keyboard.press("Control+k");
  await page.waitForSelector("#spot:not([hidden]) input");
  await page.keyboard.type("mars");
  await page.waitForSelector("#sres button:has-text('Mars')");
  await shot(page, "05-search-everything.png");
  await page.locator("#sres button .tl", { hasText: /^Mars$/ }).first().click();
  await page.waitForFunction(() => document.querySelector(".win.front .tbar .ttl")?.textContent === "Mars", null, { timeout: 8000 });
  check("a page suggested in search everything opens in a new reader", (await titleOf(page)) === "Mars");
  check("two packs open give two reader windows", (await page.locator(".win").count()) >= 3);

  await page.click('[data-shelf="search"]');
  await page.fill(".win.front .find", "river flowing ocean");
  await page.keyboard.press("Enter");
  await page.waitForSelector(".win.front .hit");
  const hits = await page.locator(".win.front .hit b").allTextContents();
  check("Search finds pages across packs, best first", hits[0] === "Rivers of the World", hits.join(","));
  await shot(page, "06-search.png");

  // window manager: snap left by keyboard, maximise, minimise into the shelf
  await page.keyboard.press("Alt+BracketLeft");
  await page.waitForTimeout(300);
  const box = await page.locator(".win.front").boundingBox();
  check("Alt [ snaps the front window to the left half", Math.abs(box.x - 8) < 2 && Math.abs(box.width - (1440 - 24) / 2) < 3, JSON.stringify(box));
  await page.click(".win.front .wc.mn");
  await page.waitForTimeout(400);
  check("minimise hides the window into the shelf", await page.locator(".win[hidden]").count() >= 1);

  // the escape page: every way out of the frame is closed
  await page.keyboard.press("Control+k");
  await page.keyboard.type("A page that");
  await page.waitForSelector("#sres button:has-text('A page that tries')");
  await page.locator("#sres button", { hasText: "A page that tries" }).first().click();
  fr = await frameOf(page);
  await fr.waitForFunction(() => /api=/.test(document.getElementById("out")?.textContent || ""), null, { timeout: 8000 });
  const out = await fr.textContent("#out");
  check("a pack cannot move the WebOS page (top navigation blocked)", out.includes("top=blocked") && page.url().startsWith(HOME), out);
  check("a pack cannot open a popup", out.includes("popup=blocked"), out);
  check("a pack cannot read the WebOS page", out.includes("parent-dom=blocked"), out);
  check("a pack cannot reach the box API", out.includes("api=blocked"), out);
  check("a pack keeps no cookie", out.includes("cookie=none") || out.includes("cookie=blocked"), out);

  // light theme from Settings, then a reload keeps it and the session
  await page.click('[data-shelf="settings"]');
  await page.locator(".win.front .choice", { hasText: "Light" }).click();
  check("Settings switch to light", (await page.getAttribute("html", "data-theme")) === "light");
  await page.locator(".win.front .wc.x").click();
  await page.reload();
  await page.waitForSelector("#meBtn .avatar");
  check("after a reload the person is still signed in and light is kept on this device", (await page.getAttribute("html", "data-theme")) === "light");
  await page.click('[data-shelf="settings"]');
  await page.waitForSelector(".win.front .choice");
  await shot(page, "07-settings-light.png");
  await page.locator(".win.front .choice", { hasText: "Dark" }).click();

  // ---------- stage 2: what the box keeps for Chidi ----------
  await page.keyboard.press("Control+k");
  await page.keyboard.type("The Amazon");
  await page.waitForSelector("#sres button:has-text('The Amazon')");
  await page.locator("#sres button .tl", { hasText: /^The Amazon$/ }).first().click();
  await page.waitForFunction(() => document.querySelector(".win.front .tool .ttl")?.textContent === "The Amazon", null, { timeout: 8000 });
  const W = ".win.front";
  check("the WebOS reports the pack opened, and the box accepts it", progress.some((e) => e.type === "pack_opened" && e.status < 300), JSON.stringify(progress));

  await page.waitForSelector(`${W} [aria-label="Bookmark this page"]:not([disabled])`);
  await page.click(`${W} [aria-label="Bookmark this page"]`);
  await page.waitForSelector(`${W} [aria-label="Remove bookmark"][aria-pressed="true"]`);
  check("the star bookmarks the page showing", true);

  await page.click(`${W} [aria-label="Add to a reading list"]`);
  await page.locator(".menu button", { hasText: "New list with this page" }).click();
  await page.fill(".ask input", "Rivers to read");
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('Made the list')");
  check("a new reading list is made with the page in it, named in the shell's own dialog", true);

  await page.click(`${W} [aria-label="Reader view: plain text, highlights and notes"]`);
  await page.waitForSelector(`${W} .readtext h1:has-text('The Amazon')`);
  check("reader view draws the page's text from the box", (await page.locator(`${W} .readtext p:has-text('more water')`).count()) === 1);
  await page.waitForFunction((w) => [...document.querySelectorAll(`${w} .readimg img`)].filter((i) => i.complete && i.naturalWidth > 0).length === 2, W, { timeout: 8000 });
  check("reader view shows the page's pictures, served by the box on its own address", (await page.locator(`${W} .noimg`).count()) === 0);
  const imgSrc = await page.locator(`${W} .readimg img[alt^='A map']`).getAttribute("src");
  const probe = await ctx.newPage();
  await probe.goto(new URL(imgSrc, HOME).href);
  await probe.waitForTimeout(500);
  check("a pack's SVG opened on its own runs no script on the WebOS's address", (await probe.title()) !== "ran");
  const notPic = await page.evaluate(async (src) => (await fetch(src.replace(/path=[^&]*/, "path=amazon.html"))).status, imgSrc);
  check("the picture route refuses anything that is not a picture", notPic === 400, notPic);
  await probe.close();
  // select a few words the way a person would, then press Highlight
  await page.locator(`${W} .readtext p:has-text('more water')`).evaluate((p) => {
    const tn = p.firstChild, s = tn.textContent.indexOf("more water"), r = document.createRange();
    r.setStart(tn, s); r.setEnd(tn, s + "more water than any other river".length);
    getSelection().removeAllRanges(); getSelection().addRange(r);
  });
  await page.waitForSelector(`${W} .markbtn:not([hidden])`);
  await page.click(`${W} .markbtn`);
  await page.waitForSelector(`${W} .readtext mark:has-text('more water than any other river')`);
  check("selected words become a highlight, kept by the box", true);
  await page.click(`${W} .readtext mark`);
  await page.locator(`${W} .notepop button`, { hasText: "Add a note" }).click();
  await page.fill(".ask textarea", "Check this against the Nile.");
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(`${W} .readtext mark[data-note="1"]`);
  check("a note is added to the highlight", true);
  await shot(page, "13-reader-view-highlight.png");

  await page.click(`${W} [aria-label="Save as a file"]`);
  await page.locator(".menu button", { hasText: "A web page (HTML)" }).click();
  const ready = page.locator(".toast:has-text('Your file is ready')");
  await ready.waitFor({ timeout: 15000 });
  const [dl] = await Promise.all([page.waitForEvent("download"), ready.locator("button", { hasText: "Download" }).click()]);
  const file = fs.readFileSync(await dl.path(), "utf8");
  check("the page is saved as a file with the pack's licence written in", file.includes("The Amazon") && /Licen[cs]e/.test(file), dl.suggestedFilename());

  await page.click('[data-shelf="saved"]');
  await page.waitForSelector(`${W} .saved .row`);
  check("Saved lists the bookmark", (await page.locator(`${W} .saved .row b`).allTextContents()).includes("The Amazon"));
  await page.locator(`${W} .side button`, { hasText: "Highlights and notes" }).click();
  await page.waitForSelector(`${W} .hl blockquote`);
  check("Saved lists the highlight with its note", (await page.textContent(`${W} .hl`)).includes("Check this against the Nile."));
  await shot(page, "14-saved-highlights.png");
  await page.locator(`${W} .side button`, { hasText: "Reading lists" }).click();
  await page.locator(`${W} .saved .row`, { hasText: "Rivers to read" }).click();
  await page.waitForSelector(`${W} .saved .row.item`);
  check("the reading list holds the page", (await page.textContent(`${W} .saved .row.item`)).includes("The Amazon"));
  await page.locator(`${W} .side button`, { hasText: "History" }).click();
  await page.waitForSelector(`${W} .saved .day`);
  const read = await page.locator(`${W} .saved .row b`).allTextContents();
  check("History lists the pages read, newest first", read[0] === "The Amazon" && read.includes("The Nile"), read.join(","));
  const [all] = await Promise.all([page.waitForEvent("download"), page.click(`${W} .takeaway`)]);
  const mine = JSON.parse(fs.readFileSync(await all.path(), "utf8"));
  check("everything kept can be downloaded as one file", JSON.stringify(mine).includes("Check this against the Nile."));

  // closing a reader reports the pack closed
  await page.keyboard.press("Control+k");
  await page.keyboard.type("The Amazon");
  await page.waitForSelector("#sres button:has-text('The Amazon')");
  await page.locator("#sres button .tl", { hasText: /^The Amazon$/ }).first().click();
  await page.waitForFunction(() => document.querySelector(".win.front .tool .ttl")?.textContent === "The Amazon", null, { timeout: 8000 });
  const closed = page.waitForResponse((r) => r.url().endsWith("/api/v1/progress-events") && r.request().postDataJSON()?.event_type === "pack_closed");
  await page.click(`${W} .wc.x`);
  check("closing a reader reports the pack closed, and the box accepts it", (await closed).status() < 300);

  // add-ons: listed for those who may open them, opened in a new tab at their
  // own address through a one-time code (docs/addon-platform.md §9)
  await page.click("#launchBtn");
  await page.waitForSelector("#launcher:not([hidden]) .app");
  const groups = await page.locator("#launcher h3").allTextContents();
  const tiles = await page.locator("#launcher .app").allTextContents();
  check("the launcher lists the add-ons this person may open, under Add-ons", groups.includes("Add-ons") && tiles.includes("Class notes"), groups.join(",") + " / " + tiles.join(","));
  check("an add-on for staff over the secure connection is not listed for a student", !tiles.includes("Staff vault"));
  await shot(page, "41-launcher-addons.png");
  const [tab] = await Promise.all([ctx.waitForEvent("page"), page.locator("#launcher .app", { hasText: "Class notes" }).click()]);
  await tab.waitForSelector("#who");
  check("the add-on opens in a new tab at its own address, the code gone from it", tab.url() === "http://notes.deltos.lan/", tab.url());
  check("the add-on is told who opened it, by the box", (await tab.textContent("#who")) === "Signed in as Chidi", await tab.textContent("#who"));
  check("and what they may do in it, and that this is plain HTTP", (await tab.textContent("#perms")) === "progress.view.self" && (await tab.textContent("#secure")) === "0" && (await tab.textContent("#proto")) === "http");
  await tab.reload();
  check("the box's door cookie never reaches the add-on; its own cookie does", (await tab.textContent("#cookies")) === "own=1", await tab.textContent("#cookies"));
  const addonUrl = tab.url() + "page-2";
  await tab.goto(addonUrl);
  check("every page of the add-on opens while signed in", (await tab.textContent("#path")) === "/page-2");
  await shot(tab, "42-addon-open.png");
  await tab.close();

  // the bell asks the add-ons that take part what is new for this person,
  // and opens the add-on at the place an item names (docs/messages.md §2.3)
  fs.writeFileSync(path.join(DIR, "addon-news"), "");
  await page.click("#noteBtn");
  await page.waitForSelector("#notes h3:has-text('Class notes')");
  const appNews = await page.textContent("#notes");
  check("the bell shows what is new in an add-on, as the add-on said it", appNews.includes("Class notes: 2 new") && appNews.includes("Bring your notes on rivers") && appNews.includes("Trip forms by Friday"), appNews);
  check("and counts it on the bell", (await page.getAttribute("#noteBtn", "aria-label")).includes("2"), await page.getAttribute("#noteBtn", "aria-label"));
  await shot(page, "43-bell-addon.png");
  const [news] = await Promise.all([ctx.waitForEvent("page"), page.locator("#notes .row", { hasText: "Bring your notes" }).click()]);
  await news.waitForSelector("#who");
  check("an item opens the add-on in a new tab at the place it names", news.url() === "http://notes.deltos.lan/#/c/7", news.url());
  await news.close();
  fs.unlinkSync(path.join(DIR, "addon-news"));

  // sign out shuts this person's pack addresses in this browser
  const packUrl = fr.url();
  await page.click("#brandBtn");
  await page.locator("#brandmenu button", { hasText: "Sign out" }).click();
  await page.waitForSelector(".sheet");
  check("after signing out, a remembered device waits to be asked instead of signing straight back in", await page.isVisible("text=Sign in again on this device"));
  const p2 = await ctx.newPage();
  const r = await p2.goto(packUrl);
  check("after signing out, the pack address of that session is refused", r.status() === 404, r.status());
  const ra = await p2.goto(addonUrl);
  check("and the add-on's door is shut: the box's own page, not the add-on", ra.status() === 403 && (await p2.textContent("body")).includes("signed out"), ra.status());
  await p2.close();
  await page.click("text=Sign in again on this device");
  await page.waitForSelector("#meBtn .avatar");
  check("the remembered device signs the same person in again without the card", (await page.textContent("#meBtn")).includes("Chidi"));
  done();
  await ctx.close();
});

// ---------- phone ----------
await step("phone", async () => {
  const ctx = await browser.newContext({ ...devices["Pixel 7"] });
  const page = await ctx.newPage();
  const done = watch(page, "phone");
  await signInWithCard(page, state.aiko.card);
  check("on a phone the shelf becomes a tab bar", (await page.getAttribute("html", "data-mode")) === "phone" && await page.isVisible("#tabs"));
  await shot(page, "08-phone-home.png");
  await page.click('#tabs [data-tab="apps"]');
  await page.waitForSelector("#launcher:not([hidden]) .app");
  await shot(page, "09-phone-apps.png");
  await page.locator("#launcher .app", { hasText: "Library" }).click();
  await page.waitForSelector(".win.front .pack");
  const vw = await page.locator(".win.front").evaluate((el) => parseFloat(el.style.width));
  check("an app fills the phone's screen", Math.abs(vw - page.viewportSize().width) < 2, vw);
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth > innerWidth);
  check("nothing scrolls sideways at phone width", !overflow);
  await page.locator(".win.front .pack", { hasText: "Les volcans" }).click();
  const fr = await frameOf(page);
  await fr.waitForSelector("h1");
  check("a French pack opens on the phone", (await fr.textContent("h1")) === "Les volcans");
  await page.waitForTimeout(400);
  await shot(page, "10-phone-reader.png");
  await page.click(".win.front .pback");
  check("one app at a time: the back button returns home", (await page.locator(".win:not([hidden])").count()) === 0);
  done();
  await ctx.close();
});

// ---------- a teacher: plain HTTP refuses the password before it is typed; HTTPS signs in ----------
await step("teacher", async () => {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, ignoreHTTPSErrors: true });
  const page = await ctx.newPage();
  const done = watch(page, "teacher");
  current = page;
  await page.goto(HOME);
  await page.click("text=Sign in with a password instead");
  await page.fill("#who", state.teacher.name);
  await page.click("form button[type=submit]");
  await page.waitForSelector("text=Use the secure connection");
  check("over plain HTTP a teacher is sent to the secure connection before a password box appears", !(await page.isVisible("#pw")));
  await shot(page, "11-teacher-plain-http.png");
  await page.goto("https://home.deltos.lan/");
  await page.click("text=Sign in with a password instead");
  await page.fill("#who", state.teacher.name);
  await page.click("form button[type=submit]");
  await page.waitForSelector("#pw");
  await page.fill("#pw", state.teacher.password);
  await page.click("form button[type=submit]");
  await page.waitForSelector("#meBtn .avatar");
  check("over HTTPS the teacher signs in, and the top bar shows the secure connection", (await page.textContent("#connChip")).includes("Secure"));
  await page.click("#brandBtn");
  check("a teacher is not offered Box settings", (await page.locator("#brandmenu button", { hasText: "Box settings" }).count()) === 0);
  check("and the top bar marks nothing for a teacher to do about the box", !(await page.isVisible("#noteCount")));
  await page.locator("#brandmenu button", { hasText: "About this box" }).click();
  await page.waitForSelector(".win.front .kv");
  await page.waitForTimeout(300);
  await shot(page, "12-teacher-about-secure.png");
  check("About shows the box certificate's fingerprint", /[0-9A-F]{2}(:[0-9A-F]{2}){31}/.test(await page.textContent(".win.front")));
  // stage 25: where the reading comes from, and the software's licences
  const credits = await page.textContent(".win.front .credits");
  check("About credits each pack with its licence and attribution", credits.includes("Licence: CC0-1.0") && credits.includes("Credit: DeltOS test pages"), credits.slice(0, 300));
  await page.locator(".win.front button", { hasText: "Show the licences" }).click();
  await page.waitForSelector(".win.front .notices input[type=search]");
  const partsText = await page.textContent(".win.front .notices");
  const parts = Number((/(\d+) open-source parts/.exec(partsText) || [])[1] || 0);
  check("About lists DeltOS's licence and the open-source parts built into the box", partsText.includes("DeltOS") && parts > 100, `${parts}`);
  await page.fill(".win.front .notices input[type=search]", "zstd");
  await page.waitForFunction(() => [...document.querySelectorAll(".win.front .notices .rows details")].every((d) => d.textContent.includes("zstd")));
  const z = page.locator(".win.front .notices .rows details").first();
  await z.locator("summary").click();
  await page.waitForSelector(".win.front .notices .rows details[open] pre.licence");
  const zText = await z.textContent();
  check("a part's own licence file is shown word for word when opened", /zstd/.test(zText) && /Copyright|Permission|BSD|MIT/.test(zText), zText.slice(0, 200));
  await shot(page, "41-about-licences.png");

  // ---------- stage 3: Classroom ----------
  const W = ".win.front";
  await page.keyboard.press("Control+k");
  await page.keyboard.type("The Nile");
  await page.waitForSelector("#sres button:has-text('The Nile')");
  await page.locator("#sres button .tl", { hasText: /^The Nile$/ }).first().click();
  await page.waitForFunction(() => document.querySelector(".win.front .tool .ttl")?.textContent === "The Nile", null, { timeout: 8000 });
  await page.click(`${W} [aria-label="Add to a reading list"]`);
  await page.locator(".menu button", { hasText: "New list with this page" }).click();
  await page.fill(".ask input", "Week 1 rivers");
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('Made the list')");

  await page.click('[data-shelf="classroom"]');
  await page.waitForSelector(`${W} .saved .head h2:has-text('Lists for the class')`);
  await page.locator(`${W} button`, { hasText: "Give a list to the class" }).click();
  await page.locator(".menu button", { hasText: "Week 1 rivers" }).click();
  await page.waitForSelector(`${W} .hl h3:has-text('Week 1 rivers')`);
  check("a teacher gives the class a copy of their reading list", true);
  await page.locator(`${W} .hl button`, { hasText: "Who has read it" }).click();
  await page.waitForSelector(`${W} .meter`);
  const prog = await page.textContent(`${W} .saved`);
  check("the class's progress shows who opened the list's page, and who has not yet", prog.includes("Opened by 1 of 2: Chidi") && prog.includes("Not opened yet: Aiko"), prog.slice(0, 300));
  await shot(page, "15-classroom-progress.png");

  await page.locator(`${W} .side button`, { hasText: "Students" }).click();
  await page.waitForSelector(`${W} .row.item:has-text('Aiko')`);
  check("Students lists the class with each card's expiry", (await page.textContent(`${W} .row.item:has-text('Aiko')`)).includes("Card valid until"));
  await page.locator(`${W} .row.item:has-text('Aiko') button`, { hasText: "New card" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".printcard .pc-code");
  const code = (await page.textContent(".printcard .pc-code")).trim();
  check("a new sign-in card shows the student's name, a QR code and the code", /^[0-9A-Z]{5}-[0-9A-Z]{5}$/.test(code) && (await page.textContent(".printcard .pc-name")) === "Aiko", code);
  await shot(page, "16-sign-in-card.png");
  const qrPng = path.join(DIR, "card-qr.png");
  await page.locator(".printcard .pc-qr svg").screenshot({ path: qrPng });
  let signInUrl = HOME + "#card=" + code;
  const decoded = decodeQr(qrPng);
  if (decoded == null) console.error("# SKIPPED (no QR reader: pip install zxing-cpp for the python in $QR_PYTHON, or set DELTOS_REQUIRE_QR=1 to fail)");
  else {
    check("the card's QR code, read by an independent reader, is the box's sign-in link with the code", decoded.replace(/-/g, "").includes("#card=" + code.replace(/-/g, "")), decoded);
    signInUrl = decoded.replace(/^https:/, "http:");
  }
  await page.locator(".cardsheet button", { hasText: "Done" }).click();

  // the student on a new phone: the card signs them in, the class list is there
  const sctx = await browser.newContext({ ...devices["Pixel 7"] });
  const sp = await sctx.newPage();
  const sdone = watch(sp, "student");
  await sp.goto(signInUrl);
  await sp.waitForSelector("#meBtn .avatar", { timeout: 15000 });
  check("the new card signs the student in", (await sp.textContent("#meBtn")).includes("Aiko"));
  await sp.click('#tabs [data-tab="apps"]');
  await sp.locator("#launcher .app", { hasText: "Classroom" }).first().click();
  await sp.waitForSelector(`${W} .hl h3:has-text('Week 1 rivers')`);
  check("the student sees the list given to their class", (await sp.locator(`${W} .tick`).count()) === 0);
  await sp.locator(`${W} .row.item`, { hasText: "The Nile" }).locator("button.open").click();
  const sfr = await (await sp.waitForSelector(`${W} iframe`)).contentFrame();
  await sfr.waitForSelector("h1:has-text('The Nile')");
  await sp.click(`${W} .pback`);
  await sp.click('#tabs [data-tab="apps"]');
  await sp.locator("#launcher .app", { hasText: "Classroom" }).first().click();
  await sp.waitForSelector(`${W} .tick`);
  check("a page the student opened is ticked on their class list", true);
  sdone();
  await sctx.close();

  await page.locator(`${W} .side button`, { hasText: "Lists for the class" }).click();
  await page.locator(`${W} .hl button`, { hasText: "Who has read it" }).click();
  await page.waitForSelector(`${W} .meter`);
  check("the teacher sees the student's opening at once", (await page.textContent(`${W} .saved`)).includes("Opened by 2 of 2"));
  done();
  await ctx.close();
});

// ---------- stage 4: the admin looks after the box, over HTTPS only ----------
await step("admin", async () => {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, ignoreHTTPSErrors: true });
  const page = await ctx.newPage();
  const done = watch(page, "admin");
  current = page;
  const W = ".win.front";
  await page.goto("https://home.deltos.lan/");
  await page.click("text=Sign in with a password instead");
  await page.fill("#who", state.admin.name);
  await page.click("form button[type=submit]");
  await page.waitForSelector("#pw");
  await page.fill("#pw", state.admin.password);
  await page.click("form button[type=submit]");
  await page.waitForSelector("#meBtn .avatar");
  // an add-on only for admins over the secure connection opens over HTTPS
  await page.click("#launchBtn");
  await page.waitForSelector("#launcher:not([hidden]) .app");
  const [vault] = await Promise.all([ctx.waitForEvent("page"), page.locator("#launcher .app", { hasText: "Staff vault" }).click()]);
  await vault.waitForSelector("#who");
  check("an admin opens a secure-only add-on at its own HTTPS address, told it is secure",
    vault.url() === "https://vault.deltos.lan/" && (await vault.textContent("#secure")) === "1" && (await vault.textContent("#proto")) === "https", vault.url());
  await vault.close();
  await page.click("#brandBtn");
  await page.locator("#brandmenu button", { hasText: "Box settings" }).click();
  // a new box opens on the set-up guide while the admin still has the printed password
  await page.waitForSelector(`${W} .wizsteps`, { timeout: 15000 });
  const g1 = await page.textContent(`${W} .saved`);
  check("on a new box, Box settings opens on the set-up guide, step 1 of its steps", g1.includes("Welcome to your DeltOS box") && /Step 1 of \d/.test(g1), g1.slice(0, 300));
  await shot(page, "35-admin-guide.png");
  await page.locator(`${W} .wiznav button`, { hasText: "Next" }).click();
  await page.waitForSelector(`${W} h3:text-is('Name this box')`);
  await page.locator(`${W} button`, { hasText: "Choose a name" }).click();
  await page.locator(".formsheet input").first().fill("Room 1 box");
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} h3:text-is("Set the box's Wi-Fi")`);
  check("naming the box in the guide moves on to the Wi-Fi step", true);
  await page.locator(`${W} .wiznav button`, { hasText: "Skip for now" }).click();
  await page.waitForSelector(`${W} h3:text-is('Trust the box on this device')`);
  const certDone = await page.textContent(`${W} .saved`);
  check("a step the box can already tell is done says so (this device reaches the secure address)", certDone.includes("Done."));
  await page.locator(`${W} .wizsteps li:last-child button`).click();
  await page.waitForSelector(`${W} h3:text-is('Your box is ready')`);
  const ready = await page.textContent(`${W} .saved`);
  check("the guide ends on what the box can do now and how many steps are left for later", ready.includes("steps are left for later") && ready.includes("packs to read"), ready.slice(0, 300));
  await page.locator(`${W} .side button`, { hasText: "Overview" }).click();
  await page.waitForSelector(`${W} .stats`);
  await page.waitForTimeout(300);
  const ov = await page.textContent(`${W} .saved`);
  check("Box settings opens on an overview: working, packs, last backup never, and what needs the admin", ov.includes("Everything is working") && ov.includes("Never") && ov.includes("This box has never been backed up"), ov.slice(0, 400));
  check("a new box's overview counts what is left to set up: the given password, Wi-Fi, a second admin and a backup still to do", ov.includes("Finish setting up, 2 of 6 done") && (await page.locator(`${W} .row.setup b`).count()) === 4, ov.slice(0, 400));
  await shot(page, "17-admin-overview.png");
  // the same needs, marked in the top bar wherever the admin is (stage 31)
  const needRows = () => page.locator(`${W} section.card2:has(h3:text-is('Needs you')) .lico.warn`).count();
  const mark = async () => {
    await page.click("#noteBtn");
    const n = await page.locator("#notes .row.need").count();
    await page.keyboard.press("Escape");
    return n;
  };
  const n1 = await needRows();
  await page.waitForFunction(() => !document.querySelector("#noteCount").hidden);
  check("Notifications list what needs the admin, the same as the Overview's Needs you, and the bell counts them", n1 > 0 && (await mark()) === n1 && (await page.getAttribute("#noteBtn", "aria-label")).startsWith("Notifications: "), `${n1} vs ${await mark()}`);

  // a change the box wants the password for: answer the prompt if it comes
  let asked = 0;
  async function confirmIfAsked(until) {
    const first = await Promise.race([
      page.waitForSelector(".ask input[type=password]", { timeout: 60000 }).then(() => "ask"),
      page.waitForSelector(until, { timeout: 60000 }).then(() => "done"),
    ]);
    if (first === "ask") {
      asked++;
      await page.fill(".ask input[type=password]", state.admin.password);
      await page.click(".ask button[type=submit]");
      await page.waitForSelector(until, { timeout: 60000 });
    }
  }

  await page.locator(`${W} .side button`, { hasText: "Packs" }).click();
  await page.waitForSelector(`${W} .row.item`);
  const lib = await page.textContent(`${W} .saved`);
  check("Packs lists the packs on the box, and a pack on the drive that is not signed cannot be installed", (await page.locator(`${W} .row.item`).count()) >= 3 && lib.includes("Cannot install") && lib.includes("not signed"), lib.slice(0, 400));
  check("a file named like a pack that is not one is shown as not a pack", lib.includes("Not a pack"), lib.slice(0, 400));
  // Trusted publisher: the converter app's public key, pasted, then the password again
  check("a box with no publisher key says it installs no packs yet", lib.includes("trusts no publisher"), lib.slice(0, 400));
  const keyBytes = Buffer.concat([Buffer.from("Ed"), Buffer.from([1, 2, 3, 4, 5, 6, 7, 8]), Buffer.alloc(32, 7)]);
  const keyId = "0807060504030201";
  await page.locator(`${W} button`, { hasText: "Trust a publisher" }).click();
  await page.fill(".ask textarea", `untrusted comment: minisign public key ${keyId}\n${keyBytes.toString("base64")}\n`);
  await page.click(".ask button[type=submit]");
  await page.fill(".ask input[type=password]", state.admin.password);
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(`.toast:has-text('now trusts publisher key ${keyId}')`, { timeout: 15000 });
  await page.waitForSelector(`${W} .card2:has-text('Trusted publisher') dd:text-is('${keyId}')`);
  check("the admin pastes a publisher key, gives the password again, and the box shows the key it now trusts", true);
  await shot(page, "18-admin-packs.png");

  await page.locator(`${W} .side button`, { hasText: "Backups" }).click();
  await page.waitForSelector(`${W} .card2:has-text('usb-stick')`);
  await page.locator(`${W} .head button`, { hasText: "Back up now" }).click();
  const pass = "river-lantern-42";
  await page.locator(".formsheet input[type=password]").nth(0).fill(pass);
  await page.locator(".formsheet input[type=password]").nth(1).fill("not-the-same-1");
  await page.click(".formsheet button[type=submit]");
  check("two different passphrases are caught before anything is sent", (await page.textContent(".formsheet .err")).includes("not the same"));
  await page.locator(".formsheet input[type=password]").nth(1).fill(pass);
  await page.click(".formsheet button[type=submit]");
  await confirmIfAsked(`${W} .card2:has-text('Backup made')`);
  const file = (await page.textContent(`${W} .card2:has-text('Backup made') dd.mono`)).trim();
  check("a backup is made to the plugged-in drive and its file is named", /^deltos-backup-[\w-]+\.age$/.test(file), file);
  await shot(page, "19-admin-backup.png");
  // the box notes when it was backed up (box-backup §7), for the Overview
  // and paired boxes however long ago, never the drive or the file
  const st = await page.evaluate(async () => (await fetch("/api/v1/status")).json());
  check("the box notes when it was last backed up, the time only", st.last_backup && Math.abs(st.last_backup.at - Date.now() / 1000) < 120 && !JSON.stringify(st.last_backup).includes("usb"), JSON.stringify(st.last_backup));

  check("the new backup is listed on its drive, ready to restore", (await page.textContent(`${W} .card2:has-text('Restore from a backup')`)).includes(file));
  await page.locator(`${W} button`, { hasText: "Restore from a backup" }).click();
  check("restoring offers the backups found on the drives, newest first", (await page.locator(".formsheet select option").first().textContent()).includes("usb-stick"));
  await page.locator(".formsheet input[type=password]").fill(pass);
  await page.click(".formsheet button[type=submit]");
  await confirmIfAsked(`${W} .card2:has-text('What restoring would bring back')`);
  const rv = await page.textContent(`${W} .card2:has-text('What restoring would bring back')`);
  check("restoring first opens the backup and shows what it would bring back, changing nothing yet", rv.includes(file) && (await page.locator(`${W} button.dangerfill`, { hasText: "Restore" }).count()) === 1, rv.slice(0, 400));
  await shot(page, "20-admin-restore-review.png");

  await page.locator(`${W} .side button`, { hasText: "People" }).click();
  await page.waitForSelector(`${W} .card2:has-text('Class 5a')`);
  const ppl = await page.textContent(`${W} .saved`);
  check("People lists everyone on the box by class, with roles, and no guest", ppl.includes("Ms Okafor") && ppl.includes("Chidi") && ppl.includes("Aiko") && ppl.includes("Teacher") && (await page.locator(`${W} .row.item`).count()) === 4, ppl.slice(0, 400));
  await page.locator(`${W} .head button`, { hasText: "Add a person" }).click();
  await page.locator(".formsheet input").nth(0).fill("Bola");
  await page.click(".formsheet button[type=submit]");
  check("a student needs a class before anything is sent", (await page.textContent(".formsheet .err")).includes("need a class"));
  await page.locator(".formsheet input").nth(1).fill("5a");
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .row.item:has-text('Bola')`);
  await page.locator(`${W} .row.item:has-text('Bola') button`, { hasText: "New card" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".printcard .pc-code");
  check("the admin adds a student to a class and makes their sign-in card", (await page.textContent(".printcard .pc-name")) === "Bola");
  await shot(page, "23-admin-people.png");
  await page.locator(".cardsheet button", { hasText: "Done" }).click();

  // the role editor: a new role, given to a person, changed, and a person removed
  await page.locator(`${W} .side button`, { hasText: "Roles" }).click();
  await page.waitForSelector(`${W} .row.item:has-text('Teacher')`);
  const rl = await page.textContent(`${W} .saved`);
  check("Roles lists the four built-in roles, Admin able to do everything", ["Admin", "Teacher", "Student", "Guest"].every((r) => rl.includes(r)) && rl.includes("Everything") && (await page.locator(`${W} .row.item:has-text('Admin') button`, { hasText: "Change" }).count()) === 0, rl.slice(0, 400));
  await page.locator(`${W} .head button`, { hasText: "New role" }).click();
  await page.locator(".formsheet input").nth(0).fill("Librarian");
  await page.click(".formsheet button[type=submit]");
  check("a role's name is checked before anything is sent", (await page.textContent(".formsheet .err")).includes("small letters"));
  await page.locator(".formsheet input").nth(0).fill("librarian");
  await page.locator(".formsheet label:has-text('Add and remove packs') input").check();
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .row.item:has-text('librarian')`);
  check("the admin makes a librarian role that may add and remove packs", (await page.textContent(`${W} .row.item:has-text('librarian')`)).includes("Add and remove packs"));
  await shot(page, "24-admin-roles.png");
  await page.locator(`${W} .side button`, { hasText: "People" }).click();
  await page.locator(`${W} .row.item:has-text('Bola') button`, { hasText: "Change" }).click();
  await page.locator(".formsheet label:has-text('librarian') input").check();
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .row.item:has-text('Bola'):has-text('librarian')`);
  check("the admin gives a student the new role as well, and People shows it", (await page.textContent(`${W} .row.item:has-text('Bola')`)).includes("Student"));
  await page.locator(`${W} .side button`, { hasText: "Roles" }).click();
  await page.waitForSelector(`${W} .row.item:has-text('librarian'):has-text('1 person has it')`);
  await page.locator(`${W} .row.item:has-text('librarian') button`, { hasText: "Delete" }).click();
  await page.waitForSelector(".toast:has-text('Give them another first')");
  check("a role someone has cannot be deleted", (await page.locator(`${W} .row.item:has-text('librarian')`).count()) === 1);
  await page.locator(`${W} .side button`, { hasText: "People" }).click();
  await page.locator(`${W} .row.item:has-text('Bola') button`, { hasText: "Remove" }).click();
  const askedRm = asked;
  await page.click(".ask button[type=submit]");
  await confirmIfAsked(".toast:has-text('Bola was removed')");
  await page.waitForSelector(`${W} .card2:has-text('Class 5a')`);
  check("removing a person asks the admin's password again, then they are gone", asked === askedRm + 1 && (await page.locator(`${W} .row.item:has-text('Bola')`).count()) === 0);
  check("the admin cannot remove themself", (await page.locator(`${W} .row.item:has(b:text-is('Ms Reyes')) button`, { hasText: "Remove" }).count()) === 0);
  await page.locator(`${W} .side button`, { hasText: "Roles" }).click();
  await page.locator(`${W} .row.item:has-text('librarian') button`, { hasText: "Delete" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('librarian was deleted')");
  check("once no one has it, the role is deleted", (await page.locator(`${W} .row.item:has-text('librarian')`).count()) === 0);

  // Guest access: off by default; on, the admin chooses which packs guests read
  await page.locator(`${W} .side button`, { hasText: "People" }).click();
  await page.waitForSelector(`${W} .card2:has-text('Guest access')`);
  check("Guest access is off on a new box", (await page.textContent(`${W} .card2:has-text('Guest access')`)).includes("Off."));
  await page.locator(`${W} .card2:has-text('Guest access') button`, { hasText: "Allow Guest access" }).click();
  await page.waitForSelector(".toast:has-text('Guest access is on')");
  await page.waitForSelector(`${W} .card2:has-text('Guest access') button:has-text('Stop Guest access')`);
  check("the admin allows Guest access", (await page.textContent(`${W} .card2:has-text('Guest access')`)).includes("On."));
  await page.locator(`${W} .card2:has-text('Guest access') button`, { hasText: "Make a Guest card" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".printcard .pc-code");
  const gcode = (await page.textContent(".printcard .pc-code")).trim();
  check("the admin makes a Guest card for visitors' phones, with no class on it", (await page.textContent(".printcard .pc-name")) === "Guest" && (await page.locator(".printcard .pc-class").count()) === 0 && (await page.textContent(".cardsheet")).includes("reads as Guest") && /^[A-Z0-9]{5}-[A-Z0-9]{5}$/.test(gcode), gcode);
  await shot(page, "40-admin-guest-card.png");
  await page.locator(".cardsheet .acts .primary").click();
  await page.locator(`${W} .side button`, { hasText: "Packs" }).click();
  const first = page.locator(`${W} .row.item:has(button:has-text('guests'))`).first();
  await first.waitFor();
  const before = await first.locator("button", { hasText: "guests" }).textContent();
  const pname = (await first.locator("b").first().textContent()).trim();
  await first.locator("button", { hasText: "guests" }).click();
  await page.waitForSelector(`.toast:has-text('${pname}')`);
  const rowAfter = page.locator(`${W} .row.item:has(b:text-is('${pname}'))`);
  await page.waitForFunction(([sel, b]) => { const x = document.querySelector(sel); return x && !x.textContent.includes(b); }, [`${W} .saved`, before.trim()]).catch(() => {});
  const after = await rowAfter.locator("button", { hasText: "guests" }).textContent();
  check("the admin opens or closes a pack to guests, and the button turns round", before.trim() !== after.trim() && /Let guests read|Hide from guests/.test(after), `${before} -> ${after}`);
  await rowAfter.locator("button", { hasText: "guests" }).click();
  await page.waitForFunction(([sel, b]) => [...document.querySelectorAll(sel)].some((x) => x.textContent.trim() === b), [`${W} .row.item button`, before.trim()]);
  await shot(page, "25-admin-guest.png");
  await page.locator(`${W} .side button`, { hasText: "People" }).click();
  await page.locator(`${W} .card2:has-text('Guest access') button`, { hasText: "Stop Guest access" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('Guest access is off')");
  check("stopping Guest access asks first, then it is off", (await page.textContent(`${W} .card2:has-text('Guest access')`)).includes("Off."));

  // Health and services: what systemd says (a stand-in in this rig), log, restart
  await page.locator(`${W} .side button`, { hasText: "Health and services" }).click();
  await page.waitForSelector(`${W} .svc`);
  const svcText = await page.textContent(`${W} .saved`);
  check("Health and services lists the five base services, one stopped after a problem", (await page.locator(`${W} .svc`).count()) === 5 && svcText.includes("Stopped after a problem") && svcText.includes("Working") && svcText.includes("Memory"), svcText.slice(0, 500));
  check("a service systemd's watchdog stopped says it stopped answering (Track E §23.5)", svcText.includes("it stopped answering"), svcText.slice(0, 500));
  const hot = page.locator(`${W} .svc:has-text('Stopped after a problem')`);
  await hot.locator("button", { hasText: "Log" }).click();
  await hot.locator("pre.svclog:not([hidden])").waitFor();
  check("a service's recent log lines open under it", (await hot.locator("pre.svclog").textContent()).includes("ready"));
  await hot.locator("button", { hasText: "Restart" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('restarted')", { timeout: 60000 });
  await page.waitForFunction((sel) => !document.querySelector(sel)?.textContent.includes("Stopped after a problem"), `${W} .saved`);
  check("restarting it asks first, runs as a job, and it is working again", (await page.textContent(`${W} .saved`)).includes("restarted once"));
  await shot(page, "26-admin-services.png");
  await page.locator(`${W} .side button`, { hasText: "Overview" }).click();
  await page.waitForSelector(`${W} .card2:has-text('Needs you')`);
  const needText = await page.textContent(`${W} .card2:has-text('Needs you')`);
  check("the Overview tells the admin a service restarted on its own, before the box gives up on it", /restarted on its own once/.test(needText), needText.slice(0, 400));
  // a damaged network registry (deltos-net-render refuses it) is named there too
  const netReg = path.join(DIR, "sh/net/registry.sqlite");
  const goodReg = fs.readFileSync(netReg);
  fs.writeFileSync(netReg, Buffer.alloc(8192, 120));
  await page.locator(`${W} .side button`, { hasText: "Health and services" }).click();
  await page.waitForSelector(`${W} .svc`);
  await page.locator(`${W} .side button`, { hasText: "Overview" }).click();
  await page.waitForSelector(`${W} .card2:has-text('network settings are damaged')`, { timeout: 15000 }).catch(() => {});
  const needNet = await page.textContent(`${W} .card2:has-text('Needs you')`);
  fs.writeFileSync(netReg, goodReg);
  check("the Overview says the network settings are damaged, with the backup to restore", /network settings are damaged/.test(needNet), needNet.slice(0, 400));
  // the box's health over time (deltos-healthd, docs/box-health.md)
  const day = page.locator(`${W} .card2:has-text('The last 24 hours')`);
  await day.locator("svg.spark").first().waitFor();
  const dayText = await day.textContent();
  check("the Overview shows the last 24 hours of the processor and memory as lines, now and highest",
    /Processor/.test(dayText) && /Memory/.test(dayText) && /now, highest/.test(dayText) && (await day.locator("svg.spark").count()) >= 2, dayText.slice(0, 300));
  await page.locator(`${W} .side button`, { hasText: "Health and services" }).click();
  const week = page.locator(`${W} .card2:has-text('The last 7 days')`);
  await week.waitFor();
  const weekText = await week.textContent();
  check("Health and services lists what a service did this week: restarted, then working again",
    /is working again/.test(weekText) && /restarted/.test(weekText), weekText.slice(0, 400));

  // Sign-in and security: secure sign-ins open now, one admin warned, sign one out
  await page.locator(`${W} .side button`, { hasText: "Sign-in and security" }).click();
  await page.waitForSelector(`${W} .card2:has-text('secure sign-in')`);
  const secText = await page.textContent(`${W} .saved`);
  check("Sign-in and security warns while the box has one admin, and shows how long sign-ins last", secText.includes("only one admin") && secText.includes("30 minutes unused, 12 hours at most") && secText.includes("fingerprint"), secText.slice(0, 600));
  check("the admin's own sign-in is marked and cannot be signed out from here", (await page.locator(`${W} .row.item:has(.tag:text-is('This device')) button`, { hasText: "Sign out" }).count()) === 0);
  const tRows = page.locator(`${W} .row.item:has(b:has-text('${state.teacher.name}'))`);
  const tBefore = await tRows.count();
  await tRows.first().locator("button", { hasText: "Sign out" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(`.toast:has-text('${state.teacher.name} is signed out')`);
  await page.waitForFunction(([sel, name, n]) => [...document.querySelectorAll(sel)].filter((b) => b.textContent.toLowerCase().includes(name.toLowerCase())).length === n, [`${W} .row.item b`, state.teacher.name, tBefore - 1]);
  check("the admin signs a teacher out on one device", tBefore >= 1 && (await tRows.count()) === tBefore - 1, `${tBefore}`);
  await shot(page, "27-admin-security.png");

  // About: what the box measured about itself, in plain words
  await page.locator(`${W} .side button`, { hasText: "About" }).click();
  await page.waitForSelector(`${W} .card2:has-text('What this box measured')`);
  const capText = await page.textContent(`${W} .card2:has-text('What this box measured')`);
  check("About shows what the box measured: profile, memory, processor, Wi-Fi", ["A classroom", "4 GB", "ARM (64-bit)", "Can make its own Wi-Fi", "Keeps time when off"].every((x) => capText.includes(x)), capText.slice(0, 400));
  await shot(page, "28-admin-about.png");

  // Storage: what uses the space; drives opened read-only, NTFS refused by name, eject
  await page.locator(`${W} .side button`, { hasText: "Storage" }).click();
  await page.waitForSelector(`${W} .row.item:has-text('CLASS USB')`);
  const stoText = await page.textContent(`${W} .saved`);
  check("Storage shows the space used and each drive: the FAT stick plugged in, the NTFS drive refused by name, never the box's own disk", stoText.includes("Free") && stoText.includes("Packs") && stoText.includes("Plugged in") && stoText.includes("Cannot open: NTFS") && !stoText.includes("mmcblk0p2"), stoText.slice(0, 600));
  const usb = page.locator(`${W} .row.item:has-text('CLASS USB')`);
  await usb.locator("button", { hasText: /^Open$/ }).click();
  await page.waitForSelector(".toast:has-text('CLASS USB is open')");
  await page.waitForSelector(`${W} .row.item:has-text('CLASS USB'):has-text('Open to read')`);
  check("the admin opens a drive, read-only", (await usb.textContent()).includes("Open to read"));
  await shot(page, "29-admin-storage.png");
  await usb.locator("button", { hasText: "Eject" }).click();
  await page.waitForSelector(".toast:has-text('safe to unplug')");
  await page.waitForSelector(`${W} .row.item:has-text('CLASS USB'):has-text('Plugged in')`);
  check("and ejects it: safe to unplug", (await usb.textContent()).includes("Plugged in"));

  // Power and time: the clock from this device, the time zone, restart asked twice
  await page.locator(`${W} .side button`, { hasText: "Power and time" }).click();
  await page.waitForSelector(`${W} .card2:has-text('Time zone')`);
  const powText = await page.textContent(`${W} .saved`);
  check("Power and time shows the box's clock, its time zone and where it keeps time from", powText.includes("On the box") && powText.includes("UTC") && powText.includes("will use the internet when it can reach it") && !powText.includes("clock is wrong"), powText.slice(0, 500));
  await page.locator(`${W} button`, { hasText: "Use this device's time" }).click();
  await page.waitForSelector(".toast:has-text('clock is set')", { timeout: 60000 });
  const setTo = Number((fs.readFileSync(path.join(DIR, "sh/clock-set"), "utf8").trim().split("\n").pop() || "").replace("--set=@", ""));
  check("the box's clock is set from the admin's device, as a job, with no password asked", Math.abs(setTo - Date.now() / 1000) < 120, String(setTo));
  await page.locator(`${W} button`, { hasText: "Change time zone" }).click();
  await page.selectOption(".formsheet select", "Africa/Nairobi");
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(".toast:has-text('time zone is changed')", { timeout: 60000 });
  await page.waitForSelector(`${W} .saved dd:text-is('Africa/Nairobi')`);
  check("the time zone is picked from the box's own list", fs.readFileSync(path.join(DIR, "sh/timezone"), "utf8").trim() === "Africa/Nairobi");
  await shot(page, "30-admin-power.png");
  const askedPow = asked;
  await page.locator(`${W} .card2 button`, { hasText: /^Restart$/ }).click();
  await page.waitForSelector(".ask:has-text('Everyone using it loses the connection')");
  await page.click(".ask button[type=submit]");
  await confirmIfAsked(".toast:has-text('The box is restarting')");
  check("restarting the box says what it does, asks for the password again, then restarts it", asked === askedPow + 1 && fs.readFileSync(path.join(DIR, "sh/power"), "utf8").trim() === "reboot");

  // Updates: a signed update on the stick, applied beside the running release, and back
  const binLink = () => fs.readlinkSync(path.join(DIR, "sh/root/usr/lib/deltos/bin"));
  await page.locator(`${W} .side button`, { hasText: "Updates" }).click();
  await page.waitForSelector(`${W} .row.item:has-text('DeltOS 0.2.0')`);
  const updText = await page.textContent(`${W} .saved`);
  check("Updates shows the release running, none kept yet, and the updates on the stick with their notes", updText.includes("DeltOS 0.1.0") && updText.includes("None yet") && updText.includes("Ready to install") && updText.includes("Not newer than this box's") && updText.includes("Search finds words with accents"), updText.slice(0, 600));
  check("an older update offers no Install", (await page.locator(`${W} .row.item:has-text('DeltOS 0.0.9') button`).count()) === 0);
  await shot(page, "31-admin-updates.png");
  const askedUpd = asked;
  await page.locator(`${W} .row.item:has-text('DeltOS 0.2.0') button`, { hasText: "Install" }).click();
  await page.waitForSelector(".ask:has-text('Update to DeltOS 0.2.0?')");
  await page.click(".ask button[type=submit]");
  await confirmIfAsked(".toast:has-text('DeltOS 0.2.0 is installed')");
  check("installing it asks for the password again, then the box runs the new release beside the old", asked === askedUpd + 1 && binLink() === "releases/0.2.0/bin", binLink());
  await page.locator(`${W} .side button`, { hasText: "Updates" }).click();
  await page.waitForSelector(`${W} button:has-text('Go back to DeltOS 0.1.0')`);
  await page.locator(`${W} button`, { hasText: "Go back to DeltOS 0.1.0" }).click();
  await page.waitForSelector(".ask:has-text('People, packs and everything saved stay')");
  await page.click(".ask button[type=submit]");
  await confirmIfAsked(".toast:has-text('going back to DeltOS 0.1.0')");
  check("and goes back to the release it kept, the password asked again", asked === askedUpd + 2 && binLink() === "releases/0.1.0/bin", binLink());

  // Add-ons (docs/addon-platform.md §17): signed add-ons on the stick. The box
  // cannot tell whether they fit, so it says so plainly and installs only when
  // the admin accepts, with the password; then an update, and back
  const installedApps = () => JSON.parse(fs.readFileSync(path.join(DIR, "sh/root/var/lib/deltos/apps/installed.json"), "utf8")).apps;
  async function acceptIfAsked(name, until) {
    const first = await Promise.race([
      page.waitForSelector(`.ask:has-text('Install ${name} anyway?')`, { timeout: 60000 }).then(() => "ask"),
      page.waitForSelector(until, { timeout: 60000 }).then(() => "done"),
    ]);
    if (first === "ask") {
      await page.click(".ask button[type=submit]");
      await confirmIfAsked(until);
    }
    return first === "ask";
  }
  await page.locator(`${W} .side button`, { hasText: "Add-ons" }).click();
  await page.waitForSelector(`${W} .row:has-text('platform-0.1.0')`);
  await page.locator(`${W} .row:has-text('platform-0.1.0') button`, { hasText: "Install" }).click();
  const askedPlat = await acceptIfAsked("platform", `${W} .row.item:has-text('App platform')`);
  check("installing an add-on nobody has measured asks plainly first, then for the password, and installs it", askedPlat && installedApps().platform?.version === "0.1.0", JSON.stringify(installedApps()));
  await page.locator(`${W} .row:has-text('vmweb-0.1.0') button`, { hasText: "Install" }).click();
  await acceptIfAsked("vmweb", `${W} .row.item:has-text('VM web')`);
  await page.waitForSelector(`${W} .row:has-text('vmweb-0.2.0') button:has-text('Update')`);
  const offeredText = await page.textContent(`${W} .row:has-text('vmweb-0.1.0')`);
  check("the add-on on the stick that is installed says so; its newer version offers Update", offeredText.includes("Installed") && (await page.locator(`${W} .row:has-text('vmweb-0.1.0') button`).count()) === 0, offeredText);
  await shot(page, "43-admin-addons.png");
  await page.locator(`${W} .row:has-text('vmweb-0.2.0') button`, { hasText: "Update" }).click();
  await acceptIfAsked("VM web", ".toast:has-text('Updated to 0.2.0')");
  await page.waitForSelector(`${W} .row.item:has-text('VM web'):has-text('0.2.0')`);
  check("the admin updates it from the stick, the version before kept", installedApps().vmweb?.version === "0.2.0" && installedApps().vmweb?.previous === "0.1.0", JSON.stringify(installedApps().vmweb));
  await page.locator(`${W} .row.item:has-text('VM web') button`, { hasText: "Go back" }).click();
  await page.waitForSelector(".ask:has-text('Go back to VM web 0.1.0?')");
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('Back on 0.1.0')");
  check("and goes back to the version before, asked first", installedApps().vmweb?.version === "0.1.0", JSON.stringify(installedApps().vmweb));
  // Video and music reads folders from drives (docs/media-hub.md §4a): the
  // admin opens the stick and gives it a folder, read-only, then takes it back
  await page.locator(`${W} .row:has-text('media-hub-0.1.0') button`, { hasText: "Install" }).click();
  await acceptIfAsked("media-hub", `${W} .row.item:has-text('Video and music')`);
  const folderCard = `${W} .card2:has-text('Video and music: folders from drives')`;
  await page.waitForSelector(`${folderCard}:has-text('Open a drive in Storage')`);
  check("Video and music installs and asks for a drive to be opened to choose its folders", installedApps()["media-hub"]?.version === "0.1.0", JSON.stringify(installedApps()));
  await page.locator(`${W} .side button`, { hasText: "Storage" }).click();
  await page.locator(`${W} .row.item:has-text('CLASS USB') button`, { hasText: /^Open$/ }).click();
  await page.waitForSelector(".toast:has-text('CLASS USB is open')");
  await page.locator(`${W} .side button`, { hasText: "Add-ons" }).click();
  await page.waitForSelector(`${folderCard} .row:has-text('Lessons')`);
  const offered = await page.textContent(folderCard);
  check("the open stick's top-level folders are offered as video or music", offered.includes("Lessons") && offered.includes("Songs") && offered.includes("Add as video"), offered.slice(0, 400));
  await page.locator(`${folderCard} .row:has-text('Lessons') button`, { hasText: "Add as video" }).click();
  await confirmIfAsked(".toast:has-text('Lessons added')");
  await page.waitForSelector(`${folderCard} .row:has-text('Lessons'):has-text('CLASS USB') button:has-text('Remove')`);
  const reg = JSON.parse(fs.readFileSync(path.join(DIR, "sh/root/var/lib/deltos/apps/media-hub/folders.json"), "utf8"));
  const mounted = fs.readFileSync(path.join(DIR, "sh/mounted"), "utf8");
  check("the admin gives it Lessons as video: remembered by the drive and bound read-only", JSON.stringify(reg).includes('"Lessons"') && JSON.stringify(reg).includes('"video"') && mounted.split("\n").includes("Lessons"), JSON.stringify(reg) + " / " + mounted);
  await shot(page, "44-admin-addon-folders.png");
  await page.locator(`${folderCard} .row:has-text('Lessons') button`, { hasText: "Remove" }).click();
  await confirmIfAsked(".toast:has-text('Lessons removed')");
  await page.waitForSelector(`${folderCard} .row:has-text('Lessons') button:has-text('Add as video')`);
  const regAfter = fs.readFileSync(path.join(DIR, "sh/root/var/lib/deltos/apps/media-hub/folders.json"), "utf8");
  check("and takes it back", !regAfter.includes('"Lessons"'), regAfter);
  await page.locator(`${W} .side button`, { hasText: "Storage" }).click();
  await page.locator(`${W} .row.item:has-text('CLASS USB') button`, { hasText: "Eject" }).click();
  await page.waitForSelector(".toast:has-text('safe to unplug')");
  await page.locator(`${W} .side button`, { hasText: "Add-ons" }).click();
  await page.waitForSelector(`${W} .row.item:has-text('Video and music')`);
  for (const name of ["Video and music", "VM web", "App platform"]) {
    await page.locator(`${W} .row.item:has-text('${name}') button`, { hasText: "Remove" }).click();
    await page.waitForSelector(`.ask:has-text('Remove ${name}?')`);
    await page.click(".ask button[type=submit]");
    await confirmIfAsked(`${W} .card2:has-text('Installed add-ons'):not(:has-text('${name}'))`);
  }
  check("and removes them, the password asked again", Object.keys(installedApps()).length === 0, JSON.stringify(installedApps()));

  // Home screen: a notice to everyone and a pack put first, seen on the home screen
  await page.locator(`${W} .side button`, { hasText: "Home screen" }).click();
  await page.waitForSelector(`${W} .card2:has-text('Home screen notice')`);
  await page.locator(`${W} button`, { hasText: "Add a notice" }).click();
  await page.locator(".formsheet input").nth(0).fill("The library closes at 4 today.");
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(".toast:has-text('notice is on everyone')");
  await page.locator(`${W} button`, { hasText: "Put a pack first" }).click();
  await page.selectOption(".formsheet select", { label: "Rivers of the World" });
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .row.item:has-text('Rivers of the World')`);
  await page.locator(`${W} button`, { hasText: "Put a pack first" }).click();
  await page.selectOption(".formsheet select", { label: "The Solar System" });
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .row.item:has-text('The Solar System')`);
  await page.locator(`${W} button[aria-label='Move The Solar System up']`).click();
  await page.waitForFunction((sel) => document.querySelector(sel)?.textContent.includes("The Solar System"), `${W} .row.item:first-child`);
  const homeText = await page.textContent(`${W} .saved`);
  check("Home screen keeps a notice and packs put first, in the admin's order, saying which guests see", homeText.includes("The library closes at 4 today.") && homeText.includes("Start here (2 of 6)") && homeText.includes("Guests see it too") && homeText.includes("Only people who sign in see it"), homeText.slice(0, 400));
  await shot(page, "33-admin-home.png");
  const home2 = await ctx.newPage();
  await home2.goto("https://home.deltos.lan/");
  await home2.waitForSelector("#meBtn .avatar", { timeout: 15000 });
  await home2.waitForFunction(() => !document.querySelector("#noteCount").hidden);
  await home2.click("#noteBtn");
  const notes2 = await home2.textContent("#notes");
  await home2.keyboard.press("Escape");
  await home2.click('[data-shelf="library"]');
  await home2.waitForSelector(".win.front .libtop .row");
  const firstFeatured = (await home2.locator(".win.front .libtop section:has(h3:text-matches('^Put first')) .row b").first().textContent()).trim();
  check("everyone gets the notice in Notifications, and Library shows the packs put first, Solar System first", notes2.includes("closes at 4") && firstFeatured === "The Solar System", `${firstFeatured} | ${notes2.slice(0, 200)}`);
  await shot(home2, "34-home-featured.png");
  await home2.close();

  // Classes: the box's classes as records; add, rename, a notice for one class, remove an empty one
  await page.locator(`${W} .side button`, { hasText: "Classes" }).click();
  await page.waitForSelector(`${W} .row.item:has(b:text-is('5a'))`);
  check("Classes lists 5a with its teacher", (await page.textContent(`${W} .row.item:has(b:text-is('5a'))`)).includes("taught by"), await page.textContent(`${W} .saved`));
  await page.locator(`${W} .head button`, { hasText: "Add a class" }).click();
  await page.locator(".formsheet input").nth(0).fill("6b");
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .row.item:has(b:text-is('6b'))`);
  await page.locator(`${W} .row.item:has(b:text-is('6b')) button`, { hasText: "Rename" }).click();
  await page.locator(".formsheet input").nth(0).fill("Year 6 Baobab");
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .row.item:has(b:text-is('Year 6 Baobab'))`);
  check("the admin adds a class and renames it", (await page.textContent(`${W} .row.item:has(b:text-is('Year 6 Baobab'))`)).includes("0 people"));
  await page.locator(`${W} .row.item:has(b:text-is('5a')) button`, { hasText: "Remove" }).click();
  await page.waitForSelector(".toast:has-text('5a still has people in it')");
  check("a class with people in it is not removed", (await page.locator(`${W} .row.item:has(b:text-is('5a'))`).count()) === 1);
  await shot(page, "36-admin-classes.png");
  await page.locator(`${W} .side button`, { hasText: "Home screen" }).click();
  await page.locator(`${W} button`, { hasText: "Change notice" }).click();
  await page.selectOption(".formsheet select >> nth=0", { label: "Class Year 6 Baobab only" });
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(`${W} .card2:has-text('Class Year 6 Baobab only')`);
  check("a notice can be for one class", true);
  await page.locator(`${W} .side button`, { hasText: "Classes" }).click();
  await page.locator(`${W} .row.item:has(b:text-is('Year 6 Baobab')) button`, { hasText: "Remove" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('Class Year 6 Baobab was removed')");
  await page.locator(`${W} .side button`, { hasText: "Home screen" }).click();
  await page.waitForSelector(`${W} .card2:has-text('No notice')`).catch(() => {});
  check("removing an empty class takes its notice too", !(await page.textContent(`${W} .saved`)).includes("Baobab"), (await page.textContent(`${W} .saved`)).slice(0, 300));

  // Box screen: the screen plugged into the box lists one class, opens Library, Simple mode
  await page.locator(`${W} .side button`, { hasText: "Box screen" }).click();
  await page.waitForSelector(`${W} .stat:has-text('Names listed')`);
  await page.locator(`${W} .head button`, { hasText: "Change the box screen" }).click();
  await page.selectOption(".formsheet select >> nth=0", { label: "Class 5a" });
  await page.selectOption(".formsheet select >> nth=1", { label: "Library" });
  await page.locator(".formsheet label:has-text('Simple mode') input").check();
  await page.click(".formsheet button[type=submit]");
  await page.waitForSelector(".toast:has-text('The box screen was changed')");
  await page.waitForSelector(`${W} .stat:has-text('Class 5a')`);
  const scr = await page.textContent(`${W} .saved`);
  check("the admin sets the box screen to class 5a, opening Library, in Simple mode", scr.includes("Class 5a") && scr.includes("Library") && scr.includes("every app fills the screen"), scr.slice(0, 300));
  await shot(page, "37-admin-box-screen.png");
  const kb = await chromium.launch({ env, args: ["--host-resolver-rules=MAP *.lan 127.0.0.1", "--no-proxy-server"] });
  const kpage = await (await kb.newContext({ viewport: { width: 1280, height: 800 } })).newPage();
  await kpage.goto(HOME);
  await kpage.waitForSelector(".people .person");
  const tapNames = await kpage.locator(".people .person b").allTextContents();
  check("the box screen lists class 5a's names to tap", tapNames.includes("Chidi") && tapNames.includes("Aiko"), tapNames.join(", "));
  await kpage.locator(".people .person", { hasText: "Chidi" }).click();
  await kpage.waitForFunction(() => document.documentElement.dataset.mode === "tablet" && [...document.querySelectorAll(".win")].some((w) => w.textContent.includes("Library")), null, { timeout: 15000 });
  check("after tapping a name the box screen opens Library full screen (Simple mode)", true);
  await kpage.waitForTimeout(800); // the window's opening animation
  await shot(kpage, "38-box-screen.png");
  await kb.close();

  // Other boxes: the second box shows a code, this one pairs with it and sees how it is
  const si = await box2("POST", "/session", { sign_in_name: state.admin.name, password: state.admin.password });
  BOX2.csrf = si.json?.csrf_token || "";
  await box2("PUT", "/fleet/name", { name: "Room 2 box" });
  await page.locator(`${W} .side button`, { hasText: "Other boxes" }).click();
  await page.waitForSelector(`${W} .card2:has-text('This box')`);
  const fleetText = await page.textContent(`${W} .saved`);
  check("Other boxes shows this box's name (from the guide) and fingerprint, and no boxes paired yet", fleetText.includes("Room 1 box") && fleetText.includes("No boxes paired yet") && fleetText.includes("Never people"), fleetText.slice(0, 400));
  const pc = await box2("POST", "/fleet/pairing-code");
  const code2 = pc.json?.pairing_code?.code || "";
  check("the second box makes a six-digit pairing code", si.status === 200 && /^\d{6}$/.test(code2), JSON.stringify(pc.json));
  const askedFleet = asked;
  await page.locator(`${W} .head button`, { hasText: "Pair a box" }).click();
  await page.locator(".formsheet input").nth(0).fill(`${state.addr}:8443`);
  await page.locator(".formsheet input").nth(1).fill(code2);
  await page.click(".formsheet button[type=submit]");
  await confirmIfAsked(".toast:has-text('Paired with Room 2 box')");
  await page.waitForSelector(`${W} .row.item.peer:has-text('Working')`, { timeout: 30000 });
  const peerText = await page.textContent(`${W} .row.item.peer`);
  check("pairing asks for the password again, then the other box is listed working, with its DeltOS, packs and free space", asked === askedFleet + 1 && peerText.includes("Room 2 box") && peerText.includes("DeltOS 0.") && peerText.includes("free of"), peerText.slice(0, 400));
  const peerHealth = (await page.locator(`${W} .row.item.peer dd.health`).textContent().catch(() => "")) || "";
  check("the other box's health is shown from its own history: working, and its restarts today", /Working/.test(peerHealth) && /restart/.test(peerHealth), peerHealth);
  const peerBackup = (await page.locator(`${W} .row.item.peer dd.backup`).textContent().catch(() => "")) || "";
  check("the other box says when it was last backed up", /2 days ago/.test(peerBackup), peerBackup);
  const b2 = await box2("GET", "/fleet");
  check("the second box lists this one as a box that can see it, and its code is used up", (b2.json?.peers || []).length === 1 && b2.json.peers[0].direction === "seen_by" && b2.json.pairing_code === null, JSON.stringify(b2.json).slice(0, 400));
  await shot(page, "32-admin-boxes.png");
  await page.locator(`${W} .row.item.peer button`, { hasText: "Unpair" }).click();
  await page.waitForSelector(".ask:has-text('Nothing is deleted on either box')");
  await page.click(".ask button[type=submit]");
  await confirmIfAsked(".toast:has-text('Unpaired Room 2 box')");
  const b3 = await box2("GET", "/fleet");
  check("unpairing asks again, and the other box is told and forgets this one", asked === askedFleet + 2 && (b3.json?.peers || []).length === 0, JSON.stringify(b3.json).slice(0, 300));

  await page.locator(`${W} .side button`, { hasText: "Wi-Fi and network" }).click();
  await page.locator(`${W} .head button`, { hasText: "Change Wi-Fi" }).click();
  const sheet = page.locator(".formsheet");
  await sheet.locator("input").nth(0).fill("DeltOS Library");
  await sheet.locator("input[type=password]").fill("short");
  await sheet.locator("input").nth(2).fill("gb");
  await page.click(".formsheet button[type=submit]");
  check("a Wi-Fi password under 8 characters is caught before anything is sent", (await page.textContent(".formsheet .err")).includes("8 to 63"));
  await sheet.locator("input[type=password]").fill("reading-room-7");
  const askedBefore = asked;
  await page.click(".formsheet button[type=submit]");
  await confirmIfAsked(".toast:has-text('Wi-Fi changed')");
  check("changing the Wi-Fi asks for the admin's password again, then is done", asked === askedBefore + 1);
  await shot(page, "21-admin-network.png");

  // stage 26: the box joins a school's Wi-Fi for its internet, on its second radio
  const wcard = page.locator(`${W} .card2:has-text('Internet over Wi-Fi')`);
  await wcard.locator("button", { hasText: "Find networks" }).click();
  await page.waitForSelector(`${W} .wifilist .row`);
  const heard = await wcard.textContent();
  check("the box lists the networks its second radio hears, strongest first, and says which it cannot join", heard.indexOf("Hillside School") < heard.indexOf("Cafe Guest") && heard.includes("Needs a personal account") && heard.includes("Strong signal"), heard.slice(0, 400));
  check("a network the box cannot join offers no Join", (await wcard.locator(".row:has-text('Staff Only') button", { hasText: "Join" }).count()) === 0);
  await wcard.locator(".row:has-text('Hillside School') button", { hasText: "Join" }).click();
  await page.locator(".formsheet input[type=password]").fill("hillside-staff-2");
  const askedJoin = asked;
  await page.click(".formsheet button[type=submit]");
  await confirmIfAsked(".toast:has-text('Joining Hillside School')");
  await page.waitForSelector(`${W} .wifinow:has-text('Connected')`);
  const nowText = await wcard.textContent();
  check("joining asks for the admin's password again, then shows the network connected with its address", asked === askedJoin + 1 && nowText.includes("192.168.5.23/24"), nowText.slice(0, 300));
  const wpa = fs.readFileSync(path.join(DIR, "sh/net/run/wpa_supplicant.conf"), "utf8");
  check("the network's password is kept on the box for wpa_supplicant, readable by its owner only", wpa.includes('psk="hillside-staff-2"') && (fs.statSync(path.join(DIR, "sh/net/run/wpa_supplicant.conf")).mode & 0o077) === 0);
  await wcard.scrollIntoViewIfNeeded();
  await shot(page, "42-admin-wifi-joined.png");
  await wcard.locator(".wifinow button", { hasText: "Leave" }).click();
  await page.click(".ask button[type=submit]");
  await page.waitForSelector(".toast:has-text('The box left Hillside School')");
  check("leaving forgets the network and its password", !fs.existsSync(path.join(DIR, "sh/net/run/wpa_supplicant.conf")));

  await page.locator(`${W} .side button`, { hasText: "Activity" }).click();
  await page.waitForSelector(`${W} .table .tr:not(.th)`);
  const act = await page.textContent(`${W} .table`);
  check("Activity lists every change: the backup, its review, the Wi-Fi, the clock and the update, made by you", act.includes("Backed up the box") && act.includes("Opened a backup to review") && act.includes("Changed the Wi-Fi") && act.includes("Joined a Wi-Fi network") && act.includes("Set the clock") && act.includes("Updated DeltOS") && act.includes("You"), act.slice(0, 500));
  await shot(page, "22-admin-activity.png");

  // the action log and a support file, written to the drive open for writing; nothing sent anywhere
  const stick = path.join(DIR, "sh/drives/usb-stick");
  await page.locator(`${W} .head button`, { hasText: "Save to a drive" }).click();
  await page.waitForSelector(".toast:has-text('Saved deltos-activity-')");
  const actFile = fs.readdirSync(stick).find((f) => f.startsWith("deltos-activity-"));
  check("the admin saves the action log to the drive", !!actFile && fs.readFileSync(path.join(stick, actFile), "utf8").includes("configure_ap"), String(actFile));
  await page.locator(`${W} .side button`, { hasText: "About" }).click();
  await page.locator(`${W} button`, { hasText: "Save a support file" }).click();
  await page.waitForSelector(".toast:has-text('Saved deltos-support-')");
  const supFile = fs.readdirSync(stick).find((f) => f.startsWith("deltos-support-"));
  const sup = supFile ? fs.readFileSync(path.join(stick, supFile), "utf8") : "";
  let supJson = {};
  try { supJson = JSON.parse(sup); } catch { /* checked below */ }
  check("a support file says how the box is, with no names, passwords or addresses in it",
    supJson.kind === "deltos-support-file" && Array.isArray(supJson.activity) && supJson.activity.length > 0 && supJson.services &&
    !sup.includes("Ms Reyes") && !sup.includes("Okafor") && !sup.includes("Chidi") && !sup.includes(state.admin.password) && !sup.includes(state.addr) && !sup.includes("\"by\""),
    sup.slice(0, 400));
  const hl = supJson.health || {};
  check("the support file carries the box's week of health, hour by hour, and its services' restarts",
    Array.isArray(hl.hours) && hl.hours.length > 0 && Array.isArray(hl.events) && hl.events.some((e) => e.event === "restarted") && hl.summary?.running === true,
    JSON.stringify(hl).slice(0, 300));
  await shot(page, "39-admin-support.png");

  await page.locator(`${W} .side button`, { hasText: "Overview" }).click();
  await page.waitForSelector(`${W} .stats`);
  const ov2 = await page.textContent(`${W} .saved`);
  check("the overview now shows the last backup and nothing needing the admin", !ov2.includes("never been backed up"));
  check("Wi-Fi and the backup count as set up now: 4 of 6", ov2.includes("Finish setting up, 4 of 6 done"), ov2.slice(0, 300));
  const n2 = await needRows();
  check("Notifications follow: fewer things need the admin after the backup", n2 < n1 && (await mark()) === n2, `${n2} vs ${await mark()}`);
  done();
  await ctx.close();
});

// Read a QR code from a picture with zxing-cpp (python). null when no reader.
function decodeQr(png) {
  const py = process.env.QR_PYTHON || "python3";
  try {
    return execFileSync(py, ["-I", "-c", "import sys,zxingcpp;from PIL import Image;r=zxingcpp.read_barcodes(Image.open(sys.argv[1]));print(r[0].text if r else '')", png], { encoding: "utf8" }).trim();
  } catch (e) {
    if (process.env.DELTOS_REQUIRE_QR === "1") throw e;
    return null;
  }
}

await browser.close();
fs.writeFileSync(path.join(DIR, "e2e-results.json"), JSON.stringify(results, null, 1));
console.log(`1..${n}`);
console.log(fails ? `# FAIL ${fails} of ${n}` : `# PASS ${n}/${n}`);
process.exit(fails ? 1 : 0);
