# Wiki (H6): DeltOS's own

_2026-12-11, WebOS stage 42 onward. Commander, 2026-12-10: build our own tools
rather than wrap others where that is practical. Track H §7 names DokuWiki and
Wiki.js for H6; a wiki is a modest program, so DeltOS builds its own, and this
document is newer than Track H §7 for H6._

## 1. What it is

**Wiki** is pages that a class writes together: notes from a lesson, a project's
plan, a glossary, how-tos. Anyone who may read it opens it from DeltOS at
`wiki.deltos.lan`; anyone who may write edits a page in plain text with a few
marks (Markdown) and sees it laid out; every change is kept with who made it and
when, so any earlier version can be read and put back.

It is one small Rust program, `crates/deltos-wiki` (`deltos-wiki`), run as an
add-on like Video and music (`docs/media-hub.md`): one service, one static
program in a `FROM scratch` image, its pages in one SQLite file in its data
volume. Nothing is downloaded to build it and nothing from outside runs on the
box.

## 2. Who may do what

No sign-in of its own (`sign_in.method = "forward_auth"`): who is asking comes
only from `deltd`'s `X-DeltOS-*` headers (`addon-platform.md` §15). Decided
under delegation:

| Permission | Seeded to | Lets them |
|---|---|---|
| `wiki.read` | teacher, student | open the wiki, read pages, their history and earlier versions, search |
| `wiki.edit` | teacher, student | make and change pages, put an earlier version back |
| `wiki.manage` | teacher (secure only) | lock a page so only `wiki.manage` may change it, unlock it, remove a page (kept in history, can be brought back) |

`reach.requires = ["wiki.read"]`. Every change records the person's profile id
and the name `deltd` gave; that name is shown in history, never anything the
browser sent. A write must carry JSON and the app's own `Origin`, as in Video
and music.

## 3. Pages

- A page has a **title** (1 to 120 characters) and a **name** made from it
  for its address (`/p/<name>`: lower case letters, digits and `-`, from the
  title; another page with the same name gets `-2`, `-3`). Renaming a page
  keeps its name, so links to it keep working.
- The text is **Markdown** (CommonMark plus tables and strike-through), at most
  **256 KiB** per version. It is laid out on the box with `pulldown-cmark`;
  any HTML typed into a page is shown as text, never run; links go only to
  `http`, `https`, `mailto` and the wiki's own pages; pictures are not taken
  from other sites (an `img` from outside is shown as a link). `[[Title]]` is a
  link to the page of that title, drawn as "not written yet" when there is
  none, and following it offers to write it.
- **Edits never lose work.** The editor sends the version it started from; if
  someone saved in between, the save is refused (`409`) and the editor shows
  both, so the person can merge by hand.
- **History**: every version kept (who, when, a short note), readable, and any
  one put back as a new version. A removed page stays in history and can be
  brought back by `wiki.manage`.
- **Search**: titles and text, with SQLite's FTS5, words in any order.
- **Home**: the page named `home`, made on first start with a few lines on
  how to write a page.

## 4. Its data

`/var/lib/deltos/apps/wiki/data/data/wiki.sqlite` (the Compose `data` volume),
in backups. SQLite in WAL mode; damaged data stops the app with exit 65, as for
the base services (`box-radio-and-boot.md` §2.2), so it is not restarted over
and over. At most **20,000** pages and **200** versions kept per page (the
oldest go, never the first); a bound, not a measurement.

## 5. The bundle and checks

As for Video and music (`docs/media-hub.md` §6–§7): `system/addons/wiki/build.sh
ARCH OUTDIR`, the manifest `crates/deltos-apps/addons/wiki.toml`, the emulated
box (`run.sh --wiki BUNDLE`) installs the signed bundle, checks its
permissions joined the roles, opens it as a student over HTTP and as the admin
over HTTPS, writes a page, sees a stale save refused (`409`), searches, locks a
page (the student then gets `403`), refuses a write from another site (`403`),
restarts it with every version kept, checks it runs unprivileged, and removes
it. Putting a version back is checked by the tests and in Chromium.

Measured on the emulated 2 GB `aarch64` box (2026-12-11, VM recipe 372/372):

| What | Figure |
|---|---|
| The app's resident memory | 3,160 KiB |
| Its unit's memory | 0.9 MiB |
| Bundle | 4,761,600 bytes |
| Installed programs | 4,668 KiB |
| Data after the checks | 212 KiB |
| Install | 120 s (emulated, image load) |

As for Video and music these stay `provisional` until a real board, so the
manifest still says `open` and the fit check says "cannot tell".

## 6. Build order

| Stage | What |
|---|---|
| 42 | This design; `deltos-wiki` built and tested (pages, history, conflicts, search, locks, safe layout) |
| 43 | The bundle, the manifest, the emulated box |
| later | Pictures uploaded into the wiki; a page per class; DeltOS search asking the wiki |
