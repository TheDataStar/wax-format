# Email: letters between the hub's people

Track H's H9 (`docs/track-h-refinement.md` §12), built as DeltOS's own
add-on (Commander, 2026-12-10: build our own tools rather than wrap Maddy and
Roundcube). Stage 52 is the back end and a first page; stage 53 is the page.

Status: as built 2026-12-18 (§11). Decided under delegation (Commander,
2026-11-20); each decision is written where it applies.

## 1. What it is, and how it differs from Messages

Messages (`docs/messages.md`) is for talking: short lines, live, in a
conversation. Email is for **letters**: a subject, a longer body, files
attached, several people addressed at once (To and Cc, Bcc for the sender
only), each person's own folders (Inbox, Sent, Archive, Bin, starred),
drafts kept while being written, replies and forwards, and search. A
teacher can write to a whole class in one letter; a student can send work
with a file attached.

`crates/deltos-mail`, one static Rust program run as an add-on at
`mail.deltos.lan` (port 8101), one SQLite file and a folder of attached files.

## 2. Hub mail only, by construction

Track H §12 scoped H9 to mail between the box's own people and asked for
that boundary to be **enforced**, not configured. Building our own makes it
structural: **there is no SMTP**. The program has no code that sends or
receives mail over the network; a letter is a row in its own database, put
in each recipient's mailbox inside one transaction. Addresses are people on
the hub (picked by name, as in Messages), and a class; there is no free-text
address to send to the outside, so nothing can be "queued for the internet".
The add-on's manifest asks for no internet (`docs/addon-platform.md` §14's
firewall keeps it off anyway).

Decided: **internet email is not part of this add-on.** It needs a public
domain, MX records, a public address and a sender reputation, none of which
an offline box has; if Commander wants it later it is a separate add-on
(a relay through a provider the school chooses), not a setting here. Mail
between paired boxes (Track H §14's open question) waits for a need: the
fleet link (`docs/fleet.md`) carries only signed read-only status today.

## 3. Who may write to whom

The same rule as Messages (`docs/messages.md` §3), so a hub has one answer:

- **`mail.use`** (teachers and students): write to people in your own class
  and to holders of `mail.anyone`.
- **`mail.anyone`** (teachers): write to anyone on the hub who uses Email,
  and to **a whole class** (the class's people when the letter is sent;
  someone who joins later does not get it).
- Blocking: a letter from someone you blocked is not delivered to you, and
  you cannot write to them; the sender is not told (as in other mail).
- Cc follows the same rule as To. Bcc is shown to the sender only.

The box's people come from `deltd`'s directory push (`docs/messages.md`
§2.1, `sign_in.directory = true`).

## 4. Letters

- Plain text only (up to 100,000 characters; subject up to 200). No HTML
  mail exists to render, so nothing in a letter can run; the page shows web
  addresses as links.
- Up to 50 people and 10 classes on To, Cc and Bcc together.
- Up to 10 attached files, each at most 8 MiB (one request through `deltd`,
  inside its 60 s; Files' parts are for bigger files), 20 MiB in all.
  Kept once by their SHA-256 however many mailboxes hold the letter.
  Downloaded with `Content-Disposition: attachment`; pictures and PDF may
  be shown in place, every file with a policy that runs nothing
  (`sandbox`), as Files does.
- A reply keeps the thread (the first letter's id); "Re:" and "Fwd:" are
  the page's to add. A forward may carry the original's files.
- Each person's copy has its own folder (`inbox`, `sent`, `archive`, `bin`),
  read mark and star. Moving to the Bin and back keeps where it came from;
  the Bin empties itself after **30 days** (as Files); "Delete forever" only
  from the Bin. A letter whose every copy is gone is deleted with any file
  no other letter or draft holds.
- Drafts are saved on the box (so a phone that sleeps loses nothing), up to
  100 per person; files are attached to the draft and move to the letter
  when it is sent.
- Search: subject, body and sender of the letters in your own mailbox
  (SQLite FTS5, accents ignored).

## 5. Room

- **What a person sends counts against them, not against who receives it**
  (a student cannot fill a classmate's space): letters they sent that any
  mailbox still holds, and their drafts, up to **512 MiB** each. Decided:
  half of Files' 1 GiB default, because letters are smaller and Files is
  where work is kept; a setting for the admin waits for stage 53's page.
- A letter or file is refused when the disk would go under the box's
  reserve, the smaller of 2 GiB and a tenth of the disk (as Files, §5 there).
- 30 writes a minute per person, as Messages; at most 60 letters sent an
  hour (a stuck script cannot mail a class all day).

## 6. Safety

Nobody reads anyone else's mailbox, the admin included. A recipient may
**report** a letter: a holder of `mail.moderate` over HTTPS sees that one
letter (sender, recipients, subject, body, file names) and the reporter's
words, and **removes** it (from every mailbox, its files deleted, the
sender's copy kept as "Removed by a moderator") or **dismisses** the
report; each action is recorded with who and when, as in Messages.

## 7. When people come and go

The directory is the truth. Someone no longer in it can no longer be
written to; **their own mailbox and drafts are deleted** (their personal
data goes with them, as `identityd` and `deltd` do for a removed person),
while letters they sent stay in other people's mailboxes under the name
they had. Their name in old letters is the one at the time of sending.

## 8. The API (`mail.deltos.lan`)

All under the person's door cookie; writes need the page's own `Origin`.

| Call | What |
|---|---|
| `GET /api/me` | who, `anyone`, `moderate`, unread, used and limit |
| `GET /api/people?q=` | people and classes this person may write to |
| `GET /api/mail?folder=&q=&before=` | a folder (`inbox`, `sent`, `archive`, `bin`, `starred`), newest first, 50 at a time, or a search |
| `GET /api/mail/{id}` | one letter (Bcc only for its sender) and the other letters of its thread in this mailbox; marks it read |
| `PATCH /api/mail/{id}` | `read`, `starred`, `folder` (`inbox`/`archive`/`bin`; back from the Bin to where it was) |
| `DELETE /api/mail/{id}` | delete forever (from the Bin) |
| `GET /api/mail/{id}/files/{n}` | an attached file (`?view=1` in place when safe) |
| `POST /api/mail/{id}/report` | report it |
| `GET/POST /api/drafts`, `GET/PUT/DELETE /api/drafts/{id}` | drafts: `to`, `cc`, `bcc` (profiles or `class:NAME`), `subject`, `body`, `reply_to`, `forward_of` |
| `POST /api/drafts/{id}/files?name=` | attach a file (the body is the file) |
| `GET/DELETE /api/drafts/{id}/files/{n}` | see or take off a file |
| `POST /api/drafts/{id}/send` | send it: delivered to every mailbox at once |
| `GET /api/events?after=` | long poll (25 s): this person's mailbox changed |
| `GET/PUT/DELETE /api/blocks[/{profile}]` | blocking |
| `GET /api/reports`, `POST /api/reports/{id}` | `mail.moderate` over HTTPS: `remove` or `dismiss` |
| `GET/PUT /.deltos/directory`, `GET /.deltos/notifications` | `deltd` only (`docs/messages.md` §2) |

The bell: the unread count in the Inbox and the newest five unread letters
("Ana Lima", the subject), opening `/#/m/<id>`.

## 9. Its data

`/var/lib/deltos/apps/mail/data/`: `mail.sqlite` and `files/` (attached
files by SHA-256). Both in the add-on's backup set. Damaged data stops it
with exit 65, not restarted (`docs/box-radio-and-boot.md` §2.2).

## 10. Checks

Store and socket tests (`crates/deltos-mail/tests/mail.rs`): who may write
to whom, a class letter, Bcc hidden, folders and the Bin, drafts with files,
a forward carrying files, files kept once and deleted with the last copy,
the sender's room, search, blocking, a report and a removal, people going;
`deltd`'s directory and bell with the real program on the emulated box
(`run.sh --mail`).

## 11. As built (stage 52)

On the emulated 2 GB ARM64 box (`run.sh --mail`, 2026-12-18), every Email
check passed: the signed bundle (4,771,840 bytes) installed in 156 s; its
permissions joined the roles; `deltd` pushed the box's people; a student
opened it from DeltOS over plain HTTP, could write to her classmate and the
admin but not to another class (`403`) nor to a whole class; a letter with a
300 KB file arrived and came back whole; the bell counted it; the admin's
class letter reached both students; a report showed the admin that one
letter only, and removing it took it from the reader and marked the sender's
copy; letters and people survived a restart; it ran unprivileged with no
capabilities, no network but its loopback port and **nothing listening for
SMTP**; removing it took its unit, image and data.

| Measured | Value |
|---|---|
| Resident, the program (under `catatonit`) | 3,540 KiB |
| The unit's memory (`MemoryCurrent`) | 958,464 bytes |
| Installed programs | 4,680 KiB |
| Data after the checks | 760 KiB |
| A waiting `/api/events` answered after a letter | 1,587 ms (emulated) |

Like the other figures from the emulated box, provisional until a real board.

The first run of that day failed every add-on check after the test add-on's
update: the emulated box was so slow that the update restarted the add-on's
unit while `podman run` was still creating its container, systemd killed
`conmon`, and a process left behind kept the add-on's loopback port, so every
later add-on failed with "address already in use". That is the platform under
extreme slowness, not Email; the second run passed (360 of 360). Noted in
`docs/addon-platform.md` §17 for the platform.

## 12. The page (stage 53, 2026-12-18)

The page (`web/`, built into the program; no build step, no inline script or
style, every word anyone wrote put on the page as text), dark like the WebOS
and Messages whatever the device prefers (the same reason as
`docs/messages.md` §12):

- Three panes side by side: the folders (Inbox with its unread count, Starred,
  Sent, Drafts, Archive, Bin; then Blocked, and Reports for a moderator; the
  room used), the letters in the open one, newest first (unread in bold with
  a dot, starred and files marked, 50 at a time), and the open letter. Under
  1,000 px the folders become a strip above the letters; on a phone one pane
  at a time, with a Back button. The tab's title carries the unread count.
- Search across every folder from the top bar (§4's FTS5 search).
- A letter: its subject, who sent it and when, To, Cc, and Bcc for its
  sender only, the words as written (line breaks kept, nothing laid out as
  HTML), its files with Open (pictures, PDF, plain text, in a new tab,
  under the program's sandbox policy) and Download, and the other letters of
  its conversation. Reply, Reply all, Forward, Star, Archive or Move to
  Inbox, Bin; in the Bin Put back and Delete for good; on someone else's
  letter Report (saying exactly what a moderator sees) and Block (saying
  they are not told).
- Writing: every letter is a draft on the box from its first keystroke
  (saved 1.5 s after the last change, "Saving…" then "Saved"), so a closed
  tab or a flat battery loses nothing. To, Cc and Bcc are name chips picked
  from the people this person may write to (§3) as they type; a class
  appears for `mail.anyone` holders only; Backspace in an empty field takes
  the last chip off. Files attached up to 8 MB each, a bigger one refused
  before it is sent with a pointer to Files. Reply quotes the letter below
  with `> `; Reply all keeps the others in Cc (leaving classes out for a
  student); Forward carries the letter and its files. Ctrl or Cmd + Enter
  sends.
- Reports (`mail.moderate` over HTTPS only; said so over HTTP): each with
  the reporter's words and the one letter reported, Remove the letter or
  Nothing wrong, and what moderators did.
- New letters arrive live by long poll (§8 `/api/events`); a draft being
  written is never redrawn under the writer.

Checked in Chromium against the real program with `deltd`'s headers (a
student writing with chips, Cc and a file; another reading, replying to all
with Ctrl+Enter; star, search, report; a teacher moderating over HTTPS and
told why not over HTTP; a phone one pane at a time): 26 of 26 (scratch
check, not in the repository; the WebOS's own check covers the bell).
