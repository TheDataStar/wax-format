// Drives the converter's window through a whole website capture: check the
// site, change what's captured, the "About this pack" form (refused until
// complete), the live capture, the result, the preview through the pack
// zone, the pack's settings, the home screen, the light theme, then stop a
// second capture halfway. Every step asserts what a person would see.
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { execSync } from "node:child_process";
import { readFileSync } from "node:fs";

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
const page = (title, body) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title><link rel="stylesheet" href="/guide/style.css"></head><body><nav><a href="/guide/">Home</a> <a href="/guide/birds.html">Birds</a></nav>${body}<footer>Text under CC BY 4.0. © 2024 Garden Club. <a href="https://forum.example.net/">Forum</a></footer></body></html>`;
// a second site the pages take pictures from
const pics = createServer((req, res) => {
  if (req.url === "/robin.png") { res.writeHead(200, { "content-type": "image/png" }); return res.end(Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64")); }
  res.writeHead(404); res.end();
}).listen(0, "127.0.0.1");
await new Promise((r) => pics.once("listening", r));
const PICS = `http://127.0.0.1:${pics.address().port}`;

const site = {
  "/robots.txt": ["text/plain", "User-agent: *\nDisallow: /guide/staff/\n"],
  "/sitemap.xml": ["application/xml", `<urlset><url><loc>/guide/</loc></url><url><loc>/guide/birds.html</loc></url></urlset>`],
  "/guide/": ["text/html", page("Garden Bird Guide", `<h1>Garden Bird Guide</h1><p>Birds seen from the classroom window.</p><a href="birds.html">All birds</a> <a href="staff/notes.html">Staff notes</a> <a href="poster.pdf">Poster</a> <a href="https://video.example.com/">Video</a><video id="nest" controls preload="metadata" src="nest.webm"></video><audio id="song" controls preload="metadata"><source src="song.ogg" type="audio/ogg"></audio>`)],
  "/guide/nest.webm": ["video/webm", readFileSync(`${process.env.MEDIA}/nest.webm`)],
  "/guide/song.ogg": ["audio/ogg", readFileSync(`${process.env.MEDIA}/song.ogg`)],
  "/legal/reuse.html": ["text/html", `<!doctype html><title>Reusing our pages</title><p>Our text is shared under the Creative Commons Attribution-ShareAlike 4.0 licence. Videos: all rights reserved.</p>`],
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
  ok(await p.isVisible("text=The site lists 2 pages here in its sitemap"), "the site's sitemap is noticed");
  await shot("02-site-check");

  ok(await p.isVisible("text=every page in this part of the site, with no limit"), "there is no page limit unless one is set");
  await p.click("summary:has-text(\"Change what's captured\")");
  ok(await p.inputValue("#c-pages") === "" && await p.inputValue("#c-depth") === "", "the page and depth limits start empty");
  await p.fill("#c-delay", "0.2");
  await p.fill("#c-pages", "40");
  await p.fill("#c-depth", "8");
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
  ok((await p.textContent("#lic-found")).includes("The site says “Text under CC BY 4.0.” on /guide/"), "what the site says about its licence is shown in its own words, with where");
  ok(await p.inputValue("#f-lic") === "" && await p.inputValue("#f-attr") === "", "and nothing is filled in until you choose");
  await p.click('label.choice:has-text("Learning")');
  await p.click('#lic-found button[data-use="CC-BY-4.0"]');
  ok(await p.inputValue("#f-lic") === "CC-BY-4.0", "one click uses the licence the site states");
  await p.click("#use-credit");
  ok(await p.inputValue("#f-attr") === "Garden Club", "and the credit it gives");
  await shot("04b-licence-found", true);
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
  const media = await p.textContent("#media-card");
  ok(media.includes("1 video and 1 sound file") && media.includes("kept exactly as they were"), `video and sound are counted, with their size (${media})`);
  await shot("06-built", true);

  const ranged = [];
  p.on("response", (r) => { if (/nest\.webm$/.test(r.url())) ranged.push(r.status()); });
  await p.click("text=Look through the pages");
  const frame = p.frameLocator("iframe");
  await frame.locator("h1").waitFor();
  ok(await frame.locator("h1").textContent() === "Garden Bird Guide", "the preview starts at the pack's start page");
  // the video plays from the pack and skips ahead in byte ranges
  const v = frame.locator("#nest");
  await v.evaluate((el) => el.readyState >= 1 || new Promise((r, j) => { el.onloadedmetadata = r; el.onerror = () => j(new Error("video error " + (el.error && el.error.code))); }));
  const dur = await v.evaluate((el) => el.duration);
  ok(Math.abs(dur - 4) < 0.5, `the captured video opens from the pack (${dur.toFixed(1)} s long)`);
  const at = await v.evaluate((el) => new Promise((r) => { el.onseeked = () => r(el.currentTime); el.currentTime = 3; }));
  ok(Math.abs(at - 3) < 0.6, `the video skips ahead (${at.toFixed(1)} s)`);
  await p.waitForTimeout(200);
  ok(ranged.includes(206), `the box answers the player with parts of the file (${ranged.join(", ")})`);
  const songLen = await frame.locator("#song").evaluate((el) => el.readyState >= 1 ? el.duration : new Promise((r) => { el.onloadedmetadata = () => r(el.duration); }));
  ok(Math.abs(songLen - 3) < 0.5, `the sound file plays from the pack (${songLen.toFixed(1)} s)`);
  const listed = await p.textContent(".files .small");
  ok(listed.startsWith(`${birds.length + 2} of `), `the file list shows the pages, and counts everything (${listed})`);
  await p.fill('input[aria-label="Find a page"]', "wren");
  await p.click('.filelist li:has-text("wren")');
  await frame.locator("text=The wren visits gardens").waitFor();
  ok((await p.textContent(".preview .addr")) === "/guide/b/wren.html", "choosing a page in the list opens it");
  await frame.locator("text=Birds").first().click();
  await frame.locator("text=robin").waitFor();
  await frame.locator("text=robin").click();
  await frame.locator("text=The robin visits").waitFor();
  await p.waitForFunction(() => document.querySelector(".preview .addr").textContent === "/guide/b/robin.html", null, { timeout: 5000 }).catch(() => {});
  ok((await p.textContent(".preview .addr")) === "/guide/b/robin.html", "links inside the preview work offline and the address follows");
  await shot("07-pages-and-preview");
  await p.fill('input[aria-label="Find a page"]', "");
  await p.click('.filters button:has-text("Video and sound")');
  await p.waitForFunction(() => document.querySelectorAll(".filelist li").length === 2);
  ok((await p.textContent(".filelist")).includes("nest.webm"), "Pages can show just the video and sound files");
  await p.click('.filelist li:has-text("nest.webm")');
  await frame.locator("video").waitFor();
  await p.waitForTimeout(500);
  ok((await p.textContent(".preview .addr")) === "/guide/nest.webm", "a video chosen in the list plays in the preview and keeps its address");
  await shot("07b-video-and-sound");
  await p.click('.filters button:has-text("Pages")');

  await p.click('role=tab[name="Things to check"]');
  await p.waitForSelector("details.group");
  const groups = await p.$$eval("details.group summary", (els) => els.map((e) => e.textContent));
  ok(groups.some((g) => /^2\s*Links inside the pack that lead nowhere/.test(g)), "links to what the pack doesn't hold are found");
  ok(groups.some((g) => /^2\s*Addresses not saved/.test(g)), "addresses not saved are listed from the report");
  ok(groups.some((g) => /^2\s*Other sites linked to/.test(g)), "other sites are listed");
  ok(await p.isVisible(`text="/guide/poster.pdf"`), "the missing poster is named");
  ok(await p.isVisible("text=the server answered 404"), "each address not saved says why");
  await shot("08-things-to-check", true);
  await p.click('details.group:has-text("lead nowhere") button.link:has-text("guide/index.html")');
  await frame.locator("h1").waitFor();
  await p.waitForFunction(() => document.querySelector(".preview .addr")?.textContent === "/guide/index.html", null, { timeout: 5000 }).catch(() => {});
  ok((await p.textContent(".preview .addr")) === "/guide/index.html", "a problem opens the page that holds it");

  await p.click('role=tab[name="Search"]');
  await p.fill("#q", "visits gardens");
  await p.press("#q", "Enter");
  await p.waitForSelector(".hits li");
  ok((await p.$$(".hits li")).length === birds.length, "search finds every bird page, as DeltOS will");
  await shot("09-search");
  await p.click('.hits li button.link:has-text("jay")');
  await frame.locator("text=The jay visits").waitFor();
  ok(true, "a search result opens in the preview");

  await p.click('role=tab[name="Settings"]');
  await p.waitForSelector("text=The recipe file");
  ok(await p.isVisible("text=The recipe file"), "the pack's settings show its recipe file");
  await p.fill("#f-lic-page", SITE.replace("/guide/", "/legal/reuse.html"));
  await p.click("#f-lic-read");
  await p.waitForSelector('#lic-found button[data-use="CC-BY-SA-4.0"]');
  ok(true, "a licence stated on another page is read from it");
  await shot("09b-licence-from-a-page", true);
  await p.click("text=Mark as reviewed");
  await p.waitForSelector(".chip.reviewed");
  ok(await p.isVisible("text=Ready for DeltOS"), "a reviewed pack is ready for DeltOS");

  await p.click("#nav-home");
  await p.waitForSelector(".packcard");
  ok((await p.textContent(".packcard")).includes("Ready for DeltOS"), "home lists the pack with its state");
  await shot("10-home-with-pack");

  await p.click("#nav-settings");
  await p.waitForSelector('label.choice:has-text("Light")');
  await p.click('label.choice:has-text("Light")');
  await p.waitForFunction(() => document.documentElement.dataset.theme === "light");
  await p.click("#nav-home");
  await p.waitForSelector(".packcard");
  await shot("11-home-light");
  await p.click("#nav-settings");
  await p.waitForSelector('label.choice:has-text("Dark")');
  await p.click('label.choice:has-text("Dark")');
  await p.click("#s-cb");
  await p.waitForFunction(() => document.documentElement.dataset.colorblind === "on");
  ok(true, "light, dark and colour-blind looks switch and are kept");
  await p.click("#s-cb");

  // the site changes: capture again as an update, then undo it
  site["/guide/b/robin.html"] = ["text/html", page("robin", "<h1>robin</h1><p>The robin sings all winter.</p>")];
  site["/guide/b/owl.html"] = ["text/html", page("owl", "<h1>owl</h1><p>The tawny owl calls at night.</p>")];
  site["/guide/birds.html"][1] += `<p><a href="b/owl.html">owl</a></p>`;
  site["/guide/b/robin.html"][1] = site["/guide/b/robin.html"][1].replace("</h1>", `</h1><img src="${PICS}/robin.png" alt="">`);
  await p.click("#nav-home");
  await p.click(".packcard");
  await p.waitForSelector("#editions");
  await p.click("text=Capture again");
  await p.waitForSelector("text=Updated. Have a look at what changed", { timeout: 30000 });
  const eds = await p.textContent("#editions");
  ok((await p.$$("#editions .items li")).length === 2 && eds.includes("1 new") && eds.includes("2 files changed"), `capturing again adds only what changed, as a new edition (${eds})`);
  ok(await p.isVisible(".chip.needs_review"), "an update needs another look");
  await shot("12-updated", true);
  await p.click("text=Capture again");
  await p.waitForSelector("text=Nothing changed since the last capture", { timeout: 30000 });
  ok((await p.$$("#editions .items li")).length === 2, "capturing an unchanged site leaves the pack as it was");
  await p.click("#undo-update");
  await p.click("#undo-update");
  await p.waitForFunction(() => document.querySelectorAll("#editions .items li").length === 1);
  ok(true, "the update can be undone");

  // videos made smaller for the box's Wi-Fi
  await p.click('role=tab[name="Settings"]');
  await p.waitForSelector("#videos-card");
  await p.waitForSelector("text=Uses ffmpeg, found on this computer.");
  await p.check("#v-smaller");
  await p.selectOption("#v-height", "360");
  await shot("12b-videos-setting", true);
  await p.click("text=Save changes");
  await p.waitForSelector("text=Saved. Build again");
  await p.click('role=tab[name="Overview"]');
  await p.click("text=Capture again");
  await p.waitForSelector("text=Updated. Have a look at what changed", { timeout: 60000 });
  const smaller = await p.textContent("#media-card");
  ok(smaller.includes("1 video was made smaller, saving"), `a video is made smaller when asked (${smaller})`);
  await shot("12c-videos-smaller", true);

  // notes, and saving the pack for a box
  await p.fill("#notes", "Ask the Garden Club about the poster.");
  await p.waitForSelector("text=Saved.");
  await p.reload();
  await p.waitForSelector("#notes");
  ok((await p.inputValue("#notes")) === "Ask the Garden Club about the poster.", "notes are kept");
  await p.click("#export");
  await p.waitForSelector("#export-card li.ok");
  const ex = await p.textContent("#export-card");
  ok(ex.includes("Saved") && ex.includes("Not signed"), "the pack is saved to a folder, said plainly unsigned");
  await shot("13-save-for-a-box", true);

  // the person's publisher key: made once in Settings, then it signs by default
  const projectUrl = p.url();
  await p.goto(projectUrl.split("#")[0] + "#/settings");
  await p.waitForSelector("#make-key");
  await p.fill("#pk-password", "short");
  await p.fill("#pk-again", "short");
  await p.click("#make-key");
  ok(await p.isVisible("text=The password needs at least 10 characters."), "a publisher key's password must be at least 10 characters");
  await p.fill("#pk-password", "garden club 2026");
  await p.fill("#pk-again", "garden club 2026");
  await p.click("#make-key");
  await p.waitForSelector("#public-key");
  const pub = (await p.textContent("#public-key")).trim();
  ok(pub.startsWith("RW") && pub.length === 56, `Settings shows the public key to give each box (${pub})`);
  ok((await p.textContent("#publisher-card")).includes("Packs, then Trusted publisher"), "and says where on the box it goes");
  await shot("13b-publisher-key", true);
  await p.click("#copy-key");
  await p.waitForSelector("text=Saved a copy in");
  ok(true, "a copy of the key is saved to a folder to keep safe");
  await p.goto(projectUrl);
  await p.waitForSelector("#export-card");
  ok((await p.textContent("#export-card")).includes("Your publisher key ("), "saving for a box now signs with the publisher key");
  await p.fill("#key-password", "garden club 2026");
  await p.click("#export");
  await p.waitForSelector("#export-card li.ok:has-text('Signed')");
  ok(true, "the pack is saved signed with the publisher key");
  await shot("13c-saved-signed", true);

  // pictures from another site, and a page only scripts would fill
  site["/guide/app.html"] = ["text/html", `<!doctype html><html><head><title>Bird app</title><script src="app.js"></script></head><body><div id="root"></div><noscript>You need to enable JavaScript to run this app.</noscript></body></html>`];
  site["/guide/app.js"] = ["text/javascript", `addEventListener("DOMContentLoaded", () => { document.getElementById("root").innerHTML = "<h1>Bird app</h1><p>Tap a bird to hear its song. The app lists twelve garden birds.</p>"; });`];
  site["/guide/birds.html"][1] += `<p><a href="app.html">app</a></p>`;
  const edsBefore = (await p.$$("#editions .items li")).length;
  await p.click("text=Capture again");
  await p.waitForFunction((n) => document.querySelectorAll("#editions .items li").length === n + 1, edsBefore, { timeout: 30000 });
  await p.click('role=tab[name="Things to check"]');
  await p.waitForSelector("details.group");
  ok(await p.isVisible('details.group:has-text("Pages that show almost nothing")'), "a page only scripts would fill is called out");
  ok((await p.textContent('details.group:has-text("Pages that show almost nothing")')).includes("turn on “Save pages as they look”"), "and the way to fix it is named");
  await p.click('details.group:has-text("Other sites linked to") summary');
  await p.click(`li:has-text("${PICS}") .add-host`);
  await p.waitForSelector("text=Added. Capture again to save them.");
  await shot("14-other-sites", true);
  await p.click("text=Capture again");
  await p.waitForSelector("text=Updated. Have a look at what changed", { timeout: 30000 });
  ok((await p.textContent("#editions")).includes("1 new"), "the other site's picture is saved on the next capture");
  await p.click('role=tab[name="Pages"]');
  await p.click('.filters button:has-text("Pictures")').catch(() => p.click('button:has-text("Pictures")'));
  await p.waitForSelector(".filelist li:has-text(\"_sites/\")");
  ok(true, "the picture is kept in the pack, apart from the site's own files");

  // a page built by scripts: the site check offers saving it as it looks
  await p.click("#nav-home");
  await p.fill("#home-url", `${SITE}app.html`);
  await p.press("#home-url", "Enter");
  await p.waitForSelector("text=This page builds its content with scripts");
  ok(await p.isVisible("text=Saved as the site sends it, it shows 0 words"), "the site check sees a page scripts would fill");
  ok(/Opened in .+, it shows 1\d words/.test(await p.textContent(".checks")), "and what it shows once its scripts run");
  await shot("15-site-check-scripts", true);
  await p.click("#use-render");
  await p.waitForSelector("text=Each page is saved as it looks, opened in");
  ok(true, "one click saves pages as they look");
  await shot("15b-site-check-as-it-looks", true);

  // the same setting on the existing pack, then capture again
  await p.click("#nav-home");
  await p.click(".packcard");
  await p.click('role=tab[name="Settings"]');
  await p.waitForSelector("#c-render");
  await p.waitForFunction(() => document.querySelector('label[for="c-render"] .hint').textContent.startsWith("Opens each page in"));
  ok(!(await p.isChecked("#c-render")), "saving pages as they look is off by default");
  await p.check("#c-render");
  await shot("16-as-it-looks-setting", true);
  await p.click("text=Save changes");
  await p.waitForSelector("text=Saved. Build again");
  await p.click('role=tab[name="Overview"]');
  await p.waitForSelector("#editions");
  const edsThen = (await p.$$("#editions .items li")).length;
  await p.click("text=Capture again");
  await p.waitForFunction((n) => document.querySelectorAll("#editions .items li").length === n + 1, edsThen, { timeout: 120000 });
  await p.click('role=tab[name="Pages"]');
  await p.fill('input[aria-label="Find a page"]', "app.html");
  await p.click('.filelist li:has-text("app.html")');
  await frame.locator("text=Tap a bird to hear its song").waitFor();
  ok(await frame.locator("script").count() === 0, "the page is saved as it looked, built and without its scripts");
  await shot("17-as-it-looks-preview");
  await p.click('role=tab[name="Things to check"]');
  await p.waitForSelector("details.group");
  ok(!(await p.isVisible('details.group:has-text("Pages that show almost nothing")')), "no page is left empty");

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
  ok(await p.isVisible(".chip.stopped"), "a stopped capture says so");
  await p.waitForSelector("#kept-capture");
  ok(/files? (was|were) saved before it stopped/.test(await p.textContent(".done-hero")), "and what it had saved is kept");
  await shot("18-stopped-kept", true);
  await p.click("#go-on");
  await p.waitForSelector("#resumed", { timeout: 20000 });
  ok(/before it stopped/.test(await p.textContent("#resumed")), "going on starts from where it stopped");
  await shot("19-going-on");
  await p.waitForSelector("text=Nothing changed since the last capture", { timeout: 90000 });
  ok(!(await p.isVisible("#kept-capture")), "and finishes the capture, with nothing left over");

  // a book: what it says about itself, and only what it leaves out asked
  await p.click("#nav-home");
  await p.click('button.tile:has-text("EPUB")');
  await p.click("text=Choose an EPUB book…");
  await p.waitForSelector("#file-checks");
  const bookSays = await p.textContent("#file-checks");
  ok(bookSays.includes("It's called “The Seed Saver”") && bookSays.includes("It credits “Ada Writer”"), "a book's title and author are read from it");
  ok(bookSays.includes("2 chapters"), "and what it holds");
  ok(await p.isVisible('#lic-found button[data-use="CC-BY-SA-4.0"]'), "the licence its copyright page states is offered");
  ok(!(await p.isVisible("#f-attr")), "the credit it states is not asked again");
  await shot("20-book-check", true);
  await p.click('#lic-found button[data-use="CC-BY-SA-4.0"]');
  ok((await p.inputValue("#f-lic")) === "CC-BY-SA-4.0", "one click uses it");

  // a ZIM that states no licence (as current Wikipedia ZIMs): asked, then built
  await p.click("#nav-home");
  await p.click('button.tile:has-text("ZIM")');
  await p.click("text=Choose a ZIM file…");
  await p.waitForSelector("#file-checks");
  const zimSays = await p.textContent("#file-checks");
  ok(zimSays.includes("Its edition is 2021.06.2") && zimSays.includes("doesn't state its licence"), "a ZIM's edition is read and the missing licence named");
  ok(!(await p.isVisible("#f-name")) && !(await p.isVisible("#f-ver")), "a ZIM's own name and edition are not asked");
  await p.click('label.choice:has-text("Reference")');
  await p.click("text=Build the pack");
  ok(await p.isVisible(".err:has-text(\"Choose the licence it is shared under\")"), "the licence it leaves out is required");
  await shot("21-zim-check", true);
  await p.selectOption("#f-lic", "CC-BY-SA-4.0");
  await p.click("text=Build the pack");
  await p.waitForSelector(".done-hero", { timeout: 60000 });
  ok(!(await p.isVisible(".done-hero.fail")) && /Test ZIM file/.test(await p.textContent("h1")), `the ZIM builds with the licence given (${await p.textContent(".done-hero")})`);
  const size = await p.textContent("#size-stat");
  ok(!/^null$/m.test(await p.innerText("main")), "no stray 'null' on a pack with no videos");
  ok(/bigger|About the same size/.test(size) && !/smaller/.test(size) && /pack, from a .* ZIM file/.test(size), `a pack no smaller than its ZIM says so, with both sizes (${size})`);
  await shot("22-zim-built");
  await p.click('role=tab[name="Settings"]');
  await p.waitForSelector("text=Save changes");
  await p.click("text=Save changes");
  await p.waitForSelector("text=Saved. Build again");
  await p.click('role=tab[name="Overview"]');
  await p.click("text=Build again");
  await p.waitForSelector("text=Nothing changed since the last", { timeout: 60000 });
  ok(!(await p.isVisible(".done-hero.fail")), "saving a ZIM pack's settings keeps it building");

  // a newer copy of the ZIM: chosen in Settings, then added as an update
  await p.click('role=tab[name="Settings"]');
  await p.click("#choose-source");
  await p.waitForSelector("#new-source #file-checks");
  ok((await p.textContent("#new-source")).includes("small-ns5.zim"), "a newer copy of the file is read before it is used");
  await shot("23-newer-zim", true);
  await p.click("#use-source");
  await p.waitForFunction(() => document.querySelector(".head")?.textContent.includes("small-ns5.zim") && document.querySelector("#editions"));
  ok((await p.textContent(".head")).includes("small-ns5.zim"), "the pack is now made from it");
  const zEds = (await p.$$("#editions .items li")).length;
  await p.click("text=Build again");
  await p.waitForFunction((n) => document.querySelectorAll("#editions .items li").length === n + 1, zEds, { timeout: 60000 });
  ok(!(await p.isVisible(".done-hero.fail")), "and building adds what changed as the next edition");
  await shot("24-newer-zim-built");

  ok(errors.length === 0, `no errors in the page (${errors.join(" | ")})`);
  console.log(`\n${passed} checks passed`);
} finally {
  await browser.close();
  server.close();
  pics.close();
}
