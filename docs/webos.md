# The DeltOS WebOS

**What this document owns:** the screen the box serves to every phone, tablet and laptop on its Wi-Fi at `http://home.deltos.lan/` (and `https://` for teachers and admins): how `deltd` serves its files, how a person gets signed in, what each stage holds, what it costs to load, the values chosen while building it, what stays open, and the stages after this one.

**What it does not own:** the API it calls (`deltd-api-v1.md`), who may change the box (`privilege-boundary.md`), the look (`design-language.md`, with the dark default of `base-addons-admin.md` §8), the Admin Dashboard's design (`base-addons-admin.md` §8). Where this document and one of those disagree, that one wins.

Built in `crates/deltlib/webos/` (the files), `crates/deltlib/src/webos.rs` (serving them), tested in `crates/deltlib/tests/webos.rs` and the browser check `crates/deltlib/tests/webos-e2e/`.

## 1. In plain words

Anyone who joins the box's Wi-Fi and opens a browser gets a small operating system in the page: a top bar with "DeltOS", the clock and who is signed in; a shelf of apps along the bottom; windows that move, snap to halves and quarters, minimise and stack, like a Mac or a Chromebook. On a phone the same screen becomes one app at a time with tabs at the bottom. Reading a WAX pack is one app (Reader) next to Library, Search, Settings and About; Classroom, the personal tools and the Admin Dashboard arrive in the next stages as more apps on the same shelf.

Nothing is installed on the device. The page is a few small files the browser keeps; the next visit downloads almost nothing.

## 2. What is built

### Stage 1, the shell

| Part | What it does |
|---|---|
| Sign-in | Every way the box signs people in (identityd §3): a teacher's sign-in card by its code or by the QR link `#card=…`; a remembered device, straight in; tap-your-name on the box's own screen (kiosk) only; name and password, which over plain HTTP first asks the box and, for a teacher or admin, sends the person to the secure connection before any password box appears. Guest when the box allows it. |
| Trusting the box | On the secure-connection screen and in About: the box's certificate stamp, its fingerprint to compare, and the download (`/api/v1/certificate`). |
| Shell | Top bar (DeltOS menu, the front app's name, a padlock chip when the connection is secure, clock, the person's menu), shelf with pinned and open apps, launcher, quick settings, notifications, overview of every window, `Alt+\`` switcher, spotlight search (apps, packs, page titles from `/suggest`, actions, and "search every pack for…"). Home shows the clock, the box's state, "continue reading" from the person's history, the library and the apps. |
| Library | Every pack the person may see (`/packs`), by name, language, page count and size; opens a pack's home page in Reader. |
| Reader | The pack's page in a sandboxed frame on its own pack hostname, with back, forward, home, the page's outline (`/outline`) and its title, which the reader learns from the person's history after each load (the pack page itself sends nothing). Several Reader windows may be open at once. |
| Search | One query across every pack (`/search`), more results by page, the packs that could not be searched named. |
| Settings | Appearance (dark by default, light, colour-blind colours, larger text, less motion, flat surfaces), language, and account: sign out, sign out everywhere, forget this device, change password (secure connection only). Kept per device in the browser (`localStorage`), never on the box. |
| About | The box's version, API and format, packs and damaged packs, the connection (plain or secure), the certificate, the WebOS version. |

### Stage 2, personal reading

Signed-in people only; Guest keeps nothing, so a guest never sees these tools or the Saved app.

| Part | What it does |
|---|---|
| Reader tools | A star bookmarks the page showing. "Add to a reading list" adds it to one of the person's lists, takes it out again, or starts a new list with it. "Save as a file" makes the page an HTML page, an EPUB book or the print-ready page (API §6.7), and offers the download when the box has made it. |
| Reader view (Aa) | The same page drawn from the box's readable text (`/reader`) inside the WebOS: larger, calmer text that follows the text-size setting, and the contents jump within it. It is the one place words can be selected, because the pack's own page is another site the WebOS cannot read; select words and press Highlight, press a highlight to add or edit its note or remove it. Highlights the box could not find again after an update are named at the top. |
| Saved | A new app: bookmarks (open, rename, remove), highlights with their notes (the ones that need a look after an update first), reading lists (make, rename, reorder, take pages out, save as a file, delete), history by day (clear it all), and "Download all of it" (`/me/export`). |
| Progress | `pack_opened` when a Reader window shows a pack and `pack_closed` when it closes or the browser leaves the page (sent so it survives the page going away). The box credits both to the signed-in person (API §8.2). |

### Stage 3, Classroom

The Classroom app shows for anyone in a class (the session's `class_or_group`) or teaching one (a grant of `lists.assign`, `progress.view` or `profile.manage` at a class's scope); everyone else never sees it.

| Who | What they see |
|---|---|
| A student | Their class's lists (API §6.6), each page ticked once they have opened it (from their own history). |
| A teacher | **Lists for the class:** give the class a copy of one of their own reading lists, take it back, and "Who has read it": for each page on the list, who opened it, who has not yet, and who completed it, and nothing else anyone read. **Students** (secure connection): add a student, make a new sign-in card (the old one stops working), and see or remove a student's remembered devices. |
| A sign-in card | The student's name and class, a QR code of the card's link and the typed code, how to use it, and until when it works; "Print" prints the card alone. The QR code is drawn on the box (`js/qr.js`, level M, versions 1–10), because the screen loads nothing from elsewhere. |

`GET /session` now also gives the person's own `class_or_group` (API §6.1, changed 2026-11-29), which is how a student's screen knows which class's lists to ask for.

### Stage 4, Box settings (the Admin Dashboard)

"Box settings" is in the launcher and the DeltOS menu for anyone holding `admin.console` box-wide, and for no one else. It works over the secure connection only; opened over plain HTTP it says so and points to About. Every change goes `deltd` → `deltos-shelld` (API §6.8), checked by both; work that takes a while is a job the screen follows to its end; when the box answers `confirmation_required`, the screen asks for the password once and sends it inside that one request only (it is never kept).

| Section | What the admin can do |
|---|---|
| Overview | Whether everything is working, packs, devices connected now, add-ons, the last backup (from the action log), what needs them (damaged packs, never backed up), the last five changes, the box's software and drives. |
| Packs | Every pack on the box, with remove and (when an earlier edition is kept) go back; packs found on a plugged-in drive, with install for signed ones and "Cannot install" for unsigned ones. |
| Add-ons | Installed add-ons (start, stop, go back, remove keeping or dropping their data) and bundles found on a drive. Empty until an add-on key exists and G1 can start add-ons. |
| Roles | Every role, what it may do in plain words and how many people have it; make a role from the box's permissions, change any but Admin, delete one no one has (stage 8). |
| Guest access | In People: "Allow Guest access" (off on a new box) and stop it, which signs Guest out everywhere; in Packs: "Let guests read" or "Hide from guests" on each pack, the admin's choice over the pack's own (stage 9). |
| Sign-in and security | The secure sign-ins open now (who, on the box's screen or their own device, when they signed in and last used it), Sign out for any but this device; a warning with "Add an admin" while the box has one admin; the box's certificate fingerprint and download; how long each kind of sign-in lasts (stage 12). |
| Health and services | Each base service with its health as a dot and a word ("Working", "Stopped after a problem"), memory now against its floor, restarts and since when; its last log lines; Restart for holders of `service.restart`, followed as a job; the box's processor load, memory, temperature and throttling (stage 11). |
| Storage | The box's free space and what uses it (packs, packs' own data, add-ons, system and other); each drive plugged in with its name, format and size; Open (read-only), Open for a backup, Eject; a drive in a format the box does not open (NTFS) shown and refused by name (stage 15). |
| Power and time | The box's time beside this device's, the time zone and where the box keeps time from; "Use this device's time" (not while the box keeps time from the internet) and "Change time zone" from the box's own list; Restart and Shut down, each said in plain words first and the password asked again, refused while a backup or install runs. The Overview says when the box's clock is wrong (stage 16). |
| Updates | The DeltOS release running and the one kept; each update file on an open drive with its version, size and notes, Install when it is signed and newer (said first, password asked again), why not otherwise; Go back to the kept release (stage 17). |
| Wi-Fi and network | Change the hotspot (name, password, country, channel; asks for the password again), devices connected now with name-it and keep-this-address, names on the network, and sharing an uplink. |
| Backups | Drives, "Back up now" (drive, passphrase typed twice, 10 characters minimum), and restore as two steps: open the backup and review what it would bring back (people, admins, packs to reinstall, Wi-Fi, whether the certificate is the same), then restore. |
| Activity | Every change from shelld's action log, in plain words, who made it and how it went. |
| About | The box software, its features, the certificate's fingerprint, **what this box measured** (contract §9: profile, memory, memory the system uses on its own, storage, processor, graphics, Wi-Fi and whether it can make its own, whether it keeps time when off; stage 13), and what Box settings will gain later. |

**Stage 6 (2026-11-29)** closed the three gaps stage 4 found (§7): Packs installs a signed pack with one confirmation, because the listing now gives each file's id (and shows a file that is not a pack as "Not a pack"); a **People** section lists everyone who can sign in, by class, adds a student, teacher or admin, makes a student's sign-in card and sets a new password for a teacher or admin; and Backups lists the backups on each drive, so restoring is picking one and typing its passphrase. **Stage 8 (2026-11-29), the role editor:** a **Roles** section lists every role with what it may do in plain words and how many people have it, makes a new one (a name and a switch for each permission), changes any but Admin, and deletes one no one has; People changes a person's name, class and roles, and removes a person after the admin's password is asked again, with everything kept about them (`identityd.md` §5.2).

**Stage 11 (2026-11-30), Health and services:** shelld lists the base services from their manifests with systemd's state in contract §7.1's words, the box's vitals, and each service's recent log, and restarts one by its manifest's name and no other (`docs/shelld.md` §3.2). Restarting the box's own server drops the page's connection for a moment; the screen waits for it to come back rather than reporting a failure. Saving a log to a drive and the 24-hour history wait for the health daemon (F5) and the drive actions.

**Stage 12 (2026-11-30), Sign-in and security:** the secure sign-ins open now, each one signed out on its device by the admin, a warning while the box has only one admin, the certificate, and the session lengths (`identityd.md` §5.4). Also fixed: restarting a service now reads "Restarted a service" in Activity, and `service.restart` has its plain words in Roles.

**Stage 13 (2026-11-30):** `GET /status` now carries the capability record, as API §6.8 always said it would, and About in Box settings shows it in plain words; `benchmark.view` joins the base permission catalogue (contract §4.2 lists it).

**Stage 14 (2026-11-30), "Finish setting up":** Overview shows "Finish setting up, n of 6 done" with a bar and the six steps the box can check, each opening the place to do it, until all are done (`base-addons-admin.md` §8; identityd marks the first admin's printed password until they change it themselves, `identityd.md` §5.4).

**Stage 15 (2026-11-30), Storage:** shelld opens and ejects USB drives (FAT, exFAT, ext4; read-only unless for a backup; decided and recorded in `docs/shelld.md` §3.3) and reports what uses the box's space; Box settings shows both.

**Stage 16 (2026-11-30), Power and time:** shelld's `power_box` and `set_clock` and the `clock` listing (decisions in `docs/shelld.md` §3.4: power never mid-job, the clock only while NTP is not keeping it and never before the clock floor, time zones from the box's own list, certificates checked again after); the shell's default language waits for a second translation.

**Stage 17 (2026-11-30), Updates:** `apply_update` / `roll_back_update` for the installable stack (decisions in `docs/shelld.md` §3.5: a signed bundle of DeltOS's own programs on a drive, applied beside the running release, two kept, services restarted onto it); `deltos-make-update` makes one.

**Stage 18 (2026-11-30), Other boxes:** pair with another box on the same network by its address and a six-digit code it shows, see how each paired box is (working, DeltOS version, packs, free space, profile, clock), and unpair; both boxes list the pairing. `deltd`'s own, no shelld (decisions in `docs/fleet.md`). The browser check runs a second `deltd` with its own CA on port 8443.

**Stage 19 (2026-11-30), Home screen and notices:** Box settings' "Home screen" (`content.install`) sets one notice (up to 200 characters, to everyone or to signed-in people only, for a day, a week, a month or until removed) and up to six packs put first, in the admin's order; everyone's home screen shows them, and Guest only the packs Guest may read. Decided under delegation: kept by `deltd` in its catalog (schema 3), beside the Guest choice per pack, since it changes what the box offers and nothing of its system, so no shelld action; a notice per class waited for classes as records (stage 21). `GET /home` / `PUT /home` (API §6.8).

**Stage 24 (2026-11-30), a Guest card:** while Guest access is on, People offers "Make a Guest card": one card for the one Guest, printed and put where walk-in visitors see it, so they read on their own phones without the box's screen. A new card stops the last at once; it lasts 14 days like any card. `POST /guest-access/sign-in-card` (identityd `issue_guest_card`: Guest access on, `profile.manage` box-wide); closes the gap stage 9 left (the card route was per class and Guest has none).

**Stage 25 (2026-11-30), licences and help in About:** About, which everyone signed in can open, now ends with three sections. *Getting help* says whom to ask (an admin is told about Health, Activity and the support file instead). *Where the reading comes from* lists every pack the person may read with its edition, licence, attribution and source, the fields contract §11 already requires (`GET /packs` now carries `license`, `attribution` and `source_url`). *The software in DeltOS* gives DeltOS's own MIT licence and, on "Show the licences", every outside Rust crate built into a program the box runs (257 today), findable by name or licence, each opening to the licence and notice files that crate carries, word for word, so the copyright lines its licence asks to be kept are kept. Box settings' About points there. Decided under delegation:
- **What counts:** normal dependencies of the crates `system/install.sh` installs, on both box architectures; build and test tools are not shipped, so not listed. The programs from the operating system (hostapd, dnsmasq, nftables, systemd) keep their own notices under `/usr/share/doc` as the distribution ships them; this list does not repeat them.
- **Where it comes from:** `system/make-notices.py` writes `crates/deltlib/notices.json` from Cargo.lock and each crate's own files (identical files stored once: about 500 KB, under 50 KB gzipped), built into `deltd` and served at `GET /api/v1/notices` to anyone (nothing in it is about the box or the person), loaded only when asked. `tests/notices.rs` fails when Cargo.lock moves without the file following.
- **Found:** 9 crates carry no licence file of their own (among them `age`, which the backup uses). For those the licence is named by its identifier and the authors Cargo records are credited; their standard licence texts are not added by guessing which copy is meant. Fixing that properly means asking each project to publish its file, or adding the standard text with the authors' own copyright line once someone checks it.

**Stage 26 (2026-11-30), internet over Wi-Fi:** Wi-Fi and network has "Internet over Wi-Fi": Find networks lists what the box's second radio hears, strongest first, in plain words (strong, good or weak signal; 2.4 or 5 GHz; password or none; "needs a personal account: not supported" for Enterprise, WEP likewise), Join asks for the network's password and then the admin's own again, and the card then shows the network connected with its address, or "not connected yet", and Leave. A box with one radio is told to plug in a USB Wi-Fi adapter or use a cable. shelld's `join_network`, `leave_network`, `wifi` and `wifi_scan` (`docs/shelld.md` §3.7, `docs/box-network-plan.md` §3.3). Box settings' own words (654 messages) moved to `strings-en-admin.js`, loaded with Box settings, so a learner's phone no longer fetches them: the first visit had reached 60,468 bytes with this stage's words and is now **50,133**. Checked on the emulated ARM64 box (VM recipe **289 of 289**): a scan from Box settings' API hears the school's network, the box joins it beside its hotspot, a phone resolves an outside name through it, and leaving puts everything back. Three things the box run found and fixed: shelld has no network, so it reaches the radios through two small units; a scan took longer than the box API waited for shelld (now 90 s, and a request with no answer in time is never sent twice); and the settings watcher missed a change while it watched a file that is sometimes absent.

**Stage 29 (2026-12-08), other boxes show their health:** a paired box's signed status call now carries a summary of its own health history (readings still taken, newest load, memory, temperature and throttling, restarts and stops in the last day, services stopped now; no people), and Other boxes shows it as a Health row, amber when a service is stopped, readings stopped or the board is throttling (`docs/fleet.md` §3.5). The last backup time followed in stage 30.

**Stage 30 (2026-12-08), the box says when it was last backed up:** every backup and every restore writes a small stamp deltd can read without anyone's session (`docs/box-backup.md` §7a). The Overview's Last backup reads it, so a box backed up long ago and busy since no longer says "Never" once the backup drops out of the action log's newest 200 entries; a restored box says when the restored backup was made, "put back by a restore". A paired box's status carries it and Other boxes shows a Last backup row (`docs/fleet.md` §3.5).

**Stage 31 (2026-12-08), the box tells its admin wherever they are:** what Box settings' Overview lists under "Needs you" (a service stopped or restarting on its own, damaged packs or data, a wrong clock, a box never backed up) is now counted in an amber mark in the top bar, beside the connection chip, for anyone who may open Box settings, over HTTPS only; it opens the Overview. Both read one list (`js/needs.js`), so the mark and the Overview always agree, and the Overview updates the mark when it draws. The page asks every two minutes while it is in front, and when it comes back to the front: `/status`, `/services` (through shelld) and `/clock`, the same reads the Overview makes, plus the action log only on a box with no backup stamp. Decided under delegation: two minutes (one admin's tab, three small reads; a stopped service is shown within two minutes, while systemd's own restarts take seconds). Not a sound, not a notification outside the page, nothing for teachers or students.

**Stage 32 (2026-12-08), the box's health goes with the support file:** the support file an admin saves to a drive from About now carries the box's week of health from `deltos-healthd`, hour by hour, and its services' restarts, stops and recoveries, so whoever helps can see when trouble began without the box (`docs/shelld.md` §3.6). Still no names or addresses.

**Stage 28 (2026-12-08), the box keeps its health:** `deltos-healthd` (Track F §6, F5) reads the box every minute (load, memory, temperature, throttling, the space left for DeltOS's state) and keeps each base service's restarts, stops and recoveries: two days of minutes, ninety days of hours. The Overview shows the last 24 hours as three lines (processor, memory, temperature), each with now and its highest, and says when the box stopped keeping readings; Health and services lists what each service did in the last 7 days and now shows healthd itself. `GET /health` (admin, HTTPS) reads its file read-only. Decided under delegation: every 60 s, 48 hours full, 90 days hourly, at most 288 points an answer; a damaged history is set aside and started anew rather than stopping the box's watching. `docs/box-health.md`.

**Stage 27 (2026-12-08), the box heals itself:** a service that freezes is restarted like one that crashes (deltd, identityd and shelld feed systemd's watchdog only while their own health check passes), damaged data stops the service instead of restarting it forever, and Box settings' Overview tells the admin when a service has restarted on its own, which one stopped and why ("it stopped answering", "its data is damaged. Restore the last backup"), before the box gives up on it. Health and services says why a stopped service stopped. deltd runs on without damaged personal data and says so. `docs/box-radio-and-boot.md` §2.2.

**Stage 23 (2026-11-30), a support file and the activity log on a drive:** Box settings' About has "Save a support file" and Activity has "Save to a drive": shelld's `save_support_file` and `export_activity`, written to a drive open for writing (`docs/shelld.md` §3.6). The support file says how the box is with no names, nothing anyone read and network addresses masked; the activity file is the action log as kept. When no drive is open for writing, the admin is sent to Storage. The "Not yet" card in About is gone: everything it promised is built.

**Stage 22 (2026-11-30), the box screen:** Box settings' "Box screen" (`admin.console`) sets how the screen plugged into the box starts: whose names the tap list shows (everyone, or one class; Guest's tile stays while Guest access is on), which app opens after someone taps their name (home, Library, Search, Saved or Classroom; never Box settings), and Simple mode (every app full screen, the tablet layout). Decided under delegation: one screen per box, since "the box's own screen" is a request from loopback and a box has one; `add_kiosk` / `remove_kiosk` wait for a box with more than one display. Kept by `deltd` in its catalog (schema 4) with no shelld action, like the home screen; a class rename carries it and removing the class shows everyone again. `GET /box-screen` answers the screen itself without sign-in, or an admin over HTTPS; `PUT /box-screen` is an admin's over HTTPS; `GET /sign-in/profiles` now also gives `screen`. The browser check plays the screen from loopback (the rig's plain listener is now `0.0.0.0:80`).

**Stage 21 (2026-11-30), Classes:** Box settings' "Classes" (`admin.console`) lists every class with how many people are in it, who teaches it and how many reading lists it was given; an admin adds a class, renames one (its students, teachers, lists and any notice for it go along) and removes one no one is in. People offers the box's classes while typing a person's class, and the home screen notice can be for one class only. Classes became records in `identityd` (schema 4, `identityd.md` §5.5), named by their name as before so nothing else changed shape; `GET/POST /classes`, `PATCH/DELETE /classes/{id}`. Found and fixed on the way: the teacher's `/classes/{id}/members…` routes passed a class name with a space to `identityd` still percent-encoded, so a class called "Year 5" would have shown its teacher no one.

**Stage 20 (2026-11-30), the set-up guide:** "Set up this box" in Box settings, opened first while the admin still has the password provisioning printed: welcome, name the box, its Wi-Fi, trust on this device, something to read, a second admin, a first backup, the admin's own password, and an end on what the box can do now. Each step is done with the same action as its own section (or opens it), any step can be skipped, and the steps already done are ticked from what the box knows. The password comes last because changing it signs the admin in again (privilege boundary §4.2). The profile is not a step: it is chosen at the console when the box is set up. No new endpoint.

Only what the box can carry out today is shown: a control whose action is not built yet (`docs/shelld.md` §6) is left out, and About says such things come later rather than showing controls that do nothing.

**Stage 7 (2026-11-29):** reader view shows the page's pictures, each with its description under it, loaded through the box's API on the WebOS's own address (§7 #6). A picture that cannot load shows its description instead, as before.

Every word on the screen comes from one message table (`js/strings-en.js`), so the shell is translatable (contract §16); English is the only table so far.

## 3. How `deltd` serves it

`deltd` answers the WebOS hostname (`--webos-host`, `home.deltos.lan`) for every path outside `/api/`. The files are built into the `deltd` program (`include_bytes!`), so the screen and the server can never be different versions.

| Path | Answer |
|---|---|
| `/` | The page, `text/html`, `Cache-Control: no-cache` with an ETag, so every load asks and a repeat visit gets `304 Not Modified` (about 500 bytes in all). |
| `/os/<version>/<file>` | Every other file, `Cache-Control: public, max-age=31536000, immutable`. `<version>` is the first 16 hex digits of a SHA-256 over every file, so a new `deltd` names new paths and no browser keeps an old script. |
| Anything else, an old version, a path that leaves the folder | `404`. |
| A method other than `GET` or `HEAD` | `405`, `Allow: GET, HEAD`. |

Text files of 1 KiB or more are gzipped once at start (level 9) and sent gzipped when the browser asks (`Vary: Accept-Encoding`, an ETag per encoding), as the pack zone does.

Every response carries the page's Content-Security-Policy:

```
default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:;
connect-src 'self'; font-src 'self';
frame-src http://*.deltos-packs.lan:* https://*.deltos-packs.lan:*;
base-uri 'none'; form-action 'none'; frame-ancestors 'none'
```

No inline script or style anywhere (a unit test refuses one), so nothing a pack name or page title contains can run. `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, never a cookie, and `Strict-Transport-Security` only over HTTPS (API §2 rule 12).

**The pack frame** is `<iframe sandbox="allow-scripts allow-same-origin">` on the pack's own hostname. Same-origin there means the pack's own origin, which is never the WebOS's: the pack can run its scripts but cannot move the top window, open pop-ups, read the WebOS, keep a cookie or reach the API (the browser check's `escape.html` tries each). The reader's back and forward keep their own list and move the frame with `location.replace`, so the browser's history is not filled with pack pages.

## 4. Choices made while building

None of these is a contract value; each is the WebOS's own and can change without touching another track.

1. **No build step, no framework.** Plain JavaScript modules the browser loads directly. What runs is what is in the repository, and the whole screen stays small (§5).
2. **System fonts.** The design language names no font file and fonts are the largest thing a page can carry; the screen uses each device's own interface font until a font is chosen (§7).
3. **Placeholder line icons** (`js/icons.js`), drawn in the page, until the icon set is chosen (contract §13.2, still open).
4. **Signing out stays signed out in that tab.** A remembered device would otherwise sign the person straight back in. After "Sign out" the tab offers "Sign in again on this device" instead; "Forget this device" removes the remembered device itself.
5. **The QR link's code is wiped** from the address bar as soon as it is read (`history.replaceState`), so it is not left in the browser's history.
6. **Per-device settings stay in the browser**, as the desktop app keeps its own; nothing about how someone likes the screen is sent to the box.
7. **The reader learns which page is open from history**, the only place the box records it; a guest's reader shows the pack name instead of the page title, because a guest's reading is never recorded.
8. **Highlights are made in reader view.** A pack page is another site; the WebOS cannot see what is selected in it, and no pack message exists for it (§7). Reader view is the WebOS's own page, so selection works there on every device.
9. **Progress events carry no payload.** Contract §5.2 names no payload fields for `pack_opened` or `pack_closed`, so none is invented. Event ids are 128 random bits made in the page (a plain-HTTP page cannot use `crypto.randomUUID`).
10. **At most three notices on screen**; older ones give way.
11. **A teacher gives a class a list from Saved.** Lists are made once, in Saved, and a copy is given (API §6.6); Classroom does not have a second list editor.
12. **Opening an open app again refreshes it** (`win.onReopen`), so a student coming back to Classroom sees the pages they have just read ticked.
13. **"Completed" shows only when a pack reports it.** Static pages send no `unit_completed` (§7 #3), so for most packs only "opened" fills in; the screen says nothing it cannot know.
14. **Box settings is a separate app, not a separate look.** It is a window like any other, in the same visual language (CLAUDE.md "one WebOS"), shown only to `admin.console` holders.
15. **The password for a re-confirmation is asked for when the box asks**, not before every change, so the box (not the screen) decides which actions need it.
16. **Forms check what they can before sending** (a Wi-Fi password of 8 to 63 characters, a two-letter country, passphrases that match), in the screen's own words; the box checks everything again.
17. **The "last backup" comes from the action log**, which says who made it and when; the drives' listing shows only backups on drives plugged in now.

## 5. What it costs to load

Measured by the browser check (2026-11-29, Chromium, 13 files). An app's own files load the first time it is opened, so Saved, Classroom, the QR code, the reader tools and the dialogs are not in the first visit:

| | Bytes over the network |
|---|---|
| First visit, everything gzipped | **50,133** (stage 26, Box settings' messages loaded with it; 60,468 just before; 51,156 at stage 4, the larger message table; 47,423 at stage 3, 45,674 at stage 2, 42,924 at stage 1) |
| Every visit after (the page's `304` and nothing else) | **506** |

The browser check fails if the first visit passes **60,000 bytes**. `deltlib/tests/webos.rs` also adds up every file the screen has, apps not yet opened included (**102,510 bytes** gzipped at stage 26, Box settings having grown over stages 6 to 26; 75,896 at stage 4; 64,801 at stage 3), and fails past **125,000** (100,000 until stage 26). On the box's Wi-Fi (`base-addons-admin.md` §4, the radio is the limit) forty phones joining at once cost under 2 MB together, once. A jump in this number means something heavy slipped in.

### On the emulated ARM64 box (stage 5, 2026-11-29)

`system/tests/vm/webos-load.py` runs inside the VM recipe (`system/tests/vm/run.sh`: aarch64, 2 GB, 4 cores, the box installed and booted as on real hardware) from the virtual phone, over the virtual Wi-Fi, through the box's own DNS. It loads the screen as a browser does on a first visit (the page, then every module it imports, gzip asked for), then a second visit, then every app's files, then forty phones opening the screen at once. Result: **7 of 7 checks**, the recipe **235 of 235** (`RESULT PASS`).

| | Measured on ARM64 (emulated) |
|---|---|
| First visit | **13 files, 51,156 bytes**: byte for byte what the browser check measured on x86 |
| Second visit (the page's `304`) | **506 bytes** |
| Every file the screen has, every app opened | 24 files, 90,313 bytes |
| 40 phones at once | all 40 got the whole screen; 2,046,240 bytes together |
| `deltd`'s memory across those 40 | 13.1 MiB before, 14.2 MiB after |

What this settles: the box serves the screen on ARM64 exactly as on x86, compressed and cached the same way, and forty phones arriving together cost the radio about 2 MB once and `deltd` about 1 MiB. **What it does not settle is speed.** The emulator runs ARM code on an x86 machine in software, and the phones run on the same four emulated cores. A first visit took 1.8 s and 192.5 ms of `deltd`'s processor time there, against 13 ms and 1.0 ms on the x86 rig, and forty at once took 127 s. Those are figures for the emulator, not for a board. A Pi's real figures wait for hardware testing (on hold, Commander, 2026-11-20); the recipe reports the same keys (`webos_*` in `measure.txt`), so the real board's numbers will drop in alongside.

The capacity record's `first_visit_bytes` (`crates/deltos-apps/capacity/measured-x86-dev-one-core.toml`) now counts the screen as well: 829,968 (the pack's shared files, measured before the WebOS existed) + 51,156 = **881,124**.

## 6. How it is checked

* `cargo test -p deltlib --test webos` and the unit tests in `webos.rs`: headers, caching, gzip round trip, `304`, `404`/`405`, the WebOS on its hostname only and the API unchanged, the size budget, no inline script, every file listed.
* `crates/deltlib/tests/webos-e2e/`: `rig.sh DIR` builds and starts a whole box on this machine (three packs made with `wss`, certificates, `identityd`, `deltd` on HTTP and HTTPS), `setup.py` adds a teacher and a class with sign-in cards, and `e2e.mjs DIR [SHOTS]` drives Chromium as a laptop, a phone, a teacher and the admin: 87 checks (stage 7 adds reader view's pictures, an SVG opened on its own running nothing, and the picture route refusing a page; stage 6 adds People (everyone by class, a student added and their card made), the new backup listed and picked for restore, and a file that is not a pack; stage 4 adds the admin over HTTPS: Box settings hidden from a teacher, the overview, packs with unsigned ones refused, a backup made to a drive with mismatched passphrases caught first, the backup opened for review without restoring, the Wi-Fi changed after the password is asked again, every change in Activity, and the overview updated; stage 3 adds a teacher making a list, giving it to the class, seeing who opened it, making a new card, the card's QR code read back by an independent reader and used to sign the student in on a new phone, the student's ticked class list, and the teacher's view updating; stage 2 adds bookmark, list, reader view, highlight and note, file export with its licence, every Saved section, the whole-data download, and both progress events accepted by the box), including no script error, missing message or CSP refusal anywhere. `rig.sh DIR stop` ends it. Every run starts a fresh box (no people or personal data left from the last). Result 2026-11-29: **87/87** (84/84 at stage 6, 78/78 at stage 4, 67/67 at stage 3, 57/57 at stage 2, 44/44 at stage 1).

Every run builds the three packs again from the current sources. Since stage 4 the rig also runs the real `deltos-shelld` on a test root, **as user `nobody`** (as on a box, `identityd` tells `deltd` and shelld apart by user id), with a small tmpfs mounted as the drive `usb-stick` (shelld lists only real mount points) and the packs offered from an `incoming` folder. So `DIR` must be a folder `nobody` can reach, such as `/tmp/webos-rig`; `rig.sh` refuses one it cannot.

The QR check needs a QR reader: Python with `zxing-cpp` and `Pillow`, named by `QR_PYTHON` (default `python3`). Without one it prints a `SKIPPED (` line and signs the student in with the typed code instead; `DELTOS_REQUIRE_QR=1` makes a missing reader a failure, as the other require flags do (CLAUDE.md). The rig listens on the machine's own network address, not loopback, because `deltd` treats loopback as the box's own screen (kiosk).

## 7. Open, not filled in here

| # | Open | Why it waits | Owner |
|---|---|---|---|
| 1 | The icon set | Contract §13.2; placeholders are in the page | Commander |
| 2 | The interface font | No font in the design language; system fonts until then | Design language |
| 3 | The messages a pack may send its frame (`unit_completed`, `quiz_scored`, API §8.2) | Their shape is not defined anywhere; the WebOS accepts none until it is, so no pack can report progress yet | Contract §5.2 / API §8.2 |
| 4 | Translations beyond English | The table is ready; no other language's text exists | Shell translators |
| 5 | Measured load on the minimum spec | Only measured on Chromium on x86 so far; the real Pi waits (no real-Pi testing yet) | Directive 01 rigs |
| 6 | ~~Pictures in reader view~~ | Closed 2026-11-29: the WebOS loads them from `GET /packs/{uuid}/image` on its own origin, so the pack zone keeps `Cross-Origin-Resource-Policy: same-origin`. Images only, and served with `sandbox`, so an SVG with a script runs nothing, even opened on its own (checked in the browser). | |
| 7 | ~~The pack id for an install~~ | Closed 2026-11-29: `GET /installs/sources` gives each file's `archive_uuid` from its header. | |
| 8 | ~~Everyone on the box~~ | Closed 2026-11-29 by `GET /profiles` and the People section. Editing roles and removing people followed in stage 8. | |
| 9 | ~~Backups on a drive~~ | Closed 2026-11-29: `GET /drives` lists each drive's backups. | |

## 8. Stages

1. **The shell** (built 2026-11-29): sign-in, the desktop and phone shell, Library, Reader, Search, Settings, About. Served by `deltd`, checked in a real browser.
2. **Personal reading** (built 2026-11-29): bookmarks, highlights with notes, reading lists, history and export (API §6.5, §6.7) as apps and as reader tools; reader mode; `pack_opened` and `pack_closed` progress events.
3. **Classroom** (built 2026-11-29): a teacher's lists assigned to a class and who opened or completed each item (API §6.6, HTTPS), sign-in cards to print, the class's students.
4. **Box settings, the Admin Dashboard** (built 2026-11-29): `base-addons-admin.md` §8 on the admin endpoints (API §6.8), over HTTPS with re-confirmation: overview, packs, add-ons, Wi-Fi and network, backups and restore review, activity.
5. **Measure** (done on the emulated ARM64 box 2026-11-29, §5): the same bytes as on x86, forty phones at once whole, `deltd` about 1 MiB more; the capacity record counts the screen. Speed on a real board waits for hardware testing.
6. **What the WebOS found** (built 2026-11-29): People, pack installs without an id, backups listed on a drive.
7. **Pictures in reader view** (built 2026-11-29).
8. **The role editor** (built 2026-11-29): roles made, changed and deleted; people changed and removed (API §6.1, `identityd.md` §5.2).
9. **Guest access** (built 2026-11-30): "Allow Guest access" (`identityd.md` §5.3) and the admin's per-pack Guest choice in deltd's catalog (contract §11). Printing a Guest card from the WebOS followed in stage 24.
21. **Classes** (built 2026-11-30): classes as records in `identityd`, the Classes section in Box settings, a home screen notice for one class.
22. **The box screen** (built 2026-11-30): one class's names, what opens after sign-in, and Simple mode on the screen plugged into the box.
23. **Support file and activity export** (built 2026-11-30): two files to a drive, for whoever helps the admin.
24. **A Guest card** (built 2026-11-30): one printable card for walk-in visitors' phones.
25. **Licences and help in About** (built 2026-11-30): each pack's licence and credit, the licences of the software in DeltOS, and where to get help.
26. **Internet over Wi-Fi** (built 2026-11-30): the box joins a school's or a home's Wi-Fi on a second radio, beside its own.
27. **The box heals itself** (built 2026-12-08): frozen services restarted, damaged data not restarted on, and the admin told before the box gives up (Track E §23.5); a damaged network registry is named on the Overview too (shelld `services` listing `damaged_data`).
28. **The box keeps its health** (built 2026-12-08): `deltos-healthd` (F5), the last 24 hours on the Overview, a week of service events in Health (`docs/box-health.md`).
29. **Other boxes show their health** (built 2026-12-08): a paired box's status carries its health summary (`docs/fleet.md` §3.5).
30. **When the box was last backed up** (built 2026-12-08): a stamp written by every backup and restore, in `/status` and a paired box's status (`docs/box-backup.md` §7a).
31. **A mark in the top bar when the box needs its admin** (built 2026-12-08): the Overview's "Needs you", counted wherever the admin is (`js/needs.js`).
32. **The health history in the support file** (built 2026-12-08): a week hour by hour and the services' events (`docs/shelld.md` §3.6).
33. **The add-on platform, designed** (2026-12-08): `docs/addon-platform.md`; built in stages 34 to 36.
34. **Add-ons run** (2026-12-08): a compose add-on installed from a drive runs
    under Podman and systemd, one unit per service, on its own loopback
    port, unprivileged, inside its memory guard and with no internet unless
    its manifest asks; healed when it freezes; stopped and started from Box
    settings' Add-ons; removed with nothing left (`docs/addon-platform.md`
    §14). Its services show in Health and services.
35. **Opening add-ons** (2026-12-08): the launcher lists the add-ons this
    person may open, under "Add-ons"; one opens in a new tab at its own
    address (`media.deltos.lan`), let in by `deltd` with a one-time code and
    checked on every request against the live session; signing out shuts
    it (`docs/addon-platform.md` §15).
36. **The add-on platform measured** (2026-12-09): Box settings' Add-ons
    list shows each add-on's address with an Open button; the platform's
    floor is now measured on the emulated box, 8 MiB per running add-on and
    51,416 KiB installed, instead of 768 MiB / 8 GiB
    (`docs/addon-platform.md` §16).
37. **Updating add-ons** (2026-12-09): Box settings' Add-ons page offers
    Install, Update or nothing for each bundle on a drive, says plainly when
    nobody has measured enough to tell whether it fits, asks before going
    back, and lists only add-ons (it had shown the base services as
    removable ones) (`docs/addon-platform.md` §17).
38. **Video and music designed** (2026-12-10): the first real add-on is
    DeltOS's own app, not Jellyfin (Commander, 2026-12-10: build our own):
    the box's videos and music played in the browser's own player, nothing
    converted on the box (`docs/media-hub.md`).
39. **Video and music built** (2026-12-10): `crates/deltos-media` lists the
    folders it is given in Videos and Music, plays by byte range with
    captions from a `.vtt` beside a video, keeps each person's place for
    "Carry on", lets the curator (`media.curate`, HTTPS) hide a file, and
    greys files a browser cannot play with what to do (`docs/media-hub.md`
    §2–§5).
40. **The Video and music bundle** (2026-12-10): one static program as a
    one-program image, 2.6 MB signed, built by
    `system/addons/media-hub/build.sh` with the tools in `system/addons/`;
    the emulated box installs it, opens it as a student and as the admin,
    and measures it (`docs/media-hub.md` §6–§7).
41. **Folders from drives** (2026-12-10): Box settings → Add-ons gives
    Video and music a top-level folder of an open drive as video or music,
    read-only, found again whenever that drive is opened and let go before
    it is ejected (`docs/media-hub.md` §4a).
42. **Wiki** (2026-12-11): the second add-on of our own (`crates/deltos-wiki`,
    Track H's H6, `docs/wiki.md`): pages a class writes together in Markdown,
    laid out on the box with nothing typed able to run, every version kept
    with who made it and any put back, a save from an old version refused
    rather than lost, search, and a teacher over HTTPS locks, removes and
    brings back pages.
43. **The Wiki bundle** (2026-12-11): one static program as a one-program
    image, built by `system/addons/wiki/build.sh`; the emulated box installs
    it, opens it as a student and as the admin, writes, is refused an old
    save, searches, locks, restarts and measures it (`docs/wiki.md` §5).
44. **Books** (2026-12-11): the third add-on of our own (`crates/deltos-books`,
    Track H's H11, `docs/books.md`): the e-books and audiobooks in folders
    from drives, an EPUB read part by part with nothing in it able to run,
    a PDF in the browser's own viewer, an audiobook track after track, each
    person's place kept, EPUBs downloaded for an e-reader, and a teacher over
    HTTPS hides a book from everyone else.
45. **Folder kinds, and the Books bundle** (2026-12-11): an add-on's manifest
    names the kinds of drive folder it reads (`run.folders`: video, music,
    books), shelld gives it only those and Box settings offers only those;
    the emulated box installs Books, gives it a folder as books, reads,
    listens, hides, restarts and measures it (`docs/books.md` §4, §7).
46. **E-reader apps** (2026-12-11): Books' OPDS catalogue reached with an
    app key (`docs/books.md` §9, `docs/addon-platform.md` §18).
47. **A clean desktop** (2026-12-17, Commander's review of the demo): the
    desktop keeps nothing fixed to it (the clock, Continue reading, Your
    library and Apps cards are gone; apps open from the shelf, the launcher
    and search; a phone's home is its apps). **Notifications** have their own
    bell in the top bar, apart from Box settings: what needs the admin (the
    same list as the Overview's Needs you, each opening its section), the
    admin's notice to everyone (read once the panel is opened), a guest's
    note and what the screen said earlier; the bell counts what is new. The
    **name at the top right** holds only the person: who they are, their
    account, their bookmarks and notes, Sign out. The look of this device
    (dark or light, larger text, colour-blind, less motion, solid panels,
    tablet layout) is in Settings' Appearance and Accessibility only, and the
    shelf's quick-settings button is gone. Continue reading and the packs the
    admin put first now head Library.
48. **Files** (2026-12-17, Commander's DeltOS Hub: every person their own
    space, cloud storage first): the fourth add-on of our own
    (`crates/deltos-files`, Track H's H5, `docs/files.md`): each person's own
    files and folders at `files.deltos.lan`, put in from any device in parts
    of 8 MiB (so a cut-off upload carries on, and no request outlasts
    `deltd`'s 60 s), opened in place when a browser can show them safely and
    downloaded otherwise, a Bin kept 30 days, read-only links for others on
    the hub, a limit per person (1 GiB unless the admin says otherwise) and
    a reserve the box always keeps free, with a Manage page for the admin
    over HTTPS.
49. **The Files bundle** (2026-12-17): one static program as a one-program
    image, built by `system/addons/files/build.sh`; the emulated box installs
    it, puts a 10 MiB file in through `deltd` in two parts, gets it back whole
    and by range, refuses it to anyone else, opens it through a link, sets a
    limit as the admin over HTTPS and refuses the next upload before a byte
    is sent, restarts and measures it (`docs/files.md` §8; about 2.9 MiB
    resident).
50. **Messages, the back end** (2026-12-18, Commander: the messaging back
    end first, then its page): the fifth add-on of our own
    (`crates/deltos-messages`, Track H's chat, `docs/messages.md`) at
    `chat.deltos.lan`: conversations between two people, groups of up to
    50 and one per class; a student writes to their own class and to
    teachers only, a teacher to anyone; plain text, changed or removed by its
    writer, read places and "seen" between two people, blocking, new
    messages by long poll (25 s, no WebSocket), reports carrying the message
    and the five before it, and moderators over HTTPS removing, muting or
    dismissing, each recorded. The platform gained the box's people for an
    add-on that asks (`identityd` `directory`, `deltd`'s
    `/.deltos/directory`), the `X-DeltOS-Class` header and
    `GET /notifications` for the bell (`docs/addon-platform.md` §19). Its
    bundle (`system/addons/messages/build.sh`) is installed, used through
    `deltd` and measured on the emulated box. The page itself is stage 51.
51. **Messages, the page, and the bell** (2026-12-18): the Messages page
    (`crates/deltos-messages/web/`): conversations beside the open one (one
    at a time on a phone), bubbles, replies quoted, links, changed and
    removed messages, "Seen", groups made and run, blocking, reports and
    moderators' Reports over HTTPS, all live by long poll
    (`docs/messages.md` §12). The bell asks the box what is new in the
    add-ons that take part (every minute while in front and when opened),
    counts it, lists each add-on's newest items, and opens the add-on at
    the item's place through its one-time code (the place rides as the
    address's fragment). Browser check 188/188.
52. **Email, the back end** (2026-12-18): the sixth add-on of our own
    (`crates/deltos-mail`, Track H's H9, `docs/mail.md`) at
    `mail.deltos.lan`, replacing the Maddy and Roundcube draft: letters
    between the hub's people with subjects, To, Cc and Bcc, a whole class
    for teachers, up to ten attached files, each person's own folders
    (Inbox, Sent, Archive, Bin emptied after 30 days, starred), drafts kept
    on the box, replies and forwards, search, blocking, and reports removed
    by moderators over HTTPS. **No SMTP at all**, so no letter can leave the
    box (Track H §12's boundary, by construction). What a person sends
    counts against them (512 MiB), at most 60 letters an hour. It uses the
    platform pieces Messages added (directory, class header, bell) and
    changed no core code. The page is stage 53.
53. **Email, the page** (2026-12-18): folders, the letters in one and the
    open letter side by side (on a phone one at a time), search, reading
    with files opened safely or downloaded, writing with name chips for
    To, Cc and Bcc, files attached, a draft kept on the box as it is typed,
    replies, forwards, starring, archiving, the Bin, blocking and
    reporting, and moderators' Reports over HTTPS, live by long poll
    (`docs/mail.md` §12). The bell already counts new letters (stage 51).
