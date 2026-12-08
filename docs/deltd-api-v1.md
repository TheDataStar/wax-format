# deltd API v1

*Design, no code. Written against SPEC v0.12 and `docs/cross-track-contract.md` on `main` (merge `8ada2fe`). Drafted 2026-11-16 in the Delt design thread; reviewed and revised 2026-11-20 before landing here. The review record is §12.*

**What this document owns:** the public, versioned API of `deltd`, the one server on the box that serves every pack and answers every Library request from the WebOS, the Classroom app and the Wax Service Shell (WSS); and how `deltd` serves pack content.

**What it does not own:** contract values (cited, never restated as binding), the `.wax` bytes (SPEC.md), and the checks for changing the box, which are `docs/privilege-boundary.md`'s. Every admin endpoint here only checks and hands off to `deltos-shelld` as that document says.

---

## 1. In short

- **Two surfaces.** The API sees who is signed in; pack content never does. That split keeps an untrusted pack away from anyone's session.
- **Pack pages are served exactly as built,** with exact caching, byte ranges for video, and `410 Gone` for pages an update removed. They are served only to people who signed in, on hostnames issued to them.
- **Every endpoint names its permission,** and anything unnamed is denied. Endpoints that change the box, or show a class's progress, also need HTTPS and a sign-in made over HTTPS.
- **Notes stay private.** Teachers see who opened an item they assigned, never what anyone wrote and never anything else anyone read.
- **The two contract problems the first draft found are fixed in the contract** in the same pull request: people are no longer capped at 32 per box, and progress is credited through the signed-in session (contract §8, §5.2).

## 2. Where things live

`deltd` answers on two kinds of hostname, and the split is the main security property. It does its own hostname routing, so this holds at the Kiosk profile too, where there is no reverse proxy (Track A §20.3).

| Surface | Hostname (contract §8) | Sees the sign-in? | Serves |
|---|---|---|---|
| **WebOS and API** | `home.deltos.lan` — **one origin for both** (contract §8, decided 2026-11-21) | Yes: `identityd`'s session cookie, set on this hostname only | The WebOS's own files, and `/api/v1/...` JSON |
| **Pack content** | `pack-<pack_index>-g<pack_generation>-<pack_partition>.deltos-packs.lan` | Never. No cookie is set or read on this zone. | The pack's pages and media, raw, inside the WebOS's sandboxed frame |

- **One origin for the WebOS and the API** means no cross-origin requests between them, so no CORS (the browser rules that let one site call another) is ever turned on. `deltd` answers no CORS request on any surface.
- **The kiosk uses the same hostname,** over HTTPS (privilege boundary §10). There is no separate loopback address for the box's own screen any more (contract §8).
- **Who the caller is.** The API learns the person from `identityd`'s session, never from a field in the request. The pack zone learns nothing about who is reading beyond the pack partition in the hostname, which keeps one person's in-pack storage apart from another's and is never treated as proof of identity on its own. Anything tied to a person (a note, a progress event) is written through the API.
- **Plain HTTP.** Visitors' phones reach both surfaces over plain HTTP; HTTPS where the box's certificate is installed (contract §16). No endpoint a visitor uses may need a browser feature that requires a secure connection.

## 3. Rules every endpoint follows

1. **Public and versioned.** Everything is under `/api/v1`. Within v1, changes are additive only: new endpoints, new optional fields, new error codes. Removing or changing anything is v2, served alongside v1 until callers move.
2. **Described by a machine-readable document.** `GET /api/v1/openapi.json` is the contract for callers; CI checks the server against it.
3. **JSON in and out,** UTF-8, field names in `snake_case`. Pack identity is always the canonical hyphenated `archive_uuid` (contract §11). Requests with a body must send `Content-Type: application/json`.
4. **Permission per endpoint.** Every endpoint names the permission it needs (contract §4), or says it needs none. Default is deny. The check runs against the signed-in person's **effective permissions, and scope** where the permission is scoped (for example `progress.view` for one's own class), looked up live from `identityd` on every request.
5. **Secure only where it changes the box.** Endpoints marked **Secure** below need an HTTPS request **and** a session made over HTTPS (privilege boundary §4.1). Otherwise they answer `secure_connection_required`.
6. **Writes are protected against forgery.** Every `POST`, `PUT`, `PATCH` and `DELETE` needs the session, an `Origin` header exactly equal to the WebOS's own origin, and the session's anti-forgery token in `X-Delt-CSRF` (privilege boundary §4.3, §7 rule 7). `GET` and `HEAD` never change anything.
7. **Lists page with a cursor**, never a page number, so results stay stable while packs update. Each list returns `items` and `next`.
8. **Long jobs return a job.** Installs, updates, conversions, backups and exports answer `202` with a job id; `GET /api/v1/jobs/{id}` reports state in contract §7.2's words where they apply.
9. **Language follows the person.** Error titles and labels come in the language the person chose, falling back to `Accept-Language` (contract §16, translatable interface).
10. **Caching is exact, and private data is never cached.** Anything derived from pack content carries an ETag built from the content hashes it came from. Everything under `/me`, `/session` and `/classes` is `Cache-Control: no-store`, so a shared browser never keeps someone's notes or a class's progress.
11. **Nothing leaves the box.** The API makes no outbound calls except the catalog sync and peer transfers an admin set up (contract §16).
12. **Safe page headers.** Every WebOS and API response carries `Content-Security-Policy` with `frame-ancestors 'none'` (and `frame-src` limited to the pack zone on WebOS pages), `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`; over HTTPS, also `Strict-Transport-Security` for the WebOS hostname only (privilege boundary §7 rules 14, 17).

## 4. Pack content

On the pack zone `deltd` is a plain, fast file server: `GET` and `HEAD` on the entry's path, nothing else. It never rewrites a page and never injects a toolbar. The WebOS draws the reading tools around the pack's frame, which is how the pack stays exactly as its author built it.

### 4.1 What a request finds

| The request finds | Response |
|---|---|
| A normal entry | `200` with the entry's `mime` type, or `206` for a byte range |
| An alias (redirect) | `301` to the target's path; one hop at most (SPEC §5.3) |
| A deleted page (tombstone, SPEC §5.5.1) | `410 Gone`, so a bookmark to a removed page says it was removed rather than "not found" |
| Nothing | `404` with a small page in the box's default language (the pack zone does not know the person) |
| `/` | `302` to the manifest's `entry_point` |
| A corrupt entry (hash mismatch) | `500` and a health event; never the bad bytes |
| A compression method it does not know | `500`; refuse rather than guess (SPEC §3) |
| A hostname it did not issue, or no longer serves (§4.4) | `404`, the same page as "nothing", before any lookup |
| Any method other than `GET` or `HEAD` | `405` |

### 4.2 Headers on every pack response

- **`ETag`** is the entry's `sha256` for the plain representation, and the same value with a `-zst` suffix for the zstd-encoded one, with **`Vary: Accept-Encoding`**. Two encodings of the same page are two different byte strings, so they need two tags; the hash part stays the same across editions when the page did not change. `If-None-Match` answers `304`.
- **`Accept-Ranges: bytes`** on plain (not encoded) responses, so video seeks. Media is stored uncompressed, so a range is a direct read. A range request for a text entry is answered from its decompressed bytes.
- **`Content-Security-Policy`** keeps a pack inside its own origin: every fetch directive limited to `'self'` (plus `data:` and `blob:`), `form-action 'self'`, `base-uri 'self'`, and `frame-ancestors` limited to the WebOS origin. A pack cannot phone home, reach the API, post a form to the API, or be framed by anything but the WebOS.
- **`Cross-Origin-Resource-Policy: same-origin`**, `X-Content-Type-Options: nosniff` and `Referrer-Policy: same-origin`.
- **No `Set-Cookie`, ever,** and any incoming `Cookie` header is dropped before lookup.
- **`Cache-Control`:** HTML entries are `no-cache` (the browser keeps them but asks every time, and a `304` is cheap), so a hostname that stops being served (§4.4) stops working at once. Other entries may be kept until their ETag changes.

Search, contents lists and everything else about a pack are on the API, not the pack zone.

### 4.3 Compression and plain HTTP

The draft promised "compressed bytes passed straight to the browser". That holds less often than it sounds, and the difference matters for speed on a 2 GB box:

- Browsers advertise `zstd` in `Accept-Encoding` **only over HTTPS**. Visitors use plain HTTP (contract §16), so for them `deltd` always decompresses on the box. **To be confirmed on the target phone browsers during testing.**
- Entries stored with the shared dictionary (ADR-0001, SPEC §3) are always decompressed on the box, since a browser cannot use the pack's dictionary.
- So passthrough applies only to plain-zstd entries sent to HTTPS clients. Read-speed measurements for `deltd` must include box-side decompression per request on the minimum spec, since that is the common visitor path.
- **Everyone else gets gzip** (added 2026-11-22): a text-like entry the pack stored compressed, asked for whole, of at least 1,024 bytes, is gzipped (level 6) for a browser that accepts gzip, with ETag `"<sha256>-gz"`. Measured: 3.1× fewer bytes per page for 2.5× the CPU (`crates/deltlib/NOTES.md`, "gzip for browsers"). No range on a gzipped response; a range request gets the decoded bytes as before.

### 4.4 Which pack hostnames are served

A pack hostname carries three parts (contract §8): the pack's `pack_index`, its `pack_generation`, and a `pack_partition`, a random value `identityd` issues for one person on one browser (privilege boundary §4.4). `deltd` serves a pack hostname only when all of these hold:

1. the `pack_index` holds an installed pack and the generation is that index's current one;
2. the partition was issued and belongs to a person with a **live session on the browser it was issued for**;
3. that person may see this pack (§5).

What this gives, in plain words:

- **A device that never signed in cannot read packs.** There is no anonymous way in (Track F §22).
- **`guest_accessible` is enforced,** not just a launcher filter: a Guest's partition is refused on a pack Guest may not see.
- **Signing out shuts that person's pack hostnames on that browser.** Their in-pack storage stays in the browser, but no page of theirs will load again for the next person using it, because HTML is revalidated on every load (§4.2). On the kiosk, `identityd` also has the box clear it (privilege boundary §9).
- **A new pack at a reused index never inherits a removed pack's storage,** because its generation is higher.

`deltd` keeps the live set in memory, updated by `identityd` at every sign-in and sign-out, so the check costs no extra round trip per request.

## 5. Who may see which packs

- **Signed in** means any live session, Guest included. A Guest sees only packs marked `guest_accessible` (contract §11), or that an admin has opened to Guest in the catalog, and can store nothing.
- v1 has **no per-pack restriction beyond Guest.** Every other signed-in person may see every installed pack. Restricting a pack to some people (a teacher's answer key, say) is an open product question (§10).

## 6. Endpoints

Eight groups. "Signed in" means any live session (§5). "Not Guest" excludes the Guest profile. **Secure** marks the endpoints of §3 rule 5. Permission names are contract §4's; `lists.assign` is contributed by the Classroom app's manifest (contract §15). All paths are under `/api/v1`.

### 6.1 Session

These are `identityd`'s: `deltd` forwards them to `identityd` over its local socket and adds nothing.

| Endpoint | Does | Needs |
|---|---|---|
| `GET /session` | Who is signed in: display name, their class or group (`class_or_group`, added 2026-11-29 so the WebOS can show a student their class's lists), effective permissions, whether the session is plain or secure, when it ends, and the anti-forgery token | None (answers `not_signed_in`) |
| `POST /session` | Sign in. Makes a new session id every time; sets `delt_session`, or `__Host-delt_session` over HTTPS | None; rate-limited per device |
| `DELETE /session` | Sign out of this browser; shuts this person's pack hostnames on it (§4.4) | Signed in |
| `DELETE /me/sessions` | Sign out everywhere | Signed in, not Guest |
| `GET /sign-in/profiles` | The tap-your-name list for passwordless sign-in | None, **kiosk only** |
| `POST /session` with `sign_in_code` | Sign in a passwordless person with their sign-in card; makes a remembered device (`delt_device`) and a plain session | None; rate-limited per device |
| `POST /session` with no body, on a remembered device | Start a new plain session for the remembered person | None |
| `DELETE /me/device` | Forget this device | Signed in |
| `POST /classes/{id}/members/{profile_id}/sign-in-card` | Issue a new sign-in card; the old one stops working | `profile.manage`, for that class · **Secure** |
| `GET /classes/{id}/members/{profile_id}/devices` and `DELETE …/devices/{device_id}` | See and remove a student's remembered devices | `profile.manage`, for that class · **Secure** |

**Built 2026-11-21** (`docs/identityd.md`), with these additions, all forwarded to `identityd` like the rows above:

| Endpoint | Does | Needs |
|---|---|---|
| `GET /sign-in/check?sign_in_name=` | Whether this name may sign in with a password over this connection, asked before the password box is shown, so a teacher on plain HTTP is told to use their certified device before typing it | None |
| `POST /profiles` | Create a profile (`display_name`, `kind`, `sign_in_name` and `password` for passworded people, `class_or_group`, `roles`) | `admin.console`; or `profile.manage` for the class, for a passwordless student in it · **Secure** |
| `GET /classes/{id}/members` | The people in a class, with each one's card expiry and number of remembered devices | `profile.manage`, for that class · **Secure** |
| `GET /profiles` | Everyone who can sign in (never the guest), each as in a class listing plus `class_or_group`; for Box settings' People (added 2026-11-29) | `admin.console` · **Secure** |
| `PATCH /profiles/{id}` | Change a person's `display_name`, `class_or_group` (`null` takes them out of it) and `roles` (the whole list of `{role, scope}`, replacing theirs); fields left out stay. Answers the person as in `GET /profiles`. Refused for Guest, for the `guest` role, and when no one who signs in with a password would still hold `admin.console` box-wide (added 2026-11-29) | `admin.console` · **Secure** |
| `DELETE /profiles/{id}` | Remove a person and everything kept about them: sign-in, card, remembered devices, sessions, progress events (`identityd`), and their bookmarks, highlights, notes, lists, history and export files (`deltd`); lists they gave a class stay with the class. Irreversible, so answered `confirmation_required` until the body carries `confirm_password`. Never oneself, never Guest, never the last admin (added 2026-11-29) | `admin.console` · **Secure** · re-confirm |
| `POST /guest-access/sign-in-card` | A new card for the one Guest (WebOS stage 24, added 2026-11-30): answers the card as the class card route does; only while Guest access is on, and a new card stops the last | `profile.manage` box-wide · **Secure** |
| `GET /classes`, `POST /classes` `{"name"}`, `PATCH /classes/{id}` `{"name"}`, `DELETE /classes/{id}` | The box's classes as records (WebOS stage 21, added 2026-11-30, `identityd.md` §5.5): each with `name`, `created_at`, `members` (people whose class it is), `staff` (`{profile_id, display_name}` of everyone holding a role for it) and `lists` (lists given to it, from deltd's store). A rename carries the class's people, its grants, its lists and a home screen notice for it; only a class no one is in and no one holds a role for is removed, taking its lists and notice. A class in a path is percent-encoded (this now also holds for the `/classes/{id}/members…` routes) | `admin.console` · **Secure** |
| `GET /box-screen` and `PUT /box-screen` `{"class": name or null, "opens": "home"\|"library"\|"search"\|"saved"\|"classroom", "simple": bool}` | How the screen plugged into the box starts (WebOS stage 22, added 2026-11-30): the class whose names the tap list shows (`GET /sign-in/profiles` filters to it and keeps Guest's tile, and now also gives `screen`), the app opened after sign-in, and Simple mode. `GET` answers the box's own screen without sign-in (adds `this_screen`), or an admin over HTTPS. Kept in deltd's catalog (schema 4); nothing goes to shelld | `GET`: the screen itself, or `admin.console` · **Secure**; `PUT`: `admin.console` · **Secure** |
| `GET /guest-access` and `PUT /guest-access` `{"allowed": true\|false}` | Whether the one shared Guest may sign in (track F §22, "Allow Guest access"), off on a new box. Allowing makes Guest if there is none; stopping ends every Guest session and takes back Guest's card and remembered devices at once (added 2026-11-30) | `admin.console` · **Secure** |
| `PUT /packs/{uuid}/guest-access` `{"guest_accessible": true\|false\|null}` | The admin's choice whether Guest may read a pack, over its manifest's `guest_accessible`; `null` goes back to the pack's own. Kept in deltd's catalog by pack id (contract §11), so a reinstalled pack keeps it. Pack listings now also give `guest_by_author` and `guest_override` (added 2026-11-30) | `content.install` · **Secure** |
| `GET /roles` | Every role (`name`, `built_in`, `all_permissions`, `permissions`, `holders`: how many people have it) and `permissions`, the catalogue roles are made from: base DeltOS's and any already in a role (contract §4.1; app manifests' join it with G1) (added 2026-11-29) | `admin.console` · **Secure** |
| `PUT /roles/{name}` | Make a role or replace what it holds: `{"permissions": [...]}`, each from the catalogue. A name is 1–32 of `a-z 0-9 . _ -`. `admin` holds everything and is not edited; `guest` may be, but takes no secure-only permission. Refused if no admin would be left. Changes reach live sessions at their next check (added 2026-11-29) | `admin.console` · **Secure** |
| `DELETE /roles/{name}` | Delete a role an admin made, once no one has it; built-in roles stay (contract §4.2) (added 2026-11-29) | `admin.console` · **Secure** |
| `GET /security/sessions` | The secure sessions open now (teachers' and admins' over HTTPS): each with `session_id` (the first 32 hex digits of its stored hash; it names the row and signs nobody in), `display_name`, `kiosk`, `this_session`, `started_at`, `last_active`, `ends_at`; `setup_password` (the asker still uses the password provisioning printed); `password_admins`; and `lengths`, how long each kind of session, a remembered device and a card last (identityd `policy`). For Box settings' Sign-in and security (added 2026-11-30) | `admin.console` · **Secure** |
| `DELETE /security/sessions/{session_id}` | End one secure session: that person is signed out on that device at once. Not the admin's own (signing out is for that) (added 2026-11-30) | `admin.console` · **Secure** |
| `PUT /me/password` | Change one's own password with the current one; every session of the person ends | Signed in · **Secure** |
| `PUT /profiles/{id}/password` | Reset a passworded person's password; their sessions end | `admin.console` · **Secure** |

`POST /session` takes `{"sign_in_name", "password"}`, `{"sign_in_code"}`, `{"profile_id"}` (kiosk only), or no body on a remembered device. `DELETE /session?forget_device=true` also forgets the remembered device; `DELETE /me/device` forgets it and signs this browser out. A successful sign-in answers with the session (as `GET /session`, including `csrf_token`) and sets `delt_session`, the browser id `delt_browser` and, after a card, `delt_device` (their `__Host-` names over HTTPS). "The kiosk" is a request whose connection comes from the box itself (loopback).

**Passwordless people sign in off the kiosk with a teacher-issued sign-in card** (decided 2026-11-20, privilege boundary §10). `GET /sign-in/profiles` is answered only on the kiosk, because listing every student's name to any device on the Wi-Fi is itself a privacy leak. A sign-in code never makes a secure session, and never signs in anyone with a password. **Teacher and admin passwords are HTTPS only** (decided 2026-11-20): `POST /session` with a password for a person who holds any secure-only permission is refused over plain HTTP with `secure_connection_required`.

**The box's certificate** (built 2026-11-21, `docs/box-certificates.md` §5). Answered over plain HTTP too, with no session, because a device that does not trust the box yet cannot use HTTPS with it. Nothing in it is secret; the person compares the fingerprint with the one the box shows itself before trusting it.

| Endpoint | Does | Needs |
|---|---|---|
| `GET /certificate` | The box CA's SHA-256 fingerprint, the download path, and whether HTTPS is running | None |
| `GET /notices` | The licences of the software in DeltOS (WebOS stage 25, added 2026-11-30): DeltOS's own, and each outside crate built into a box program with its version, licence and the licence and notice files it carries. Built into `deltd` from Cargo.lock by `system/make-notices.py`; the same for everyone, gzipped, revalidated by ETag | None |
| `GET /certificate/ca.crt` | The box CA's public certificate (DER, `application/x-x509-ca-cert`) to install on a device | None |

### 6.2 Library

| Endpoint | Does | Needs |
|---|---|---|
| `GET /packs` | Installed packs the person may see, filterable by language, category, outdated; each with its manifest's `license`, `attribution` and `source_url` (contract §11, added 2026-11-30 for About's credits) | Signed in |
| `GET /packs/{uuid}` | Manifest, edition, size, live page count, search status and tokenizer, and this person's **pack hostname on this browser** | Signed in |
| `GET /packs/{uuid}/pages?prefix=` | Page list in path order, for browsing and A to Z indexes | Signed in |
| `GET /packs/{uuid}/random` | A random article (uses the article list once the format adds it, ask F6) | Signed in |
| `GET /catalog` | Packs available from the catalog, with the box's verdict: fits, needs more storage, needs more RAM | Signed in |
| `GET /updates` | Every outdated pack with the exact download size and whether it applies to this edition (SPEC §7.4) | `content.install` |

### 6.3 Search

| Endpoint | Does | Needs |
|---|---|---|
| `GET /search?q=&packs=&lang=&category=&cursor=` | One query across every pack the person may see, fused by rank (Reciprocal Rank Fusion, contract §13 decision 6), grouped by pack, with snippets. Packs whose tokenizer the box cannot run are listed as skipped, never silently left out. | Signed in |
| `GET /suggest?q=` | Title completion across packs, using each pack's declared title fold | Signed in |
| `GET /search/packs/{uuid}?q=` | The same, inside one pack | Signed in |

### 6.4 Reading

| Endpoint | Does | Needs |
|---|---|---|
| `GET /packs/{uuid}/outline?path=` | The page's sections, for the contents list and for anchoring notes (needs the chunks table, ask F3) | Signed in |
| `GET /packs/{uuid}/reader?path=` | The page's readable text and images without layout, for reader mode and large text | Signed in |
| `GET /packs/{uuid}/image?path=` | One of the page's pictures for reader mode, on the WebOS's own origin (added 2026-11-29): `image/*` entries only, the pack's visibility as for the page, `default-src 'none'` with `sandbox` so an SVG runs nothing, `ETag`, `private, no-cache`. The pack zone's `Cross-Origin-Resource-Policy: same-origin` (§4.2) stays as it is. | Signed in |
| `GET /packs/{uuid}/speech?path=` | Sentences with audio from the box's text-to-speech, so the WebOS can highlight each sentence as it plays | Signed in, when the box's measured resources allow it |
| `POST /progress-events` | The WebOS reports `pack_opened` and `pack_closed`, and relays `unit_completed` and `quiz_scored` from a pack frame (§8.2) | Signed in, not Guest |

### 6.5 Personal (private to the person, never shown to anyone else)

| Endpoint | Does | Needs |
|---|---|---|
| `GET/POST/PATCH/DELETE /me/bookmarks` | Saved pages | Signed in, not Guest |
| `GET/POST/PATCH/DELETE /me/highlights` | Highlighted passages, each with an optional note | Signed in, not Guest |
| `GET/POST/PATCH/DELETE /me/lists` | The person's own reading lists | Signed in, not Guest |
| `GET /me/history` and `DELETE /me/history` | Pages read, newest first; clearable | Signed in, not Guest |
| `GET /me/needs-attention` | Highlights whose passage changed in an update and need re-anchoring | Signed in, not Guest |
| `GET /me/export` | Everything above as one file, so a learner can take their notes with them | Signed in, not Guest |

A highlight's anchor stores the pack, the page path, the section id and the quoted text. After an update the box re-finds the quote; if it cannot, the highlight is flagged, never moved silently. No permission, `admin` included, reads another person's `/me` data; the endpoints take no person argument at all.

### 6.6 Classroom (for the Classroom app)

Classes are `identityd`'s `class_or_group` (Track F §3).

| Endpoint | Does | Needs |
|---|---|---|
| `POST /classes/{id}/lists` | Assign a reading list to a class | `lists.assign`, for that class |
| `GET /classes/{id}/lists` | Assigned lists, for teacher and students | Member of the class, or its teacher |
| `GET /classes/{id}/lists/{list}/progress` | For each item on that list, who has opened it and who has completed it | `progress.view`, for that class · **Secure** |

The progress view reports **only the items on the assigned list.** The events behind it record more (contract §5.2), but no endpoint shows a teacher anything else a student read, and never their notes.

**As built (2026-11-29, `crates/deltlib/src/classes.rs`).**

- `POST /classes/{id}/lists` takes `{"list_id"}`, one of the teacher's own §6.5 lists, and assigns a **copy** of it as it is then (`201`). Later edits to the teacher's own list change nothing the class was given. `DELETE /classes/{id}/lists/{list}` takes an assigned list back, with the same permission (added here).
- `GET /classes/{id}/lists` answers anyone whose class is `{id}`, and anyone holding `lists.assign` or `progress.view` for it. Assigned lists are kept in `deltd`'s store beside personal data (`personal.sqlite`, schema 2).
- `GET /classes/{id}/lists/{list}/progress` gives `members` (the class's students, not its teachers) and, for each item, `opened` and `completed`, each a list of `{profile_id, display_name}`. `identityd` answers it (`class_progress`): it checks `progress.view` for the class over a secure session itself, and it is asked about exactly the list's items.
- **An event counts for an item** when its `pack_id` is the item's pack and its payload's `path` is the item's path. *Opened* is `entry_viewed`, which `deltd` records with the page path (§8.2). *Completed* is `unit_completed`, relayed from the pack with the page in `payload.path` (decided 2026-11-29: contract §5.2 leaves the payload to the source, and a static page sends no `unit_completed`, so for most packs *completed* stays empty and says so rather than guessing).
- Every answer is `Cache-Control: no-store`. Another class's list, or one that is gone, answers `item_not_found`, or `permission_denied` to someone who may not see that class's progress.

### 6.7 Export

| Endpoint | Does | Needs |
|---|---|---|
| `POST /exports` | One page, a section, or a reading list as HTML, EPUB or PDF. Returns a job. Licence and attribution are written into every file. | Signed in, not Guest |
| `GET /exports/{id}/file` | Download the finished file | The person who asked |

PDF is built on the box when its measured resources allow; otherwise the job returns a print-ready page and says so (architecture doc, Q5). How long a finished file is kept is open (§10).

**As built (2026-11-29, `crates/deltlib/src/export.rs`).**

- `POST /exports` takes `{"format": "html" | "epub" | "pdf"}` and either `{"pack", "path"}` (with `"section"`, a passage ordinal from the page's `outline`, for one section) or `{"list_id"}`, one of the person's own §6.5 lists. It answers `202` with `{"job"}` and a `Location` of `/api/v1/jobs/{job}`. `GET /exports/{id}` answers the same job state; an export's job is also answered on the one jobs endpoint, `GET /jobs/{id}` (§3 rule 8), over any connection. Another person's job, or one no longer kept, answers `job_not_found`.
- **What goes in is the page's readable text and its images** (the same reading as `reader`), never its scripts or styles, so an exported file runs nothing. Images are carried inside the file (HTML: `data:` addresses; EPUB: files in the book), at most 2 MiB each and 16 MiB in all; SVG is left out because it can carry script. The job counts what was left out in `images_left_out`. A list page whose pack is gone or no longer visible is left out, not fatal. One export is at most 32 MiB.
- **Every file ends with its sources:** each pack's name, edition, licence, attribution and source, from its manifest, and "not stated in the pack" where the manifest says nothing (nothing is guessed). EPUB carries the same in `dc:rights`.
- **EPUB** is EPUB 3: `mimetype` first and uncompressed, a navigation document, one chapter per page, then the credits.
- **PDF:** no PDF engine has been measured on the minimum spec (§10 #11), so a `pdf` request makes the print-ready HTML page, with `"requested": "pdf"` and a `note` that says so (the fallback this section names).
- **Kept in memory only** (decided 2026-11-29, §10 #8): the newest 5 finished files per person, within 64 MiB for the whole box, until `deltd` restarts. Nothing is written to the box's storage, so the 32 GB question does not arise. `GET /exports/{id}/file` is `Content-Disposition: attachment` and `Cache-Control: no-store`.

### 6.8 Admin

These endpoints never act themselves. They check, then hand the job to `deltos-shelld` (privilege boundary §5). **All of them are Secure.** Endpoints marked "re-confirm" need the person's password in the request's `confirm_password` field (privilege boundary §6).

| Endpoint | shelld action | Needs |
|---|---|---|
| `POST /installs` | `install_pack`, from a catalog, drive, peer or staged-upload id | `content.install` |
| `POST /uploads` | `stage_upload` | `content.install` |
| `DELETE /packs/{uuid}` | `remove_pack` | `content.install` · re-confirm |
| `POST /packs/{uuid}/rollback` | `roll_back_pack` (SPEC §7.5) | `content.install` |
| `GET /drives` and `GET /drives/{id}/files` | listing; hands out the ids actions take | `content.install` |
| `POST /drives/{id}/mount` and `POST /drives/{id}/eject` | `mount_removable` / `eject_removable`: `{id}` is the drive's kernel name from `GET /storage`; the mount body may carry `{"for_backup": true}` to open it writable (`docs/shelld.md` §3.3, built 2026-11-30) | `content.install`; `backup.manage` to open for a backup |
| `GET /updates`, `POST /updates` and `POST /updates/rollback` | listing: the release running, the one kept, and each `.deltos-update` on a drive (signed, version, notes, newer); `POST` is `apply_update` `{"source"}`, a job; `rollback` is `roll_back_update`; both re-confirmed, `409 busy` while a job runs (`docs/shelld.md` §3.5, added 2026-11-30) | `system.update` |
| `GET /home` and `PUT /home` | What everyone's home screen shows (WebOS stage 19, added 2026-11-30): `GET` is for anyone signed in, Guest included, and answers the featured packs this person may read and the notice if it is for them; over HTTPS with `content.install` it adds `settings`, everything as kept. `PUT {"featured": [pack ids, at most 6], "notice": null or {"text" (1–200), "audience": "everyone"|"signed_in"|"class", "class": the class's name when the audience is a class, "until": seconds or null}}` (a class audience since stage 21: shown to the people whose class it is). Kept by `deltd` in its catalog; nothing goes to shelld | `content.install` for `PUT` |
| `GET /fleet`, `PUT /fleet/name`, `POST`/`DELETE /fleet/pairing-code` | Other boxes (`docs/fleet.md`, added 2026-11-30): this box's id, name and CA fingerprint, the live pairing code, and every peer kept (`sees`: this box paired with it; `seen_by`: it paired with this box); rename this box; make or withdraw the six-digit code another box pairs with (10 minutes, 5 tries, one use). `deltd`'s own; nothing goes to shelld | `fleet.manage` |
| `POST /fleet/peers`, `DELETE /fleet/peers/{id}`, `GET /fleet/peers/{id}/status` | Pair with the box at `{"address", "code"}` (an IP address, port 443 unless given; SPAKE2, `docs/fleet.md` §3.3), unpair (the other box is told when it can be reached), and ask a paired box how it is now. Pairing and unpairing re-confirmed (`confirm_password`, checked by identityd `confirm_action`) | `fleet.manage` |
| `POST /fleet/pair`, `GET /fleet/status`, `POST /fleet/unpair` | **Box to box, no person's session or `Origin`**, HTTPS only: the two SPAKE2 steps (`{"step": "start"|"finish"}`), and the two calls a paired box may make, signed with the pair's secret (`X-DeltOS-Box`, `-Time`, `-Nonce`, `-Signature`; `docs/fleet.md` §3.5). Status answers name, version, packs count, free space, capability summary, health summary, last backup time and the box's time; never people | none (the signature) |
| `GET /clock` and `POST /clock` | listing: the box's time, time zone, whether NTP is on and synchronised, whether the time is past the clock floor, and the box's time zones; `POST` is `set_clock` `{"unix_seconds"?, "time_zone"?}`, a job (`docs/shelld.md` §3.4, added 2026-11-30) | `admin.console` |
| `POST /power` | `power_box` `{"what": "restart" \| "shut_down"}`, re-confirmed; `409 busy` while a job runs (added 2026-11-30) | `admin.console` |
| `GET /storage` | listing: the box's own space (free, packs, packs' data, add-ons) and every removable drive with its format and whether it is open (added 2026-11-30) | `admin.console` |
| `POST /conversions` | `convert_zim_from_drive` (decided 2026-11-15) | `content.install` |
| `GET /network/scan` | listing | `network.configure` |
| `POST /network/join` and `PUT /network/hotspot` | `join_network` / `configure_ap` | `network.configure` · re-confirm |
| `DELETE /network/join` | `leave_network` (added 2026-11-30) | `network.configure` |
| `GET /network/wifi` and `GET /network/wifi/{radio}/scan` | listings `wifi` / `wifi_scan` (added 2026-11-30, `docs/shelld.md` §3.7): the radios and the joined network, never its password; what a free radio hears | `network.configure` |
| `GET /services` | listing: each base service's health, memory, restarts and since, and the box's load, memory, temperature and throttling (`docs/shelld.md` §3.2, added 2026-11-30) | `admin.console` |
| `GET /services/{name}/log` | listing: the last 40 journal lines of one base service (added 2026-11-30) | `admin.console` |
| `POST /services/{name}/restart` | `restart_service`, base services only until G1 | `service.restart` |
| `POST /fleet/pairings` | `pair_box` | `fleet.manage` · re-confirm |
| `GET /backups?drive=` | listing | `backup.manage` |
| `POST /backups` | `start_backup` | `backup.manage` |
| `POST /backups/{id}/review` | `review_backup`: the staged review (`docs/box-backup.md` §5) | `backup.manage` |
| `POST /backups/{id}/restore` | `restore_backup`, naming the review id and digest | `backup.manage` · re-confirm |
| `GET /system-updates` | listing | `system.update` |
| `POST /system-updates/{id}/apply` and `POST /system-updates/rollback` | `apply_update` / `roll_back_update` | `system.update` · re-confirm |
| `GET /audit` | Read the action log | `admin.console` |
| `POST /drives/{id}/support-file` and `POST /drives/{id}/activity` | Write the support file (how the box is: no names, no personal data, addresses masked) or the action log as kept to a drive open for writing; answers `{drive, file, bytes}` (shelld `save_support_file` / `export_activity`, `docs/shelld.md` §3.6, added 2026-11-30) | `admin.console` · **Secure** |
| `PUT /installs/publisher-key` | `trust_pack_key` `{"key"}`: the publisher key packs must be signed with from now on (added 2026-12-06, `docs/shelld.md` §7.3) | `content.install` · re-confirm |
| `GET /installs` and `GET /installs/sources` | listings: the packs shelld installed (with whether each can roll back, and since 2026-12-06 `publisher_key`: the key in force or `null`), and the pack files on drives and staging folders that `POST /installs` takes (added 2026-11-27) | `content.install` |
| `GET /network/leases` | listing (`docs/box-network-plan.md` §7) | `network.configure` |
| `POST /network/names` and `DELETE /network/names/{name}` | `approve_name` / `remove_name` (added 2026-11-27) | `network.configure` |
| `PUT /network/reservations/{mac}` and `DELETE /network/reservations/{mac}` | `set_address_reservation` / `remove_address_reservation` (added 2026-11-27) | `network.configure` |
| `PUT /network/uplink-sharing` | `set_uplink_sharing` (added 2026-11-27) | `network.configure` · re-confirm |
| `GET /apps` and `GET /apps/sources` | listings: installed add-ons, and bundles offered (`docs/base-addons-admin.md` §6, added 2026-11-27) | `apps.manage` |
| `POST /apps`, `POST /apps/{id}/update`, `POST /apps/{id}/rollback`, `DELETE /apps/{id}`, `PUT /apps/{id}/running` | `install_addon`, `update_addon`, `roll_back_addon`, `remove_addon`, `set_addon_running` (`docs/shelld.md` §4, added 2026-11-27) | `apps.manage`; re-confirm where shelld's action says so |

**As built (2026-11-27, `crates/deltlib/src/admin.rs`).** Each action's arguments are the request body's JSON fields, named as the action's own (`docs/shelld.md` §3, the `parse` shapes in `crates/deltos-shelld/src/action.rs`), plus the value the path names (`archive_uuid`, `backup_id`, `id`, `name`, `mac`), which the body may not repeat. shelld refuses any field outside the shape. `deltd` asks shelld which permission an action needs and whether it asks again (`describe`) before checking it, so the two can never disagree; for a re-confirm action it turns `confirm_password` into a one-use ticket with `identityd` (privilege boundary §6) and sends shelld only the ticket. A long action answers `202` with `{"job"}` and a `Location` header; anything else, `200` with shelld's result. Rows whose shelld action is not built yet (`stage_upload`, drives' `files`, conversions, `pair_box`) are not routed and answer `404`. `GET /drives` lists drives with `backup.manage`, as shelld does, and since 2026-11-29 each drive's `backups` (`backup_id`, `bytes`, `made`, newest first: the file names and sizes only, since nothing else can be read without the passphrase), so a restore picks a backup rather than typing its name. `GET /installs/sources` gives each file's `archive_uuid` from its own 128-byte header (read by shelld, never the pack's SQLite; `null` when the file is not a pack), so `POST /installs` needs nothing typed; `install_pack` checks it again. whether a content-only admin should see them waits on the drive mount actions.


Two more endpoints serve everyone:

| Endpoint | Does | Needs |
|---|---|---|
| `GET /jobs/{id}` | State of a job | The person who started it; anyone else needs `admin.console` and Secure |
| `GET /health?hours=N` | The box's health over the last N hours (1 to 2160, default 24) from `deltos-healthd`'s history: at most 288 points (average and highest load, memory, temperature; throttled at any time; least free space), the base services' restarts, stops and recoveries, and whether readings are still being taken (`docs/box-health.md` §5, 2026-12-08). HTTPS | `admin.console` |
| `GET /status` | Version, measured capability, which features are on and why; `damaged_data` names the stores deltd found damaged at start and runs without (`personal`, `fleet`; Track E §23.5, 2026-12-08); `last_backup` (`{"at", "restored_at"}` or `null`, for `admin.console` or `backup.manage` holders) says when the box was last backed up (`box-backup.md` §7a, 2026-12-08) | Signed in; `benchmark.view` for the full detail |

**As built (2026-11-30):** `capability` is the box's capability record (contract §9), read from `/var/lib/deltos/capability.json` (`deltd --capability`) on each request: `profile`, `arch`, `ram_bytes`, `storage_bytes` and `gpu` for anyone signed in, the whole record for `benchmark.view` (and `admin`). `null` while the box has not measured itself (`docs/box-capability.md`), never a guess; absent on the desktop reader, which is not a box. Box settings' About shows it in plain words. Which features are on says *which*, not yet *why*.

## 7. Errors

Every error has the same JSON shape and a code from one closed list, so the WebOS can react to the code and show the message. It follows the standard problem format (RFC 9457), served as `application/problem+json`: `status`, `code`, `title` in the person's language, `detail`, and `job` or `pack` where relevant. Pack-zone errors are small HTML pages instead (§4.1).

| Code | HTTP | Means |
|---|---|---|
| `invalid_request` | 400 | A field is missing or malformed; `detail` names it |
| `not_signed_in` | 401 | No live session, or it has ended |
| `permission_denied` | 403 | The person lacks the permission the endpoint names, or holds it for a different scope |
| `guest_not_allowed` | 403 | Guest tried to store something, or asked about a pack Guest may not see |
| `request_rejected` | 403 | Wrong or missing `Origin`, or wrong or missing anti-forgery token. Deliberately says no more |
| `secure_connection_required` | 403 | The endpoint, or this sign-in, needs HTTPS and a session made over HTTPS |
| `confirmation_required` | 403 | The action needs the password again, or the one given was wrong |
| `pack_not_found` | 404 | No installed pack with that id |
| `page_not_found` | 404 | No page at that path |
| `page_removed` | 410 | The page was deleted in an update |
| `edition_mismatch` | 409 | An update does not build on the edition installed (SPEC §7.4) |
| `search_unavailable` | 409 | The pack has no search index, or its tokenizer cannot run here |
| `signature_invalid` | 422 | Signature check failed; the job ends in `failed_signature` and waits for an admin |
| `not_enough_resources` | 503 | The feature's declared floor is above what this box measured; `detail` gives both numbers |
| `not_enough_storage` | 507 | An install, upload or conversion would exceed measured free storage |
| `too_many_requests` | 429 | Too many attempts or requests from one device or person (F15, §9) |
| `sign_in_failed` | 401 | Wrong name, password or card code; all said the same way (added 2026-11-21) |
| `sign_in_unavailable` | 503 | The sign-in service cannot be reached; nobody is signed in meanwhile (added 2026-11-21) |
| `certificate_unavailable` | 503 | The box has not made its certificates yet (added 2026-11-21, `docs/box-certificates.md`) |
| `item_not_found` | 404 | No bookmark, highlight or list of yours with that id; another person's id answers the same (added 2026-11-27, §6.5) |
| `pack_damaged` | 500 | A hash check failed; a health event is raised |
| `app_not_found` | 404 | No installed add-on with that id, or no bundle at that source id (added 2026-11-23, `docs/shelld.md`) |
| `busy` | 409 | The box is doing something that must finish first; `detail` names it (added 2026-11-30: `power_box` while a job runs, `docs/shelld.md` §3.4) |
| `pairing_refused` | 409 | The other box did not pair: not waiting to pair, the code did not match or is used up, or it could not prove it is the box at that address; `detail` says which (added 2026-11-30, `docs/fleet.md`) |
| `box_unreachable` | 502 | The other box did not answer, or is not a DeltOS box (added 2026-11-30) |
| `not_paired` | 403 | A box-to-box call from a box this one is not paired with, or with a bad or repeated signature (added 2026-11-30) |
| `clock_mismatch` | 403 | A signed box-to-box call more than 5 minutes from this box's clock (added 2026-11-30) |
| `peer_not_found` | 404 | No paired box with that id (added 2026-11-30) |
| `fleet_unavailable` | 503 | This box has no certificates yet, so it cannot pair (added 2026-11-30) |
| `does_not_fit` | 409 | The fit check refused the add-on; `detail` lists each reason (added 2026-11-23, `docs/base-addons-admin.md` §6) |
| `edition_older` | 409 | An older edition of a pack than this box has already had; refused as a rollback, the job ends `failed_rollback` (added 2026-11-23, Track A §6, `docs/shelld.md` §7.4) |
| `admin_unavailable` | 503 | `deltos-shelld` cannot be reached, so nothing about the box can be changed right now (added 2026-11-27, §6.8) |
| `job_not_found` | 404 | No job of yours with that id; another person's job answers the same (added 2026-11-27, §6.8) |
| `backup_unreadable` | 422 | The passphrase is wrong, or the file is not a DeltOS backup; the two cannot be told apart (added 2026-11-27, `docs/box-backup.md`) |
| `backup_damaged` | 422 | The backup opened, but its contents do not match its own list (added 2026-11-27) |
| `backup_too_new` | 409 | The backup holds state newer than this box's programs understand (contract §10, added 2026-11-27) |
| `backup_not_found` | 404 | No backup or review with that id (added 2026-11-27) |
| `restore_failed` | 500 | A restore step failed and the box was put back as it was (added 2026-11-27, `docs/box-backup.md`) |
| `internal` | 500 | Anything else; logged on the box |

Adding a code is allowed within v1, since callers must treat an unknown code as `internal`. Changing what an existing code means is not.

## 8. Progress events

### 8.1 What is recorded

Progress events use contract §5.2's schema unchanged except for where `profile_id` comes from: **always from a live signed-in session, never from a field in the event and never from a pack address alone** (contract §5.2, approved 2026-11-20). `pack_id` is likewise filled in by `deltd` from the pack hostname, never taken from the message. Guest emits nothing (contract §5.1).

### 8.2 Three delivery paths

Most WAX packs are static pages that send nothing, and a framed pack on another origin is invisible to the WebOS around it. So each event type has one path:

| Event | Delivered by | `profile_id` comes from |
|---|---|---|
| `pack_opened`, `pack_closed` | The WebOS, `POST /progress-events` | The request's session |
| `unit_completed`, `quiz_scored` | The pack, by `postMessage` to the WebOS, which checks it (privilege boundary §7 rule 8) and relays it with `POST /progress-events`, naming the frame's pack hostname | The request's session; `deltd` also checks that the named hostname's partition belongs to that same person |
| `entry_viewed` | `deltd` itself, when it serves an HTML entry on a pack hostname | The live session the hostname's partition was issued under (§4.4); nothing is recorded if there is none |
| (Kolibri events) | Track H's bridge, unchanged | Contract §5.1's adapter mapping |

The `entry_viewed` path does use the pack hostname, but only as a pointer to a live session: the partition is random, issued for one person on one browser, and counts only while that person is signed in there. Someone who copies a partition off the Wi-Fi can add false "viewed" rows for that person, and nothing more; it is recorded here so nobody treats `entry_viewed` as proof.

## 9. Load and limits

The box's floor is 2 GB of RAM (contract §2.1), and one class can mean 40 phones at once.

- **Sign-in, re-confirmation and the sign-in card** are rate-limited per device and per person (F15).
- **Search, speech and export** are limited per person so one device cannot starve the rest.
- The numbers for both are **measured on the minimum spec, not chosen here** (§10).

## 10. Open questions

Not answered here, and not to be filled in by whoever implements first. Items that are contract values are also in contract §13.2.

| # | Question | Why it matters | Recommendation | Owner |
|---|---|---|---|---|
| 1 | ~~**The WebOS hostname**~~ | Needs a fixed name every client can reach; this API shares it | **Answered 2026-11-21: `home.deltos.lan`** (contract §8) | Contract §8 |
| 2 | ~~**Where personal data lives**~~ | **Answered 2026-11-27 on this recommendation:** `/var/lib/deltos/deltd/personal.sqlite`, `deltd`'s alone, schema in `PRAGMA user_version` (contract §10); carried by every backup, and a newer schema refused on restore (`docs/box-backup.md` §3) | — | Closed |
| 3 | ~~**Who gets `lists.assign` by default**~~ | **Answered 2026-11-29 on this recommendation:** the shipped `teacher` bundle, at its class's scope (contract §13.2, `identityd` register schema 3) | — | Closed |
| 4 | ~~Teacher and admin passwords over plain HTTP~~ | **Decided 2026-11-20: HTTPS only** (§6.1) | — | Closed |
| 5 | ~~How students sign in on their own phones~~ | **Decided 2026-11-20: teacher-issued sign-in card** (§6.1) | — | Closed |
| 6 | ~~**How long a session lasts**~~ | **Answered 2026-11-21** (contract §13.2, `docs/identityd.md` §5) | — | Closed |
| 7 | **Restricting a pack to some people** | v1 lets every signed-in person see every pack (§5) | Decide whether v1 needs it at all | Commander |
| 8 | ~~**How long an export file is kept**~~ | **Decided 2026-11-29:** never on the box's storage; in memory, the newest 5 per person within 64 MiB for the box, until `deltd` restarts (§6.7). Revisit if exports become large enough to want a disk cache | — | Closed |
| 9 | **Rate-limit numbers** (§9) | Fairness at 40 phones on 2 GB | Measure on the minimum spec. Sign-in runs on starting values meanwhile: 10 failures per 10 minutes per device and per person (`docs/identityd.md` §5) | Track D, Track F |
| 10 | **Snippet speed on an SD card** | Snippets are cut at query time | Measure before release; ship titles-only results if too slow | Track D |
| 11 | **Which PDF engine runs on the box** | Size and memory at 2 GB | Measure candidates against the floor | Track C |
| 12 | ~~**Section ids for highlights**~~ | **Closed by SPEC v0.13 §5.10:** a section is a passage, and its id is the page path plus the passage ordinal; `outline` and highlight anchors use it (built 2026-11-27) | — | Closed |

The first draft's questions 1 and 2 (the 32-profile limit and progress tied to a pack address) are closed: both are fixed in the contract (§12).

## 11. Build and test plan

`deltd` is built in four steps. Each ends with the server measured on a 2 GB ARM64 box serving phones over plain HTTP, because that is where it has to work.

1. **Pack serving.** Hostname routing and the §4.4 checks, every row of §4.1, ETags per encoding, ranges, and the zstd and dictionary paths. Tested against the conformance corpus, including tombstones and rolled-back editions.
2. **Sessions, library and search.** §6.1 through §6.3 and `/status`, with snippets behind a switch until their speed is measured. Tested with packs in several languages and tokenizers, and with a pack whose tokenizer the box cannot run.
3. **Personal data and reading.** Bookmarks, highlights, lists, history, export of one's own data, reader mode, read-aloud, and the three progress paths. Highlights are tested across a real edition update, including the flagged case. *Built 2026-11-27 except read-aloud and the progress paths:* §6.5 in full and `outline` and `reader` from §6.4 (`crates/deltlib/src/me.rs`, `personal.rs`, `reading.rs`; `tests/personal.rs`). History is recorded by `deltd` as it serves a page on the person's pack hostname, the same path as `entry_viewed` (§8.2). Read-aloud waits on a measured text-to-speech engine. *The three progress paths, built 2026-11-27:* `POST /progress-events` (`crates/deltlib/src/progress.rs`) and `entry_viewed` as `deltd` serves a page, both stored by `identityd` in its register (`docs/identityd.md` §2; `tests/progress.rs`, and `tests/signin.rs` against the real service).
4. **Admin, Classroom and export.** Every §6.8 endpoint through `deltos-shelld`, built to `docs/privilege-boundary.md`. Classroom lists, then HTML, EPUB and PDF export. *Admin endpoints built 2026-11-27 for every action shelld has* (packs, backups, the network, add-ons, the action log, jobs): `crates/deltlib/src/admin.rs`, tested end to end against the real `identityd` and `deltos-shelld` in `crates/deltlib/tests/admin.rs`. The rest of §6.8 follows its shelld actions; *Classroom lists and their progress view built 2026-11-29* (§6.6, `crates/deltlib/src/classes.rs`, tested through the real `identityd` in `tests/signin.rs`). *Export built 2026-11-29* (§6.7, `crates/deltlib/src/export.rs`, `tests/export.rs`): HTML and EPUB, and PDF as the print-ready page until a PDF engine is measured (§10 #11).

**In CI on every change:**

- the server is checked against `openapi.json`;
- every endpoint is called without the permission it names, and with it for the wrong scope, and must answer `permission_denied`;
- every Secure endpoint is called over plain HTTP, and over HTTPS with a plain session, and must answer `secure_connection_required`;
- every write is sent with no `Origin`, a wrong one, a pack one, and with no or a wrong `X-Delt-CSRF`, and must answer `request_rejected`;
- every pack response is checked for no `Set-Cookie`, the §4.2 headers, and a distinct ETag per encoding;
- a pack hostname with an unknown partition, a signed-out partition, a stale generation, and a Guest partition on a non-Guest pack must each answer `404`;
- every `/me`, `/session` and `/classes` response is checked for `Cache-Control: no-store`;
- a fuzzer sends malformed hostnames, paths, headers and JSON bodies. `deltd` is the network-facing part (privilege boundary §11), so it is fuzzed first and hardest.

## 12. Review record (2026-11-20)

What the review changed from the 2026-11-16 draft, and why. Findings that belong to the privilege boundary are recorded there (its §15).

| # | Finding | Severity | Change |
|---|---|---|---|
| 1 | No endpoint was marked as needing HTTPS, although Commander decided changing the box and class progress need it. | Critical | §3 rule 5; Secure on every admin endpoint and on class progress. |
| 2 | The pack zone served any device on the Wi-Fi, so there was in fact an anonymous way in, and `guest_accessible` could not be enforced. | High | Pack hostnames carry an issued partition, served only while its person is signed in (§4.4, §5). |
| 3 | There were no sign-in or sign-out endpoints at all, and tap-your-name would have listed every student to any device. | High | §6.1, with sign-in cards for personal phones. |
| 4 | The API and the WebOS were on different proposed hostnames, which forces cross-origin requests. | High | One origin for both (§2). |
| 5 | Forgery protection was a fixed header, while the privilege boundary used a per-session token. | Medium | One mechanism (§3 rule 6). |
| 6 | The same ETag was used for the plain and zstd-encoded bytes, which breaks HTTP caching. | Medium | One ETag per encoding, with `Vary` (§4.2). |
| 7 | "Compressed bytes passed straight through" does not happen for plain-HTTP visitors, whose browsers do not accept zstd. | Medium | §4.3. **Addressed 2026-11-22:** those visitors now get gzip. |
| 8 | Teachers could see a student's whole reading history through progress events. | Medium | Class progress shows only assigned items (§6.6). |
| 9 | Private notes could stay in a shared browser's cache. | Medium | `no-store` on private responses (§3 rule 10). |
| 10 | Pack pages could be framed by any site, and post forms to the API. | Medium | `frame-ancestors` and `form-action` in the pack policy (§4.2). |
| 11 | Static packs send no progress, so `entry_viewed` had no real source. | Medium | Three delivery paths (§8.2). |
| 12 | Scoped permissions ("own class") were checked as plain yes/no. | Medium | Scope checked (§3 rule 4; §6.6). |
| 13 | Several admin actions in the privilege boundary had no endpoint, and listings had none. | Low | §6.8 completed. |
| 14 | No error for refused origins, insecure connections or a missing re-confirmation. | Low | Three codes added (§7). |
| 15 | Export was open to Guest, who can store nothing. | Low | Not Guest (§6.7). |
| 16 | No stated load limits for 40 phones at the 2 GB floor. | Low | §9, numbers to be measured. |
