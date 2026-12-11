# Books (H11): DeltOS's own e-book and audiobook library

_2026-12-11. WebOS stages 44–46. Track H §19.1 asks for "E-book & Audio
Library (H11)": read, shelve and upload e-books, audiobooks in the same
library, and an OPDS feed so e-reader apps can browse the box. Built as our
own program, like Video and music and the Wiki (Commander, 2026-12-10)._

## 1. What it is

**Books** lists the e-books and audiobooks in folders the admin gives it from
drives, and lets anyone who may read them do so in the browser of any phone,
tablet or laptop on the box's network:

- an **EPUB** is read part by part in the page, with its own styles,
  pictures and fonts, bigger or smaller text and a dark page;
- a **PDF** opens in the browser's own viewer, in a tab of its own;
- an **audiobook** is a folder of sound files (MP3, M4A/M4B, AAC, Opus,
  Ogg, FLAC, WAV), played track after track in the browser's own player;
- an EPUB can also be **downloaded** whole, for an e-reader.

Each person's place in each book (the part and how far down it, or the track
and the second) is kept, so "Carry on" is theirs alone. Whoever may curate
hides a book from everyone else (the file on the drive is never changed).

It is one small Rust program, `crates/deltos-books` (`deltos-books`), run as
an add-on (`addon-platform.md`) at `books.deltos.lan`: one service, one static
program in a `FROM scratch` image, a 3.0 MB signed bundle. Nothing is
converted on the box and nothing from outside runs on it.

## 2. What opens, and what does not

| Kind | Endings | How |
|---|---|---|
| E-book | `.epub` (EPUB 2 and 3) | read on the box, part by part (§3) |
| Document | `.pdf` | the browser's own viewer, by byte range |
| Audiobook | a folder holding `.mp3`, `.m4a`, `.m4b`, `.aac`, `.opus`, `.ogg`, `.oga`, `.flac`, `.wav` | one book per folder, its files the tracks in the order a person expects ("Part 2" before "Part 10") |

Books a person may have expected to open (`.mobi`, `.azw`, `.azw3`, `.kfx`,
`.djvu`, `.cbz`, `.cbr`, `.fb2`, `.lit`, `.doc`, `.docx`, `.odt`, `.rtf`) are
**listed but greyed**, saying to make them an EPUB or a PDF on a computer
first. An EPUB that cannot be read (not a zip, no package, no pages) is listed
with why. A phone's browser that has no PDF viewer downloads the PDF instead.

## 3. Reading an EPUB, safely

The box reads the book's package (`META-INF/container.xml`, the OPF) for its
title, author, language, cover and reading order, and names each part from
the EPUB 3 navigation document or, failing that, the EPUB 2 NCX. What it reads
is kept in memory until the file changes.

A part is served at `/read/<book>/<path inside the zip>`, so the book's own
relative links, styles and pictures work as written. **Nothing in a book
runs:**

- only a book's pages, styles, pictures, fonts and sound are served from
  inside it (by ending); scripts and `META-INF` never are;
- every file from inside a book carries a policy with **no script source at
  all** (`default-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self'
  data:; font-src 'self' data:; ...`), so even opened on its own, nothing in
  it runs on the app's origin;
- the reader shows it in a frame sandboxed with `allow-same-origin` only (no
  `allow-scripts`), so the page can size the text, darken the page and
  remember how far down the person is.

An entry is read whole into memory, at most 32 MiB, and a book of more than
20,000 files is refused (bounds against zip bombs, not measurements).

## 4. Folders from drives, by kind

Video and music took the first two kinds of drive folder, `video` and
`music` (`media-hub.md` §4a). Books adds `books`, and each add-on now says
which kinds it reads: the manifest's `run.folders` (decided under
delegation), each one of `deltos_apps::manifest::FOLDER_KINDS` and only with
the `removable_storage` device; left out, `video` and `music`. shelld refuses
a kind the add-on does not read (`set_addon_folder`), makes only its kinds'
folders under its `drives` volume, and its add-on listing carries
`folder_kinds`, so Box settings → Add-ons offers "Add as books" for Books and
"Add as video" / "Add as music" for Video and music.

Books reads `/books/books/<folder>` (its `drives` volume at `/books`).

## 5. Who is asking

No sign-in of its own (`sign_in.method = "forward_auth"`): `deltd` lets
through only people holding `books.read` and says who they are in the
`X-DeltOS-*` headers (`addon-platform.md` §15).

| Permission | Seeded to | Lets them |
|---|---|---|
| `books.read` | teacher, student | open the app, read, listen, download EPUBs, keep their place |
| `books.curate` | teacher (secure only) | hide and show books for everyone, over HTTPS only |

A write (`PUT /api/place`, `PUT /api/hidden`) must carry JSON and an `Origin`
that is the app's own host as `deltd` forwarded it.

## 6. Its data

`/var/lib/deltos/apps/books/data/data/state.json` (the Compose `data`
volume), in backups: what the curator hid and each person's places (at most
500 per person, the oldest go first). The books stay on the drives.

## 7. Measured, not guessed

The VM recipe (`system/tests/vm/run.sh --books BUNDLE`, a `library/` folder
with an EPUB and an audiobook beside it) installs the signed bundle on the
emulated 2 GB `aarch64` box, checks its permissions joined the roles and that
it reads only books folders, puts the library on the USB stick, refuses it as
video, gives it as books, opens Books as a student over HTTP and as the admin
over HTTPS, lists the shelf, reads a part (its policy with no script source),
plays a track by byte range, keeps a place for the student only, refuses a
write from another site, hides and shows over HTTPS, restarts with the place
kept, ejects the stick, measures the app and removes it.

Measured 2026-12-11 (run with Video and music, 374 of 376; the two misses
were the check's own field order for the saved place, fixed since, while the
place itself was kept and survived the restart):

| Figure | Value |
|---|---|
| The app's program, resident | 1,852 KiB |
| Its unit's memory (systemd) | 970,752 bytes |
| Its programs installed | 2,980 KiB |
| Its data after the checks | 12 KiB |
| The signed bundle | 3,031,040 bytes |

They stay `provisional` until a real board, so the manifest says `open`.

## 8. Build order

| Stage | What |
|---|---|
| 44 | `deltos-books` built: the shelf, reading EPUBs safely, PDFs, audiobooks, places, hiding, its page (10 tests; its screen checked in Chromium) |
| 45 | Folder kinds per add-on (§4); the bundle, the manifest, the emulated box (§7) |
| 46 | The OPDS feed for e-reader apps (§9) |
| later | Uploads through the licence check (Track H §19.1); a public-domain starter pack; DeltOS search asking the library |

## 9. Next: the OPDS feed (stage 46)

Track H §19.1 wants an **OPDS** catalogue so e-reader apps and e-ink devices
browse the box directly. Those apps cannot open an add-on through DeltOS's
one-time code and door cookie; most send HTTP Basic sign-in instead. The plan,
to be built as its own stage:

- the manifest may name **open paths** (`reach.open_paths = ["/opds"]`) that
  `deltd` forwards **without a session and with no `X-DeltOS-*` headers at
  all**, so the add-on sees an unknown visitor;
- a person makes a **reader key** in Books while signed in (shown once, kept
  hashed, listed with when it was last used, each one ended by its owner),
  and the e-reader app signs in to `/opds` with it;
- keys end after 90 days, and whoever curates can end them all; until
  `identityd` can be asked whether a person still exists, a removed
  person's keys live until then (to be closed with that call);
- the feed carries only what the key's owner may read (nothing hidden), as
  OPDS 1.2 Atom, EPUBs and PDFs as acquisitions.

Plain HTTP carries the key in the clear on the box's own Wi-Fi (WPA2); it
opens reading only, and ends when its owner says so.
