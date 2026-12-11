# Video and music (H2): DeltOS's own app, the first real add-on

_2026-12-10. Replaces the Jellyfin design of 2026-12-09 (stages 38–41 as first
written). Commander, 2026-12-10: build our own tools, the media player included,
rather than wrap Jellyfin and the like; play in the browser's own player, no
transcoding or `ffmpeg` on the box; the converter prepares the files. Track H §2
and §4 still name Jellyfin for H2: this document is newer and wins for H2._

## 1. What it is

**Video and music** lists the videos and music in folders the admin gives it
from drives and plays them in the browser's own `<video>` and `<audio>` player,
from any phone, tablet or laptop on the box's network. Each person's place in
each file is kept, so "Carry on" is theirs alone. Whoever may curate hides a
file from everyone else's lists (the file on the drive is never changed).

It is one small Rust program, `crates/deltos-media` (`deltos-media`), run as an
add-on on the add-on platform (`addon-platform.md`): one service, one static
program in a `FROM scratch` image, about 2.6 MB for the whole signed bundle.
Nothing is downloaded to build it and nothing from outside runs on the box.

## 2. What plays, and what does not

Nothing is converted on the box, so there is no `ffmpeg`, no GPU wanted and no
transcoding load. A file plays when every current browser plays it as it is:

| Kind | Endings | Served as |
|---|---|---|
| Video | `.mp4`, `.m4v` (H.264 + AAC) | `video/mp4` |
| Video | `.webm` (VP9 or AV1 + Opus) | `video/webm` |
| Music | `.mp3` | `audio/mpeg` |
| Music | `.m4a`, `.aac` | `audio/mp4` |
| Music | `.opus`, `.ogg`, `.oga` | `audio/ogg` |
| Music | `.flac`, `.wav` | `audio/flac`, `audio/wav` |

A `.vtt` file beside a video with the same name is its **captions**, offered in
the player. Files a person may have expected to play (`.mkv`, `.avi`, `.mov`,
`.wmv`, `.flv`, `.mpg`, `.ts`, `.3gp`, `.wma`, `.aiff`, `.ape`) are **listed but
greyed**, saying to make them MP4 or WebM with the converter first; asked for
anyway, the app answers `415`. The converter's "Make videos smaller"
(WebM → VP9/Opus, MP4 → H.264/AAC) already writes formats this list plays.

## 3. Who is asking

The app has no sign-in of its own (`sign_in.method = "forward_auth"`). `deltd`
lets through only people holding `media.watch` (the manifest's `reach.requires`)
and tells the app who they are in `X-DeltOS-Profile`, `-Name`, `-Permissions`
and `-Secure` (`addon-platform.md` §15); nothing the browser sent under those
names reaches it.

| Permission | Seeded to | Lets them |
|---|---|---|
| `media.watch` | teacher, student | open the app, list, play, keep their place |
| `media.curate` | teacher (secure only) | hide and show files for everyone, over HTTPS only |

A write (`PUT /api/place`, `PUT /api/hidden`) must carry JSON and an `Origin`
that is the app's own host as `deltd` forwarded it, so another site cannot make
a person's browser change anything.

## 4. The folders

### 4a. Folders from drives (stage 41)

_Since stage 45 each add-on names the kinds of folder it reads in its
manifest (`run.folders`; Video and music says `video` and `music`, Books
`books`), and shelld gives it only those (`books.md` §4)._

Answers `addon-platform.md` §13's "devices" row for one device,
`removable_storage`, read-only. Decided under delegation:

- **The `drives` volume.** A Compose file may mount one volume the box
  fills itself, `drives` (`deltos_apps::compose::DRIVES_VOLUME`), and only if
  its manifest asks for `removable_storage` (shelld refuses the install
  otherwise). Its unit mounts `/var/lib/deltos/apps/<id>/drives` read-only
  whatever the file says, never chowned (they are the admin's files), with
  `rslave` propagation, so a folder bound after the container started
  appears inside it and one unbound goes, without a restart.
- **A folder is a top-level folder of a drive**, picked from a list in Box
  settings → Add-ons (never a typed path), as **Video** or **Music**.
  shelld's `set_addon_folder` (`apps.manage`, secure) binds it read-only
  (`bind,ro,nosuid,nodev,noexec`, through `systemd-mount` like the drive
  itself) at `drives/<video|music>/<folder>`; the `addon_folders` listing
  gives the folders given and each open drive's folders to choose from.
- **Remembered by the drive's filesystem UUID** (its label if it has none),
  in `/var/lib/deltos/apps/<id>/folders.json`: opening the same stick again
  binds its folders by itself, another stick in the same port gets nothing.
  Ejecting a drive unbinds its folders first, so nothing keeps it in use;
  removing the add-on unbinds all of them.

### 4b. What the app makes of them

- It reads `/media/video` and `/media/music` (the `drives` volume) and walks
  them again at most every **10 seconds** when a list is asked for, so a folder
  given, taken back or filled shows within that. Links are never followed,
  hidden (dot) files are skipped, and at most **20,000** files per kind are
  listed (a bound on the walk, not a measurement).
- A file's id is `<kind>/<folder>/<path>`; `/file/<id>` serves it with byte
  ranges (`206`, `416` with `bytes */<len>`), `HEAD`, `Accept-Ranges`, streamed
  256 KiB at a time, so a seek in a long film reads only what it needs. An id
  with `..`, an absolute part, a dot part or a link is `404`.
- The list groups files by folder, Videos and Music in two tabs, with a find
  box, the size, captions, the person's place and a **Carry on** row of the
  files they stopped part way through.

## 5. Its own data

`/var/lib/deltos/apps/media-hub/data/data/state.json` (the Compose `data`
volume), in backups: which files the curator hid, and each person's place in
each file (seconds, under their profile id; at most **500** per person, the
oldest dropped; nothing kept under 5 seconds or within 10 seconds of the end,
or once a file finishes). The page sends the place every 10 seconds while
playing and on pause, close and leaving.

## 6. The bundle

`system/addons/media-hub/build.sh ARCH OUTDIR` builds `deltos-media` for
`<arch>-unknown-linux-musl`, makes it a one-program image
(`system/addons/static-image.py`), and writes the bundle with the manifest
(`crates/deltos-apps/addons/media-hub.toml`), `compose.yaml`, the icon and a
`LICENCE` naming every crate in the program with its licence. Sign it with the
add-on key (`addon-platform.md` §13).

## 7. Measured, not guessed

The VM recipe (`system/tests/vm/run.sh --media-hub BUNDLE`, lesson.webm beside
it) installs the signed bundle on the emulated 2 GB `aarch64` box, opens it as a
student over HTTP and as the admin over HTTPS, gives it a USB stick's Lessons
folder, plays the lesson through `deltd` by byte range, keeps and hides, ejects
and reopens the stick, and records `media_*` figures (2026-12-11, VM recipe 360/360: the app's processes 1,556 KiB resident, its unit 0.9 MiB, 2,600 KiB installed, 12 KiB of data); they stay `provisional`
until a real board, as for the platform (`addon-platform.md` §16). Until then
the manifest says `open`, so the fit check says "cannot tell" and the admin is
asked plainly (stage 37).

## 8. Build order

| Stage | What |
|---|---|
| 38 | The add-on designed (first as Jellyfin behind a door of ours; replaced 2026-12-10 by this document) |
| 39 | `deltos-media` built: list, play by range, places, hiding, its page (6 tests) |
| 40 | The bundle (§6), installed, opened and measured on the emulated box (§7) |
| 41 | Folders from drives (§4a) |
| later | DeltOS search asking the library; pictures for each video (made by the converter, not the box); playlists |

## 9. Open, for Commander

| Open | Why it is Commander's |
|---|---|
| The add-on signing key | unchanged: until it exists a real box installs no add-on (`addon-platform.md` §13) |
