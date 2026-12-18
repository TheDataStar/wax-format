# Messages: people on the hub writing to each other

_2026-12-18, WebOS stage 50 onward. Commander, 2026-12-16: the DeltOS Hub
gives every person their own space, with instant messages among its services;
2026-12-18: "start with the messaging backend (follow our architecture and
design considerations), then we can move to the UI". Commander, 2026-12-10:
build our own tools. Track H §8 names Matrix (Conduit) for H8; this document is
newer than Track H §8 for H8, and keeps its two rules: accounts come from the
box's own people, and nothing talks to the outside world._

## 1. What it is

**Messages** lets people on the hub write to each other: one person to
another, a small group, and a conversation for each class. It is one small
Rust program, `crates/deltos-messages` (`deltos-messages`), run as an add-on
like Files (`docs/files.md`), at `chat.deltos.lan` (Track H §8's address): one
service, one static program in a `FROM scratch` image, everything in one
SQLite file in its data volume. Nothing is downloaded to build it, it reaches
nothing outside the box, and no message leaves the box (no federation; between
paired boxes is later, §10).

This stage is the **back end**: the service, its API, the platform pieces it
needs, its tests and its run on the emulated box. The page people use comes
next, on this API.

## 2. What it needs from the platform, and how it gets it

An add-on knows only who is asking (`deltd`'s `X-DeltOS-*` headers,
`addon-platform.md` §15). Messaging needs three more things. Each is added to
the platform once, for any add-on that asks for it in its manifest, so adding
an app still changes no core code (contract §15.2).

### 2.1 The people it may name: the directory (Track H §2's identity bridge)

To write to someone you have to be able to find them, and the service has to
know they exist and who they are before they have ever opened it. Track H §2
calls this the identity bridge: the box's people provisioned into each
service. For an add-on that signs people in through the box
(`sign_in.method = "forward_auth"`), the bridge is:

- The manifest says `sign_in.directory = true`.
- `identityd` gains one read call for `deltd`, **`directory`**: every person
  except Guest, with their name, their class or group and their plain
  (never secure-only) permissions, as `access` gives them for one person.
- `deltd` sends each running add-on that asked for it the people who may open
  it (who hold everything its `reach.requires` names), each with their
  profile id, name, class and **only the add-on's own permissions** they hold:
  `PUT /.deltos/directory` on the add-on's loopback port. Every 30 s `deltd`
  asks `GET /.deltos/directory`, which the add-on answers with
  `{ "digest": "<sha256 hex of the bytes it was last sent>" }` (empty when it
  holds none), and sends the list only when that is not the digest of the list
  as it is now. So a change reaches it within 30 s, and so does an add-on that
  restarted, at the cost of one small request per add-on every 30 s
  (`crates/deltlib/src/addonbridge.rs`). Nothing else of a person
  goes: no roles, no other permissions, no sign-in details.
- A browser can never send that request: `deltd` answers every `/.deltos/`
  path on an add-on's host itself (`addon-platform.md` §18), so anything that
  reaches an add-on on `/.deltos/` came from `deltd`.

Someone removed from the box drops out of the next directory; the add-on
treats them as gone (§6).

### 2.2 The person's class, on every request

`deltd` adds `X-DeltOS-Class` (percent-encoded, empty when none) beside the
other `X-DeltOS-*` headers, so an add-on can answer by class without waiting
for the directory.

### 2.3 Telling the person there is something new: notifications

The manifest's `participates.notifications` (contract §15.1, until now
declared and read by nothing) now means: `deltd` may ask the add-on
`GET /.deltos/notifications` **as the person** (the same headers as any of
their requests), and the add-on answers how many things are new for them and
the newest few:

```json
{ "count": 3, "items": [ { "title": "Ana M", "body": "Are you coming?", "at": 1766040000, "open": "/#/c/12" } ] }
```

`GET /api/v1/notifications` on the WebOS asks every running add-on that
participates, at once, waits at most 2 s for each, and gives the WebOS one
list (`{ "apps": [ { "id", "name", "host", "count", "items" } ] }`), so the
top bar's bell (stage 47) can count messages beside what the admin needs. An
add-on that does not answer in time is left out of that answer, not waited
for. `open` is a path on the add-on's own host, opened through its one-time
code as any add-on is. Guest gets an empty list.

## 3. Who may write to whom

Decided under delegation, for a school first and a family or community hub
too, with the permission model (contract §4: permissions, never roles):

| Permission | Seeded to | Lets them |
|---|---|---|
| `messages.use` | teacher, student | open Messages, read and write in their conversations |
| `messages.anyone` | teacher | start a conversation with anyone on the hub who uses Messages |
| `messages.moderate` | teacher (secure only) | see reports, remove a reported message, mute someone in a group, set a class conversation to "teachers only" |

Admin holds all three (admin holds everything). Guest holds none and never
reaches Messages (`reach.requires = ["messages.use"]`).

- **Someone without `messages.anyone`** (a student) may start a conversation
  only with people in **their own class**, or with anyone who holds
  `messages.anyone` (teachers, the admin). A student cannot find, or write
  to, a student of another class.
- **A group** is made by anyone, with people they may each write to; its
  maker manages it (name, add, remove); anyone may leave it. At most 50
  people.
- **A class conversation** exists for each class that has people who use
  Messages; its members are that class's people, and it follows the
  directory (someone moved to another class moves with it). A moderator may
  set it to "teachers only" (only teachers, holders of `messages.anyone` or
  `messages.moderate`, post, so a teacher on plain HTTP can still announce; everyone
  reads), for announcements.
- **Blocking**: anyone may block someone; neither can then start a
  conversation with the other, and what the blocked person writes in a
  conversation they share is not delivered to the one who blocked them.

## 4. Messages

- Plain text, 1 to 4,000 characters; nothing in it is ever run or laid out as
  HTML (the page will show it as text, links as links). A reply may name the
  message it answers.
- The writer may **change** a message (shown as changed) or **remove** it
  (it becomes "message removed"; its words are gone from the box).
- Each person's **read place** in each conversation is kept, so unread counts
  are right on every device; others see "seen by" in a direct conversation
  only.
- **Live**: the page asks `GET /api/events?after=N`, which answers at once
  when there is something newer for this person or after 25 s with nothing
  (under `deltd`'s 60 s, `addon-platform.md` §15), so new messages arrive
  within a moment without WebSockets or anything a plain-HTTP phone lacks
  (contract §16).
- Pictures and files come from Files later (§10), not stored twice.

## 5. Keeping children safe without reading their messages

- Nobody, teacher or admin, reads someone else's conversations. A person can
  **report** a message they received; the report carries that message and
  the five before it in that conversation (what the reporter could already
  see), and the reporter's words.
- A moderator, over HTTPS, sees the reports and may **remove** the message
  (it reads "removed by a moderator" to everyone), **mute** its writer in that
  group or class conversation for 1 hour to 7 days, or **dismiss** the report.
  Each of these is recorded with who did it.
- Muting never stops someone writing to a teacher directly.

## 6. When people come and go

The directory is the truth about who exists:

- Someone not yet in the directory cannot be written to.
- Someone who drops out of it (removed from the box, or no longer holding
  `messages.use`) leaves every group and class conversation; their messages
  stay where they were, shown under their last name; a direct conversation
  with them becomes read-only. Their read places, blocks and mutes go.
- Before the first directory arrives (the add-on just started), the service
  answers only for conversations that already exist, and refuses new ones
  with "try again in a moment".

## 7. The API (`chat.deltos.lan`)

Every change is JSON from the app's own `Origin` (as in Wiki and Files).

| Call | Does |
|---|---|
| `GET /api/me` | name, class, `anyone`, `moderate`, unread total |
| `GET /api/people?q=` | the people this person may start a conversation with |
| `GET /api/conversations` | theirs, newest first, each with its last message and unread count |
| `POST /api/conversations` | `{ "with": [ids], "name"? }`: a direct one (one id, the same one again if it exists) or a group |
| `GET /api/conversations/{id}?before=&limit=` | its messages, newest 50 by default, and its members |
| `PATCH /api/conversations/{id}` | rename, add, remove (the maker); `teachers_only` (a moderator, class) |
| `POST /api/conversations/{id}/leave` | leave a group |
| `POST /api/conversations/{id}/messages` | `{ "text", "reply_to"? }` |
| `PATCH` / `DELETE /api/messages/{id}` | change or remove their own |
| `POST /api/conversations/{id}/read` | `{ "up_to" }` |
| `GET /api/events?after=N` | what is new for them, waiting up to 25 s |
| `POST /api/messages/{id}/report` | `{ "reason" }` |
| `GET /api/blocks`, `PUT` / `DELETE /api/blocks/{id}` | their blocks |
| `GET /api/reports` | moderators: open reports with their context |
| `POST /api/reports/{id}` | moderators: `{ "action": "remove" \| "mute" \| "dismiss", "hours"? }` |
| `GET` / `PUT /.deltos/directory` | `deltd` only: the digest it holds; the people (§2.1) |
| `GET /.deltos/notifications` | `deltd` only, as the person (§2.3) |

## 8. Its data

`/var/lib/deltos/apps/messages/data/data/messages.sqlite` (WAL), in backups.
Damaged data stops the app with exit 65 (not restarted). Bounds (bounds, not
measurements): 4,000 characters a message, 50 people a group, 200 groups a
person, 200,000 messages a conversation (the oldest go first), 30 writes a
minute a person (so a stuck key cannot fill the box).

## 9. Checks

Tests on the store and on a real socket; `deltd`'s directory, class header and
notifications with a stand-in add-on; and the emulated box (`run.sh
--messages`): install, the directory arriving, a student finding a classmate
and a teacher but not a student of another class, a direct conversation, a
message waiting on `/api/events` arriving, unread counts in
`/api/v1/notifications`, a report seen by a teacher over HTTPS and refused
over HTTP, a removal, a restart with everything kept, unprivileged, removed.

## 10. Build order

| Stage | What |
|---|---|
| 50 | This design; the platform's directory, class header and notifications; `deltos-messages` built and tested; the bundle and the emulated box |
| 51 | The Messages page, and the bell counting messages (§12, built) |
| later | Pictures and files from Files; messages between paired boxes; read receipts in groups; voice and video calls (Track H's H10) |

## 11. As built (stage 50, 2026-12-18)

`crates/deltos-messages` (port 8100, `chat.deltos.lan`), one static program
like Files. Settled while building, under delegation:

- **Who posts in a "teachers only" class conversation**: holders of
  `messages.anyone` or `messages.moderate` (§3), so an announcement does not
  need HTTPS. Setting it needs `messages.moderate` over HTTPS.
- **A group whose maker leaves** keeps going with nobody able to rename it or
  change who is in it; anyone may still leave.
- **The directory's digest** is SHA-256 of the exact bytes `deltd` sent; the
  app answers it on `GET /.deltos/directory` (§2.1), so `deltd` sends nothing
  when nothing changed.
- **Class conversations** are made from the directory's classes; someone in
  no class is in none. A class nobody is in any more keeps its messages and
  has no members.
- **Removing a message** (its writer or a moderator) also clears its words
  from any report that carried it; the report keeps who and when.
- **The 30 writes a minute** count conversations, messages, changes,
  reports and blocks; moving a read place does not count.
- **`/api/events`** answers at once with `after=0`, or when `after` is past
  the newest change (the data was put back from a backup); otherwise it
  answers when a conversation of this person's changes, or after 25 s with
  none. Changes are kept for the last 100,000; a page further behind loads
  again.
- **What the bell is told** (`/.deltos/notifications`): the unread total, and
  the newest message of up to five conversations with unread ones, titled by
  its writer ("Ana in 7B" for a group or class), cut to 140 characters,
  opening `/#/c/<id>`.
- The page at `/` was a first one only at stage 50; the full page is §12.

### Measured on the emulated box (2026-12-18)

`run.sh --messages` on the emulated 2 GB ARM64 box: the bundle (4,689,920
bytes) installs in about 160 s, `deltd` hands it the people within 30 s, a
student finds her classmate and the admin but not a student of another class,
a message waited for on `/api/events` arrives at once, the bell counts it,
a report is seen and acted on by the admin over HTTPS (who cannot open the
conversation itself), and everything is kept across a restart. About
3.1 MiB resident (3,208 KiB), unit memory 944 KiB, data 516 KiB, programs
4,600 KiB. All of these passed; the second run also showed the removal check
could run before shelld had finished under emulation, so it now waits for it.

## 12. The page and the bell (stage 51, 2026-12-18)

**The page** (`web/`, built into the program; no build step, no inline script
or style, every word anyone wrote put on the page as text):

- Conversations on the left (newest first, unread counted, the tab's title
  carrying the total), the open one beside them; on a phone one at a time,
  with a Back button. Dark, like the WebOS, whatever the device prefers
  (decided: an add-on page that turned light on its own would not match the
  screen that opened it; the WebOS's own setting is not visible to an add-on).
- A conversation: messages as bubbles (mine on the right), the writer's
  name in groups and class conversations, an answered message quoted above
  the answer, web addresses as links that open in a new tab, "changed",
  "Seen" under my last message between two people, earlier messages 50 at a
  time. Enter sends, Shift+Enter starts a new line.
- Reply, Change and Remove on my messages; Reply and Report on others'
  (Report says exactly what a moderator will see). Groups: Rename, Add
  people, Take someone out (their maker), Leave. Between two people: Block.
  Blocked lists and unblocks.
- New conversation: one person, or several and a group name, picked from
  the people this person may write to (§3), searched by name.
- What the person may not do is said in the place they would try it: read
  only after the other person left the hub, paused by a moderator (until
  when), teachers only in a class conversation.
- Reports (`messages.moderate` over HTTPS only; said so over HTTP): each
  report with the reporter's words and the message with the five before it,
  Remove the message, Pause 1 hour / 1 day / 7 days (not between two
  people), Nothing wrong; and what moderators did. A class conversation's
  head has Teachers only / Let everyone write for a moderator.
- Live by `/api/events` (§7); "Reconnecting…" while the box cannot be
  reached; read places moved only while the page is in front.

**The bell:** the WebOS asks `GET /api/v1/notifications` when it starts,
every 60 s while it is in front, when it comes back to the front and
whenever the bell is opened, and adds each add-on's count to the bell's.
Each add-on with something new is its own section ("Messages: 2 new"), its
items as rows that open the add-on in a new tab through its one-time code,
at the item's place: `open` is `/#/…`, and the fragment rides along on the
code's address, which the browser keeps across the box's redirect, so
`deltd` needed no change.

Checked: a browser check of the page against the real program with `deltd`'s
headers (two students, a direct conversation and the class's, live answers,
quote, change, Seen, a report and a pause by a teacher over HTTPS, refused
over HTTP, a phone's one pane at a time; 22 checks, no page errors), and the
WebOS browser check's bell with a stand-in add-on that takes part (188/188).
