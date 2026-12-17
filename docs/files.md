# Files: each person's own storage on the hub

_2026-12-17, WebOS stage 48 onward. Commander, 2026-12-16: the hub gives every
person their own space, with cloud storage among its services; 2026-12-17:
"lets continue" with cloud storage next (`docs/webos.md` §8, the Hub review).
Commander, 2026-12-10: build our own tools. Track H §6 names Nextcloud for H5;
this document is newer than Track H §6 for H5._

## 1. What it is

**Files** is where a person keeps their own files on the hub: homework,
photos, a project's documents, a video they made. They open it from DeltOS at
`files.deltos.lan`, put files in from any phone, tablet or laptop on the hub's
network, keep them in folders, open or download them again from any other
device, and hand a file or folder to someone else on the hub with a link.
Nobody else sees a person's files unless they are given a link.

It is one small Rust program, `crates/deltos-files` (`deltos-files`), run as an
add-on like Wiki (`docs/wiki.md`): one service, one static program in a
`FROM scratch` image; the list of files in one SQLite file and the files'
bytes as plain files beside it, both in its data volume. Nothing is downloaded
to build it and nothing from outside runs on the box.

## 2. Who may do what

No sign-in of its own (`sign_in.method = "forward_auth"`): who is asking comes
only from `deltd`'s `X-DeltOS-*` headers (`addon-platform.md` §15), and the
person's profile id is the owner of everything they put in. Decided under
delegation:

| Permission | Seeded to | Lets them |
|---|---|---|
| `files.use` | teacher, student | their own files and folders; links they make; opening a link someone gave them |
| `files.manage` | nobody but `admin` (secure only) | see each person's use, set the limit for everyone and for one person |

`reach.requires = ["files.use"]`, so Guest, which holds neither, never opens
Files: a walk-in visitor has nowhere to keep files and nothing to come back
to. An admin gives Files to another role in Box settings → Roles as for any
permission.

A change must carry the app's own `Origin` (as in Wiki); a file's bytes are
sent as `application/octet-stream`, everything else as JSON.

## 3. Files and folders

- A person's files are **theirs alone**: every call answers only for the
  profile `deltd` named. Another person's file is `404`, never `403`, so
  nothing tells anyone that it exists.
- **Folders** nest; a name is 1 to 200 characters, no `/`, `\`, control
  characters, and not `.` or `..`; two things in one folder never share a name
  (a second upload of `essay.pdf` becomes `essay (2).pdf`).
- **Rename, move** (never into itself), **delete**. Deleting puts the file or
  folder in the **Bin**; the Bin can be emptied, one item taken out of it
  for good, or an item put back where it was (into the top if that folder is
  gone). The Bin empties itself of anything over **30 days** old. What is in the
  Bin still counts against the person's limit, as it does elsewhere, so the
  page says so beside the Bin.
- **Opening a file**: pictures (PNG, JPEG, GIF, WebP, AVIF), PDF, video and
  sound a browser plays (MP4, WebM, MP3, M4A, AAC, Ogg, Opus, FLAC, WAV) and
  plain text open in the browser, by byte range so video seeks. **Anything
  else is only downloaded** (`Content-Disposition: attachment`, as
  `application/octet-stream`), and every file is sent with `nosniff` and a
  policy that runs no script and loads nothing else
  (`Content-Security-Policy: default-src 'none'; img-src 'self';
  media-src 'self'; style-src 'unsafe-inline'; sandbox`, without `sandbox` for
  PDF, which a browser's viewer would refuse), so an HTML or SVG file someone
  put in cannot run on the hub's address.

## 4. Putting files in

A file goes up **in parts of at most 8 MiB**, each its own request:

1. `POST /api/uploads` with the folder, the name and the size. The space is
   checked and **held** for it now (§5), so a big file is refused before a byte
   is sent, not at the end.
2. `PUT /api/uploads/{id}?at=N` with each part in turn; a part that does not
   start where the last ended is refused with where it should start.
3. `POST /api/uploads/{id}/done` once every byte is there; the file appears
   in the folder.

This is because `deltd` waits at most 60 s for an add-on to answer
(`addon-platform.md` §15) and a phone on a busy classroom Wi-Fi can take far
longer than that for one large file; parts also mean **an upload that is cut
off goes on where it stopped**: the page keeps the upload's id with the file's
name, size and date, and offers to carry on when the same file is chosen
again. An upload nobody finishes is dropped after **24 hours** and its space let
go.

## 5. Limits and the box's room

- Each person has a **limit**: the **default limit** for everyone (decided:
  **1 GiB** on a new box, a bound chosen to fit thirty people on the 32 GB
  minimum box beside its packs, not a measurement) or one set for them alone.
  What counts: every file they keep, what is in their Bin, and uploads they
  have started and not finished.
- Whatever the limits say, Files **never fills the box**: an upload is refused
  when it would leave less free than the **reserve**, the smaller of 2 GiB and
  10% of the disk Files' data is on, so packs, backups and updates always have
  room. The page then says the hub is full, not that the person is.
- The admin, with `files.manage` over HTTPS, sees in Files' own **Manage**
  page: the box's disk (size, free, the reserve), the default limit, and each
  person who has used Files with what they use, how many files, and their
  limit; and sets the default and any one person's limit (or puts them back
  on the default). A limit lower than what a person already keeps takes
  nothing away: they can open and delete, but put nothing more in until they
  are under it.
- Box settings opens Files from Add-ons, as for every add-on; nothing of Files
  is in `deltd`, `identityd` or `shelld`.

## 6. Links

A person makes a **link** to one of their files or folders and gives it to
someone (says it, sends it, puts it in a wiki page). Anyone who may open
Files on the same hub can open the link: **read and download only**, a shared
folder with its folders inside. `deltd` lets a browser into an add-on only
through DeltOS (`addon-platform.md` §15), so a link opens in a browser that
has opened Files from DeltOS, and Files' Links page has a box to paste one
into. The link is 128 random bits, kept hashed; the
owner sees their links, with what each points to, and can **stop** one; a
link stops by itself when what it points to is deleted. Links are not opened by
anyone outside the hub's people (Guest does not hold `files.use`).

Decided under delegation: link to people on the hub, not to a class or named
people yet, because `deltd` tells an add-on only who is asking, not who is in
which class; sharing with a class waits for that (§9).

## 7. Its data

`/var/lib/deltos/apps/files/data/data/` (the Compose `data` volume):
`files.sqlite` (WAL) and `blobs/<2 hex>/<32 hex>`, one plain file per stored
file, named at random, never by what the person called it. In backups, so a
backup holds everyone's files and grows with them; the backup's own review
says how big it is. Damaged data stops the app with exit 65 (not restarted),
as for the base services (`box-radio-and-boot.md` §2.2).

Bounds (bounds, not measurements): 100,000 files and folders per person, a
single file of at most 64 GiB, 20 uploads started and not finished per person.

## 8. The bundle and checks

As for Wiki: `system/addons/files/build.sh ARCH OUTDIR`, the manifest
`crates/deltos-apps/addons/files.toml`, and the emulated box
(`run.sh --files BUNDLE`) installs it, uploads in parts as a student, sees the
file downloaded whole and by range, is refused another student's file (`404`),
is refused over the limit, makes a link that another student opens, sets a
limit as the admin over HTTPS (refused over HTTP), restarts the app with every
file kept, checks it runs unprivileged, and removes it. The page itself (folders,
uploads that carry on after a cut, renaming, moving, links, the Bin, Manage) is
checked in Chromium against the real program.

Measured on the emulated 2 GB `aarch64` box (2026-12-17, VM recipe 354/354,
with a 10 MiB file kept):

| What | Figure |
|---|---|
| The app's resident memory | 2,952 KiB |
| Its unit's memory | 0.9 MiB |
| Bundle | 4,669,440 bytes |
| Installed programs | 4,580 KiB |
| Data after the checks | 10,448 KiB (the 10 MiB file and its list) |
| Install | 91 s (emulated, image load) |

As for the other add-ons these stay `provisional` until a real board, so the
manifest still says `open` and the fit check says "cannot tell". Uploads were
sent through `deltd` on the emulated box, not timed: speed waits for a real
board and a real Wi-Fi.

## 9. Build order

| Stage | What |
|---|---|
| 48 | This design; `deltos-files` built and tested (files, folders, Bin, parts, limits, links, safe opening, the Manage page) |
| 49 | The bundle, the manifest, the emulated box, figures |
| later | A folder downloaded as one `.zip`; sharing with a class or named people (needs `deltd` to tell add-ons a person's class); the desktop's own files (WebDAV, so a laptop's file manager opens Files); photos backed up from a phone |
