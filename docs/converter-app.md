# The converter app (Wax Service Shell for the desktop)

The point-and-click front end of the Wax Service Shell (WSS): capture a
website or convert a ZIM, EPUB, PDF or folder of web pages into a `.wax`
pack, watch it happen, look through the result the way a DeltOS box will
show it, and keep packs ready for DeltOS. Commander, 2026-12-04: websites
first, so clean packs and content are ready to review on DeltOS once it is
done; the converter UI is expected to be the bigger, more used piece.

Built in `crates/wss-desktop` (everything the window does, tested) and
`crates/wss-desktop-app` (the Tauri window, outside the workspace like the
Delt reader's). The engine is `crates/wss-core` unchanged in what it writes:
the same recipe through the window and through `wss --recipe` gives the same
bytes.

## 1. How it is put together

```text
window (ui/: plain HTML/CSS/JS, no build step)
  │ call(cmd, args) ── Tauri invoke, or POST /call/<cmd> on the dev server
  ▼
wss-desktop::Studio
  ├─ projects/<id>/project.json, wss.toml (the CLI's own recipe), build/
  ├─ builds on their own thread, observed through wss_core::progress
  └─ library/ ── an embedded Delt reader (delt-desktop) whose library
                 folder holds the finished packs; previews go through
                 deltlib's pack zone on the deltpack: scheme, as on a box
```

* **One command surface.** The window calls `Studio::call` with a command
  name and JSON arguments; errors come back as plain sentences. The Tauri
  window adds only the file dialogs and the `deltpack:` scheme. The
  development server (`examples/studio_dev.rs`) forwards the same calls over
  HTTP on 127.0.0.1, so the real page runs in a browser for screenshots and
  the browser check.
* **Live progress without changing the output.** `wss-core` gained
  `convert_observed` / `refresh_observed` and `importers::web::probe`
  (`src/progress.rs`): phase changes, one event per URL taken off the crawl
  queue (saved, already saved, or skipped with the reason also written to
  the report), page-limit reached, and entries written while building. An
  observer can stop the conversion between pages or entries; nothing is left
  at the output path. Observed or not, the pack's bytes are identical
  (tested). The window polls a few times a second and receives only rows
  newer than the last one it has.
* **Review is the box's own serving.** A finished pack is moved into the
  embedded reader's library folder and previewed through
  `deltlib::packzone::serve`, the code `deltd` runs, with the same headers
  and sandbox. What looks right here is what a box serves.

## 2. Screens (stage 1)

| Screen | What it does |
|---|---|
| Home | A web address bar first (the main job), then four tiles for files (ZIM, EPUB, PDF, folder), then every pack with its state. |
| Capture a website: 1 Check the site | Reads robots.txt and the start page only and says, in words, what will be captured: start page, the part of the site followed, page and depth limits, pace, whether the site has crawler rules, how many links will be followed and how many go to other sites. "Change what's captured" opens the crawl settings (part of the site, most pages, clicks deep, pause, addresses to skip) and checks again. |
| 2 About the pack | Name (starts as the site's title), kind of content (the six contract categories in plain words), licence (the builder's allowlist in plain words, or typed in), credit line, edition (CalVer), language (starts as the site's own), which boxes can use it. Nothing required is pre-chosen: the form refuses until category, licence and credit are given. |
| 3 Capture | Live: the four steps (site rules, capture pages, fix links, compress and index), a progress bar, pages saved / waiting / skipped / downloaded, and the newest addresses with their result, filterable to saved or skipped. Stop at any time. |
| A pack's Overview | Searchable pages, files, pack size and how it compares with what was read (said honestly when a small site grows from the search index and dictionary), and "Things to check": every kind of item not carried or not working offline, counted, in plain words. Mark as reviewed; capture or build again. |
| Preview | The pack in a sandboxed frame through the pack zone, with back and start-page buttons and the current address. |
| Pages (stage 2) | Every file in the pack beside the preview: Pages, Pictures or Everything, a find box, each row with its title and address; the preview shows the chosen page through the pack zone, with the address it is on now (from the reader's own record of what it served, since a frame on another origin cannot be read). |
| Things to check (stage 2) | Every link and file each page uses, checked against the pack as the pack zone serves it (root-relative at the pack's own host, contract §8): links inside the pack that lead nowhere (pictures and styles first), each address the capture reached but did not keep with its reason from the import report, and other sites linked to, most-linked first. Each lists the pages that hold it (up to 20, the count exact), and a page opens in Pages. |
| Search (stage 2) | The pack searched the way DeltOS searches it (the reader's own search over this pack only), each hit opening in Pages. |
| Editions (stage 3) | Every edition since the pack was last built from nothing, newest first, each with its number and what changed ("2 files changed, 1 new; a box that has the last edition downloads 54 KB"). The newest update can be undone (pressed twice), which puts the pack back byte for byte, with that edition's report and number. |
| Save for a box (stage 3) | Copies the pack to a folder or USB drive, signed first when a signing key (a minisign key file, its password typed each time and never kept) is chosen; says plainly when it is unsigned, since a box takes only signed packs from a drive. Warns when the pack is not marked reviewed. |
| Your notes (stage 3) | Free text per pack, saved as it is typed. |
| Capture settings (stage 4) | Under "Change what's captured", besides the part of the site, limits, pace and skipped addresses: **Leave out scripts** (scripts taken out of pages, their `<noscript>` fallback shown, script files not fetched), **Also start from the site's page list** (its sitemap, within the same part of the site; the site check says how many pages it lists) and **Also save pictures and styles from these sites** (named file hosts; their files are kept under `_sites/<host>/`, their own robots.txt obeyed, their pages never followed). |
| Things to check, stage 4 | Each other site that pages load files from has **Save files from this site too**, which adds it to the file hosts for the next capture. **Pages that show almost nothing**: fewer than 8 words, or a page that says it needs JavaScript, so its content is built by scripts and the pack holds an empty shell. |
| Settings (per pack) | The same form plus the crawl settings, the path of the recipe file, delete. |
| Settings | Dark (default), light or match the computer; colour-blind colours; where packs are kept. |

Pack states, each with a dot and a word: Not built yet, Building, Needs
review, Ready for DeltOS, Didn't finish, Stopped.

Laws of UX applied on purpose: one obvious first action (Hick's law); a URL
bar and file tiles people already know (Jakob's law); numbered steps and a
phase bar (goal-gradient); an answer to every action within a few hundred
milliseconds and the work shown as it happens (Doherty threshold); the crawl
settings behind a disclosure (Tesler's law, progressive disclosure); 44 px
targets (Fitts's law). Look and tokens are the WebOS shell's.

## 3. Decisions made here (under delegation, reversible)

* **A separate app, sharing the reader underneath.** The converter is its
  own window (`lan.deltos.wss`, "Wax Service Shell"), not a mode of the Delt
  reader: the two serve different people (makers versus readers). It embeds
  the reader's core for previews, so there is one serving path.
* **The "reading pack" requirement preset: 64 MiB memory, 64 MiB free space
  beside the pack, any processor.** Contract §2.3 makes these required with
  no default, and no source states them. 64 MiB is what every real pack in
  the box end-to-end check was built with (`docs/e2e-check-2026-11-29.md`);
  static pages need no running service of their own, so this never shuts a
  box out. The contract's minimum spec (2 GB / 32 GB) was **not** used: `min_storage_bytes` is
  space needed *beyond* the pack, which `deltos-shelld` compares with free
  space (`docs/shelld.md` §7.2), so 32 GB would refuse the pack almost
  everywhere. "Set it myself" gives the three fields directly.
* **Edition starts as this month's `.1`** (`YYYY.MM.1`), visible and
  editable; a newer edition needs a higher number (contract §11).
* **One pack per project, named by the project's id**, in the library
  folder; building again replaces it only once the new build has finished,
  so a stopped or failed build keeps the last good pack.
* **A project left "Building" by a closed app is marked Stopped** when the
  app opens again.
* **"Capture again" is an update of the pack** (`wss refresh`): only what
  changed is appended, a box downloads just that, and it can be undone. An
  unchanged source writes nothing and keeps the review. "Build from nothing"
  (in the pack's Settings) rebuilds in full but **keeps the pack's identity**
  (its `archive_uuid`), so a box takes it as a newer edition of the same pack;
  it is also used automatically when the pack holds the most parts a pack can
  (64, SPEC §5.1).
* **Editions are numbered for the person**: an edition that changes anything
  gets the next CalVer number (`2026.12.1` → `2026.12.2`, a new month starts
  at `.1`), shown in the form, unless they already typed a newer one.
* **Audio and video are carried as they are** (stage 6), in ZIMs, websites
  and folders: stored verbatim (`compression = "none"`), never re-encoded,
  and served in byte ranges so a player skips ahead without the whole file.
  A ZIM "with videos" was coming out without them. The overview says how
  many videos and sound files a pack has and how much of it they are, and
  Pages has a "Video and sound" filter.
* **No page limit on a website capture** (stage 7). The 1,000-page,
  8-click default was never a format limit (a pack has none; SPEC uses u64
  offsets and a SQLite index): it guarded against sites that make up
  addresses forever. A trap guard does that job now (500 query versions of
  one path, a folder repeated a fourth time, paths past 1,024 characters),
  so a site of any size is captured whole. A limit can still be set per
  pack and is reported when reached, as is anything the guard stops. The
  pause between requests stays (1 s, or longer when the site's robots.txt
  asks), because it is what keeps a big capture from hammering the site.
* **Signing happens when the pack is saved for a box**, not at every build,
  and the key's password is asked each time and never stored. Updates and
  undo remove the old signature, which no longer matches.

## 4. Stages

1. **Website first (done, PR #55).**
2. **Review (done, PR #56):** every page and file in the pack, filterable and searchable;
   problems you can click through (each address not saved with its reason,
   links to other sites with the pages that hold them, links inside the pack
   that lead nowhere); search the pack as DeltOS will; notes per pack.
3. **Manage packs (done, this stage):** capture again as an *update* (`wss refresh`: only what
   changed, undo), sign, export to a folder or drive for a box, and the file
   sources' own screens (ZIM, EPUB, PDF, folder already build through the
   same form).

**Capture gaps found by the website review thread (2026-12-04), to fold into
stages 2–3**, confirmed with `wss` on `main` against a local mock site:

* ~~Pictures in inline `style="background-image:url(…)"` are neither captured
  nor rewritten.~~ Fixed in stage 2: `refs.rs` reads and rewrites `url()` in
  `style` attributes.
* Scripts an app loads later (dynamic `import()`, bundler chunks) are not
  captured, only those named in the HTML.
* Wanted, in order: a "leave out scripts" option with a check that pages
  still show their content; "save the page as I see it" through a headless
  browser (including `#…` views); named extra hosts for pictures (offered
  from the report's most-linked other sites as tick boxes); a plain stop when
  a crawl is redirected to a sign-in page (stage 2: the site check says so
  when the start page sends visitors to sign in); ~~a `robots.txt` served as
  an HTML page treated as no rules~~ (stage 2), and content sniffed when a type label is wrong;
  starting from `sitemap.xml` with the page count shown first; entering the
  source and licence when they live on another page.
* Real first targets suggested: a design gallery under MIT and a
  cheat-sheet site under GPL-3.0; a PhET ZIM through the ZIM import.

**Closed in stage 4 (2026-12-04):** leave out scripts; named extra hosts
for pictures, offered from the other sites pages load files from; a
redirect to a sign-in page anywhere in a crawl is skipped and said plainly
(the start page stops the capture); a page served as plain text or bytes is
read as a page; starting from `sitemap.xml` (or robots.txt's `Sitemap:`
lines, following sitemap indexes, compressed ones not read) with the page
count shown first. **Still open from the review:** scripts an app loads
later (moot for pages saved as they look, stage 10) and `#…` views of one
page. The licence on another page was closed in stage 11.

6. **Video and sound (done, this stage):** carried verbatim everywhere,
   counted on the overview with their share of the pack, a "Video and
   sound" filter in Pages, and a video or sound file chosen there keeps its
   own address in the preview.

7. **No page limit (done, PR #61):** limits off by default, the trap
   guard, a depth limit that is reported instead of silently skipping.
9. **Smaller videos (done, this stage):** "Make videos smaller" in a pack's
   Settings (off by default; 360, 480 or 720 lines, 480 suggested). WebM
   becomes VP9 + Opus and MP4 becomes H.264 + AAC in the same container, so
   names and links do not change; the original stays when the copy would
   not be smaller; a video ffmpeg cannot read is kept and counted as
   `transcode_failed` (added to contract §11). Works for ZIMs (zim2wax),
   websites and folders. Output is bit-exact, so the same video gives the
   same bytes and capturing again does not see it as changed (tested).
   The overview says how many were made smaller and what that saved.
8. **Big files streamed (done, PR #62):** a file of 8 MiB or more that
   is not a page or stylesheet is never held in memory. A website's is
   written straight to the staging folder as it downloads, a folder's is read
   from the folder when the pack is written. No size limit on such files but
   the disk. Measured 2026-12-04, a 400 MiB video, release build: peak memory
   **1,209 MiB before, 89 MiB after** (folder), 89 MiB from a website (which
   refused it before, over 256 MiB). Pages and stylesheets over 256 MiB are
   still refused, since they are read whole to find their links.
10. **Pages saved as they look (done, this stage):** "Save pages as they
   look" in what's captured (off by default). Each page is fetched as
   before, then opened in a headless Google Chrome, Microsoft Edge or
   Chromium already on the computer (found as `$WSS_BROWSER`, else in the
   usual places; not bundled, Firefox cannot hand the finished page back),
   given up to 10 s of the browser's own clock for its scripts, and what it
   then holds is saved **without its scripts or `<noscript>` text**, marked
   UTF-8. Its links, pictures and styles are followed as usual, so a site
   whose links are made by scripts is now crawled at all. The browser runs
   with a fresh empty profile (none of the person's sign-ins), no sound,
   sandboxed except as root on Linux. A page the browser cannot show is kept
   as the site sent it, scripts and all, and listed ("not rendered", in the
   import report only: no §11 code, since the page is carried whole). The
   site check counts the start page's words as sent and as shown, and when
   a page builds itself with scripts offers this in one click; Things to
   check points to it from "Pages that show almost nothing". Asking for it
   with no browser found is refused in words.

11. **What the site says about its licence (done, this stage):** the
   site check reads the start page (as it looks, when it builds itself)
   and, when that names no licence packs carry, up to two of its licence,
   copyright, legal, terms, credits or about pages (robots.txt obeyed,
   same pace). "About this pack" then shows each statement in the site's
   own words with the page it is on, and a button to use it; the `©` or
   "Copyright" credit likewise. **Nothing is filled in until the person
   clicks** (contract §11: WSS never chooses a licence). Only a statement
   naming exactly one licence on the pack allow list gets a button: a
   non-commercial or no-changes licence, "GPL" with no version or "or
   later", and "All rights reserved" with no licence are shown with the
   reason and "ask the owner". "Licence stated on another page?" reads any
   page the person gives (`wss_core::importers::licence`,
   `web::read_licence_page`).

12. **A stopped capture goes on where it stopped (done):** a
   website capture keeps what it has saved, and its list of addresses still
   to visit, in the project's `build/capture/` folder (the staging area as a
   kept SQLite file plus big files, and `capture.json`), with a checkpoint
   every 20 seconds and whenever it is stopped. Stopped, failed, or cut off
   by the app closing or the computer turning off, the pack's overview says
   how many files were saved and offers **Go on with the capture** or
   **Start over**; Capture again goes on too. Rows saved after the last
   checkpoint are cut on resume, so what is kept always matches the list.
   Going on needs the same start address and the same crawl settings
   (the pause and timeout may change); otherwise the capture starts from the
   beginning. Once the crawl is done the rest of the build runs on a copy,
   so a stop while compressing goes on without fetching anything. Tested to
   write a pack byte-identical to a capture never stopped, fetching each
   page once across both runs. The folder is removed once the pack is
   written. CLI: `wss convert|refresh --work-dir DIR`.

13. **What a file says, before converting it (done):** after a
   ZIM, EPUB, PDF or folder is chosen, the app reads what it states about
   itself (`wss_core::check::check_file`: name, licence, credit, language,
   a ZIM's edition from its `Date`, what it holds, from a ZIM's `Counter`
   metadata without walking it) and anything that would stop it converting
   (a book with DRM, a ZIM with no date or main page, a folder with no start
   page). What the file states goes into the pack as it is, so the form asks
   only for what it leaves out, and requires it. **This fixes Wikipedia
   ZIMs, which state no licence:** the app used to throw away the licence
   and credit for every ZIM, so such a ZIM could not be built from the
   window. Words about a licence found inside the file (a book's copyright
   pages, a PDF's XMP rights and first and last pages, a folder's `LICENSE`
   or about page, a ZIM's description) are shown with a **Use** button, as
   for websites; nothing is chosen until clicked. A ZIM's maker written as
   "N/A" is pointed out, since the pack keeps what the ZIM says.

14. **A ZIM's conversion shown as it goes, and stoppable (done):** a ZIM used to be one silent "Building" step, which for a whole
   Wikipedia (many hours) looked stuck and could not be stopped. `zim2wax`
   now tells a watcher each step (`convert_watched`, `Watch`, `Step`):
   reading the directory (entries of the total), the dictionary sample,
   writing content (entries of the total), redirects and finishing, and
   asks every 256 entries whether to stop; a stop leaves nothing at the
   output path. The window shows the counts with a bar and, once there is
   enough to go on (10 s and 2% in), about how long is left. The same bytes
   with or without a watcher (tested); `zim2wax::convert` on a box is
   unchanged.

15. **A newer copy of the file, added as an update (done):**
   a pack made from a file or folder says, in Settings, which one it is
   made from and offers **Choose a newer ...**: the file is read first (the
   same check as stage 13), then **Use this file** points the pack at it
   (`set_source`, the same kind of source only). The next build adds only
   what changed, as the next edition of the same pack, so a box downloads
   the difference: next month's Wikipedia ZIM becomes an update, not a new
   pack. A newer ZIM keeps its own date as the edition, so the pack says
   which ZIM it holds. Found and fixed on the way: the app wrote the pack's
   name and edition into a ZIM's recipe, which `zim2wax` refuses, so every
   ZIM build from the window failed (stage 13 fixed the first build; Build
   again, an update and Build from nothing now leave out what a ZIM states
   itself, `for_source`).
16. **Your publisher key, and boxes that trust it (done, this stage,
   2026-12-06):** Commander decided one DeltOS publisher key, made by the
   publisher in this app. Settings → **Your publisher key**: made once with
   a password of at least 10 characters (minisign, the secret half locked
   with it in the app's data folder, `publisher/`, owner-only; never made
   again over an existing one, since boxes trust it), its public key shown
   with **Copy the public key**, and **Save a copy of the key** to a folder
   or stick. **Save for a box** then signs with it by default, asking its
   password each time (never kept). On the box, Box settings → Packs →
   **Trusted publisher** takes the pasted public key (`trust_pack_key`,
   password asked again; `docs/shelld.md` §7.3), and from then on the box
   installs packs that key signed. Installers are published as a GitHub
   Release on a `wss-v*` tag, with `docs/install-converter.md` (download,
   the unsigned-app warning on each system, a first Wikipedia ZIM, the key)
   as its notes.
17. **Fixes from Commander's first Windows test (2026-12-07):**
   * **Save for a box** opens the computer's own **Save** dialog with the
     pack's name filled in (`pick("save")`, export `file`), so a name can be
     typed; `.wax` is added when left off. Windows' folder picker had
     refused a typed name.
   * **The size figure** is measured from the two files each time the pack
     is shown (`project.sizes`), names both sizes, and says "smaller" only
     when the pack is at least 1% smaller; a ZIM's pack, which is about the
     same size (a ZIM is already compressed; the pack adds search and
     passages), says so. Sizes use the computer's own units (Windows: 1 KB
     = 1,024 bytes), so they match its file windows. A stale "2% smaller"
     for a bigger pack, as Commander saw, could not be made to happen here
     (Linux): the figure matched the file in every step tried; measuring the
     files at display time removes any way for it to be stale.
   * **`.wax` on Windows** is also the old Windows Media "audio redirector"
     extension, so Explorer called a pack a "Windows Media Audio Shortcut".
     The installers now register `.wax` as **DeltOS pack** (Tauri
     `fileAssociations`), so Explorer names it that, with the app's icon.
     The format keeps its name (renaming it is Commander's call, and not
     needed for this). Opening a pack this way opens the app.
   * A stray "null" under a pack with no videos is gone.

## 5. Open, not invented


* **ffmpeg is not bundled** with the installers (**decided by Commander,
  2026-12-06**: not unless the project makes its own encoder): "Make videos
  smaller" needs it installed (or `WSS_FFMPEG`), and says so in words when
  it is missing.
* **Smaller video settings are not measured on real lectures yet**: CRF 26
  (H.264) and 36 (VP9) were chosen as common defaults; quality and size on
  real medical videos, and encode time on a normal laptop, still to measure.
* **Checking a byte range**: a pack's checksum covers a whole file, so the
  parts a player asks for are not checked one by one (`deltlib` NOTES).

* **The icon set** (contract §13.2): the window uses the WebOS shell's
  placeholder line icons and the Delt reader's placeholder app icon.
* **Losing the publisher key**: a box trusts one key; a publisher who loses
  theirs (and the copy) makes a new one and pastes it on each box again.
  There is no recovery and no second key, by design.
* **An update's fixed cost**: each appended update carries its own index and
  search tables, about 50 KB whatever changed. Nothing on a large pack; on a
  very small site an update can be most of the pack's size. Measured on the
  browser check's 16-file site, not on real sites yet.
* **Sites behind a login** are not captured (`wss-core` NOTES, "Not yet");
  pages built by scripts are, with "Save pages as they look" (stage 10).
  Still not: a page's `#…` views, and anything that needs a click or a
  scroll to appear. The browser loads each page and its files itself, beside
  the crawl's own paced requests; it is not held to the crawl's pause.

## 6. Checks

* `cargo test -p wss-desktop`: the whole website flow through `Studio::call`
  against a local site (check, refuse an incomplete recipe, build, live
  rows, result, preview through the pack zone, reviewed, build again,
  delete), looking through a finished pack (files, the link check, the
  report, search), capturing again as an update, an unchanged site, undo,
  building from nothing as the same pack, saving signed and unsigned, notes,
  stopping halfway, a closed app's build, bad ids and calls.
* `cargo test -p wss-core`: observed builds write the same bytes, every URL
  is reported, a stopped build leaves nothing, the site check.
* `crates/wss-desktop/tests/ui-e2e/run.sh`: the real page in Chromium through
  the development server, 70 checks from an empty home through Pages,
  Things to check and Search, a changed site captured again as an update and
  undone, notes, saving for a box, the sitemap noticed, a page only scripts
  would fill offered and then saved as it looks, pictures from another site added and captured, a real WebM video and Ogg
  sound file (made by ffmpeg) opened from the pack, the video skipped ahead
  with the box answering in parts (206), to a stopped
  capture, no page errors. `SHOTS=<folder>` also saves screenshots.
* The Tauri window builds on Linux (WebKitGTK), and `.deb` installers build
  there. Windows and macOS installers come from
  `.github/workflows/converter-app.yml` (stage 5): its first full run
  (2026-12-04, run 47289997116) built all three, Windows `.msi`/`.exe`
  12 MB, macOS `.dmg` 13 MB, Linux `.deb`/`.AppImage` 92 MB zipped. Not yet
  opened on a real Windows PC or Mac.

## 7. Installers (stage 5)

`.github/workflows/converter-app.yml` builds the window on Windows (`.msi`
and a setup `.exe`), macOS (one `.dmg` for Apple silicon and Intel) and
Linux (`.deb`, `.AppImage`), on request, on a `wss-v*` tag and on pull
requests that touch the app, and keeps them 30 days on the run's page. How
to install each, including opening an app that has no Apple or Microsoft
certificate yet: `crates/wss-desktop-app/README.md`.

Found while doing this: **no desktop app had built on Windows since the
box's sign-in service (2026-11-21).** `deltlib` links `deltos-identity`,
whose box socket client used Unix sockets and `getpwnam` unconditionally,
and the fleet's disk-space call used `statvfs`. Both now have Windows
stand-ins (the desktop apps never reach a box service); checked with
`cargo check --target x86_64-pc-windows-msvc`. **Signing the installers**
with Apple and Microsoft certificates needs accounts with them and is not
decided here.
