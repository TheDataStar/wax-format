# Video and music (H2, Jellyfin): the first real add-on, design

_Stage 38, 2026-12-09. Decided under delegation (the recommended option each
time); built in the stages after it. Owns nothing above it: contract §15 owns
the manifest, `docs/addon-platform.md` owns how add-ons run and are reached,
Track H §4 owns what H2 is for._

## 1. What it is

The box's library of video and music that is **not** inside a pack: lessons
a teacher recorded, films and music on a drive, podcasts. Watched and heard in
the browser through Jellyfin's own web player, opened like any add-on (a
one-time code from the WebOS, its own address `media.deltos.lan`, the door
checked on every request, `docs/addon-platform.md` §9).

Pack video (a ZIM or a captured site with video in it) stays in packs and in
the Reader. The two do not overlap: packs are curated, signed and searched by
DeltOS; the media hub is a drive full of files.

## 2. The image

- `jellyfin/jellyfin` **10.11.9** from Docker Hub, pinned by digest, one image
  per architecture (`arm64` and `amd64`; the bundle for a box carries the one
  its `arch` needs). About **385 MiB compressed** for `arm64` (10 layers,
  measured from the registry 2026-12-09); carried in the signed bundle as an
  OCI archive like every add-on image (`docs/addon-platform.md` §5). Nothing
  is pulled on the box.
- It brings Jellyfin's own `jellyfin-ffmpeg`. Commander's "no ffmpeg in the
  installers" (2026-12-06) is about the converter's installers; an add-on the
  admin chooses to install is a different thing, and Jellyfin cannot play most
  files without it. **Flagged for Commander** in the stage's reply, not
  assumed silently.
- Licence GPL-2.0-only (Jellyfin) plus the licences its image carries, listed
  in the bundle's `LICENCE`.

## 3. Signing in: the box is the door, Jellyfin gets two accounts

Track H §4 makes **one shared library account an acceptable first version**,
with an account per person as a later option. Decided:

- **Two Jellyfin accounts**, both made by the add-on itself on its first
  start, neither typed by anyone:
  - `DeltOS` (viewer): plays, keeps its place; cannot change the library.
  - `DeltOS curator` (curator): Jellyfin administrator, for whoever holds
    `media.curate` (secure only, seeded to `teacher`).
- **A small door service of DeltOS's own, `deltos-media-door`,** is the
  add-on's front service (it publishes the manifest's port; Jellyfin listens
  only on the add-on's own network). It:
  1. on first start, finishes Jellyfin's setup wizard through its API
     (`/Startup/Configuration`, `/Startup/User`, `/Startup/Complete`), makes
     the two accounts with long random passwords and keeps them in the
     add-on's data folder (`/var/lib/deltos/apps/media-hub/door/`, readable
     only by the add-on's own user range; never shown, never logged);
  2. on a request to `/` (the add-on's start page), reads `X-DeltOS-Permissions`
     that `deltd` set (never what the browser sent, `addon-platform.md` §8),
     signs in to Jellyfin as the curator when the person holds `media.curate`
     over HTTPS (`X-DeltOS-Secure: 1`), as the viewer otherwise
     (`/Users/AuthenticateByName`), and answers a tiny page that stores that
     session where Jellyfin's web player looks for it (its saved server list
     in the browser's storage for `media.deltos.lan`) and moves on to
     `/web/`;
  3. passes every other request through to Jellyfin unchanged, WebSocket
     included.
- So nobody ever sees Jellyfin's sign-in page or its setup wizard, a student
  can never reach the wizard first, and taking `media.watch` away closes the
  door at `deltd` as for every add-on.
- **What this gives up, recorded:** watch history and "continue watching" are
  shared by everyone who uses the viewer account. Track H §4 accepts that for
  a first version; per-person accounts (the provisioning bridge of Track H §2)
  are a later stage.
- The door is written in Rust, built static for each architecture and carried
  as a second image in the bundle (`FROM scratch`, one binary), so the box
  still pulls nothing.

### 3a. The door as built (stage 39, 2026-12-09)

`crates/deltos-media-door`, tested against a stand-in Jellyfin that answers
the calls the door makes with Jellyfin 10.11's shapes
(`tests/door.rs`). What the build settled:

- **Passwords first.** Both passwords are chosen and written
  (`accounts.json`, mode 0600, written whole then renamed) *before* any
  account is made with them, so a door stopped half way through setup finds
  the same ones on its next start. 32 random bytes each.
- **Setup steps:** `/System/Info/Public`; if `StartupWizardCompleted` is
  false, `/Startup/Configuration` (en-US), `GET` then `POST /Startup/User`
  (the curator), `/Startup/RemoteAccess` (remote access on, port mapping
  off: Jellyfin is only reachable through the door), `/Startup/Complete`.
  Then the curator signs in, and the viewer is made with `/Users/New` only if
  it cannot sign in, so a viewer the curator deleted comes back on the next
  start. A restart makes nothing new.
- **A Jellyfin set up by hand is not taken over:** if the curator account
  does not take the door's password, the door says so in its log and keeps
  waiting; it never resets anything.
- **The start page** stores `{Servers:[{Id, Name, ManualAddress,
  LastConnectionMode: 2, UserId, AccessToken}]}` under the web player's
  `jellyfin_credentials` key, the address from `X-Forwarded-Proto` /
  `X-Forwarded-Host` that `deltd` sets, then goes to `/web/`. The curator's
  token is only ever in a page for a person `deltd` says holds
  `media.curate` with `X-DeltOS-Secure: 1` (the exact permission name, not a
  name containing it).
- **Demoted on every request.** Someone whose `media.curate` was taken away
  (or who opened the add-on over plain HTTP) may still hold the curator's
  token in their browser; for anyone who may not curate the door puts the
  viewer's token in its place, in the four headers Jellyfin reads it from
  and in the `api_key` query (the WebSocket's), so the curator's token is
  worth nothing without the permission.
- **Kept by the door:** `POST /Sessions/Logout` answers 204 without reaching
  Jellyfin (one person's "sign out" would end everyone's shared session), and
  `POST /Users/{id}/Password` and `/EasyPassword` are refused with 403 (only
  the door knows the passwords; a changed one would lock the door out).
- **Health:** `/.door/health` is 200 only once setup is done and Jellyfin's
  own `/health` answers; `deltos-media-door check` asks it, for the image's
  health check (a `FROM scratch` image has no `wget`).
- **Licences:** the door runs inside the add-on, not on the base box, so its
  outside crates' licences go in the bundle (stage 40), not in
  `crates/deltlib/notices.json`.

## 4. The library

- The admin chooses **which drive folders** the library reads, from Box
  settings (a drive's folder, read-only, `devices = ["removable_storage"]`);
  shelld mounts them into the Jellyfin container under `/media/<drive>`.
  How a running add-on is given a drive is the open "devices" row of
  `addon-platform.md` §13; this stage answers it for read-only folders only.
- Jellyfin's own config and database: `/var/lib/deltos/apps/media-hub/config/`
  (in backups); its cache and transcodes: `.../cache/`, `.../transcodes/`
  (not in backups), as the draft manifest already says.
- Jellyfin's "search" participation stays declared but unbuilt (DeltOS search
  does not yet ask add-ons).

### 4a. Library folders as built (stage 41, 2026-12-10)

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
- **The door keeps two libraries**, `Videos` (Jellyfin's home videos kind,
  which plays any video file) at `/media/video` and `Music` at
  `/media/music`, made once at setup (a library already at either path
  counts, so a curator's renames stay), and **watches the folders** every
  30 seconds, asking Jellyfin to look again (`/Library/Refresh`) when one is
  given, taken back, filled or its drive comes and goes.

## 5. Measured, not guessed

The floor (`min_ram_bytes`, `min_storage_bytes`) and the load (`peak_ram_bytes`
while one video plays and while four do) are measured on the emulated 2 GB
`aarch64` box in the VM recipe, recorded `provisional` until a real board, as
for the platform (`addon-platform.md` §16). Transcoding speed under emulation
says nothing about a real board and is not recorded. Until measured the manifest
stays `open`, so the fit check says "cannot tell" and the admin is asked plainly
(stage 37).

## 6. Build order

| Stage | What |
|---|---|
| 38 | This design |
| 39 | **Built** (§3a): `deltos-media-door` (setup, the two accounts, the start page, pass-through), tested against a stand-in Jellyfin API |
| 40 | The bundle: Jellyfin image by digest + the door image; the manifest; the VM recipe installs it, opens it through `deltd` as a student and as a teacher, plays a short test video by byte range, and measures it |
| 41 | Library folders from drives (Box settings, shelld read-only mounts) |
| later | An account per person (Track H §2), DeltOS search asking the library |

## 7. Open, for Commander

| Open | Why it is Commander's |
|---|---|
| Jellyfin's `ffmpeg` inside the add-on | the 2026-12-06 decision named the converter's installers; this is a different case, but it is the same tool |
| The add-on signing key | unchanged: until it exists a real box installs no add-on (`addon-platform.md` §13) |
