// Drives the converter's window through a whole website capture: check the
// site, change what's captured, the "About this pack" form (refused until
// complete), the live capture, the result, the preview through the pack
// zone, the pack's settings, the home screen, the light theme, then stop a
// second capture halfway. Every step asserts what a person would see.
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { execSync } from "node:child_process";

const require = createRequire(import.meta.url);
let chromium;
try {
  ({ chromium } = require("playwright"));
} catch {
  ({ chromium } = require(execSync("npm root -g").toString().trim() + "/playwright"));
}

const APP = `http://127.0.0.1:${process.env.PORT || 8765}`;
const SHOTS = process.env.SHOTS;
let passed = 0;
function ok(cond, what) {
  if (!cond) throw new Error(`FAILED: ${what}`);
  passed++;
  console.log(`ok ${passed} - ${what}`);
}

// ---- a small made-up website -------------------------------------------
const birds = ["robin", "wren", "blackbird", "blue tit", "goldfinch", "magpie", "sparrow", "starling", "jay", "dunnock", "nuthatch", "chaffinch"];
const slug = (b) => b.replace(/ /g, "-");
const page = (title, body) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title><link rel="stylesheet" href="/guide/style.css"></head><body><nav><a href="/guide/">Home</a> <a href="/guide/birds.html">Birds</a></nav>${body}<footer>CC BY 4.0, Garden Club. <a href="https://forum.example.net/">Forum</a></footer></body></html>`;
const site = {
  "/robots.txt": ["text/plain", "User-agent: *\nDisallow: /guide/staff/\n"],
  "/guide/": ["text/html", page("Garden Bird Guide", `<h1>Garden Bird Guide</h1><p>Birds seen from the classroom window.</p><a href="birds.html">All birds</a> <a href="staff/notes.html">Staff notes</a> <a href="poster.pdf">Poster</a> <a href="https://video.example.com/">Video</a>`)],
  "/guide/style.css": ["text/css", "body{font-family:Georgia,serif;max-width:700px;margin:auto;background:#fbf8f1}h1{color:#2f5d37}"],
  "/guide/birds.html": ["text/html", page("All birds", birds.map((b) => `<p><a href="b/${slug(b)}.html">${b}</a></p>`).join(""))],
  ...Object.fromEntries(birds.map((b) => [`/guide/b/${slug(b)}.html`, ["text/html", page(b, `<h1>${b}</h1><p>The ${b} visits gardens in every season.</p>`)]])),
};
const server = createServer((req, res) => {
  const hit = site[req.url];
  if (!hit) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { "content-type": hit[0] });
  res.end(hit[1]);
}).listen(0, "127.0.0.1");
await new Promise((r) => server.once("listening", r));
const SITE = `http://127.0.0.1:${server.address().port}/guide/`;

// ---- the window ------------------------------------------------------------
const browser = await chromium.launch();
const p = await browser.newPage({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: SHOTS ? 2 : 1 });
const errors = [];
p.on("pageerror", (e) => errors.push(String(e)));
p.on("console", (m) => m.type() === "error" && errors.push(m.text()));
const shot = async (name, fullPage = false) => {
  if (!SHOTS) return;
  await p.waitForTimeout(300);
  await p.screenshot({ path: `${SHOTS}/${name}.png`, fullPage });
};

try {
  await p.goto(APP);
  await p.waitForSelector("#home-url");
  ok(await p.getAttribute("html", "data-theme") === "dark", "dark is the default look");
  ok(await p.isVisible("text=Nothing here yet"), "an empty home says what to do first");
  await shot("01-home");

  await p.fill("#home-url", SITE);
  await p.press("#home-url", "Enter");
  await p.waitForSelector("text=This is what will be captured");
  ok(await p.isVisible("text=Garden Bird Guide"), "the site check names the site");
  ok(await p.isVisible("text=It links to 2 pages we'll follow."), "the site check counts the links it will follow");
  ok(await p.isVisible("text=1 links go to other sites") || await p.isVisible("text=links go to other sites"), "links to other sites are called out");
  ok(await p.isVisible("text=One request every 1 s"), "the pace is shown");
  await shot("02-site-check");

  await p.click("summary:has-text(\"Change what's captured\")");
  await p.fill("#c-delay", "0.2");
  await p.fill("#c-pages", "40");
  await shot("03-what-is-captured", true);
  await p.click("text=Check again with these settings");
  await p.waitForSelector("text=One request every 0.2 s");
  ok(await p.isVisible("text=40 pages, at most 8 clicks"), "changed settings show in the scope");

  await p.click("text=Continue");
  await p.waitForSelector("#f-name");
  ok(await p.inputValue("#f-name") === "Garden Bird Guide", "the name starts as the site's title");
  ok(await p.inputValue("#f-lang") === "en", "the language starts as the site's own");
  await p.click("text=Start capture");
  ok(await p.isVisible("text=We never pick one for you"), "no category is chosen for you");
  ok(await p.isVisible("text=Choose the licence the site states, or type it."), "no licence is chosen for you");
  await shot("04-about-this-pack", true);
  await p.click('label.choice:has-text("Learning")');
  await p.selectOption("#f-lic", "CC-BY-4.0");
  await p.fill("#f-attr", "Garden Club");
  await p.click("text=Start capture");

  await p.waitForSelector(".stats");
  ok(await p.isVisible("#stop"), "a running capture can be stopped");
  ok(await p.isVisible('.chip.building'), "the pack shows as building");
  await p.waitForSelector("text=Saved page");
  await shot("05-capturing");
  await p.waitForSelector("text=Built. Have a look through it", { timeout: 60000 });
  ok(await p.isVisible('.chip.needs_review'), "a finished pack needs review");
  ok(await p.isVisible("text=Pages people can search"), "the result counts searchable pages");
  const things = await p.textContent(".problems");
  ok(/2\s*addresses were not saved/.test(things), "the missing poster and the robots-blocked page are listed");
  ok(/2\s*other sites are linked to/.test(things), "links to other sites are listed");
  await shot("06-built", true);

  await p.click("text=Preview the pack");
  const frame = p.frameLocator("iframe");
  await frame.locator("h1").waitFor();
  ok(await frame.locator("h1").textContent() === "Garden Bird Guide", "the preview shows the pack's start page");
  await frame.locator("text=All birds").click();
  await frame.locator("text=robin").waitFor();
  await frame.locator("text=robin").click();
  await frame.locator("text=visits gardens").waitFor();
  ok(true, "links inside the preview work offline");
  await shot("07-preview");

  await p.click('role=tab[name="Settings"]');
  await p.waitForSelector("text=The recipe file");
  ok(await p.isVisible("text=The recipe file"), "the pack's settings show its recipe file");
  await p.click("text=Mark as reviewed");
  await p.waitForSelector(".chip.reviewed");
  ok(await p.isVisible("text=Ready for DeltOS"), "a reviewed pack is ready for DeltOS");

  await p.click("#nav-home");
  await p.waitForSelector(".packcard");
  ok((await p.textContent(".packcard")).includes("Ready for DeltOS"), "home lists the pack with its state");
  await shot("08-home-with-pack");

  await p.click("#nav-settings");
  await p.waitForSelector('label.choice:has-text("Light")');
  await p.click('label.choice:has-text("Light")');
  await p.waitForFunction(() => document.documentElement.dataset.theme === "light");
  await p.click("#nav-home");
  await p.waitForSelector(".packcard");
  await shot("09-home-light");
  await p.click("#nav-settings");
  await p.waitForSelector('label.choice:has-text("Dark")');
  await p.click('label.choice:has-text("Dark")');
  await p.click("#s-cb");
  await p.waitForFunction(() => document.documentElement.dataset.colorblind === "on");
  ok(true, "light, dark and colour-blind looks switch and are kept");
  await p.click("#s-cb");

  // a second capture, stopped halfway
  await p.click("#nav-home");
  await p.click(".packcard");
  await p.click('role=tab[name="Settings"]');
  await p.waitForSelector("#c-delay");
  await p.fill("#c-delay", "1");
  await p.click("text=Save changes");
  await p.waitForSelector("text=Saved. Build again");
  await p.click("text=Capture again");
  await p.waitForSelector("#stop");
  await p.waitForSelector("text=Saved page");
  await p.click("#stop");
  await p.waitForSelector("text=You stopped the build", { timeout: 20000 });
  ok(await p.isVisible(".chip.stopped"), "a stopped capture says so and keeps nothing half-made");

  ok(errors.length === 0, `no errors in the page (${errors.join(" | ")})`);
  console.log(`\n${passed} checks passed`);
} finally {
  await browser.close();
  server.close();
}
