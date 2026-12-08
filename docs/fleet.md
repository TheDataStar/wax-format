# Other boxes: pairing and the fleet view (F6), first build

_Status: built 2026-11-30 (`crates/deltlib/src/fleet.rs`, `tests/fleet.rs`, the browser check's second box). Decided under Commander's delegation (the
recommended option each time), for the WebOS's "Other boxes" section
(`docs/base-addons-admin.md` §8). Owner of the intent: Track F §7. This
document only fills in what Track F left open for a first, same-network
build; nothing here is a measured value._

## 1. In plain words

An organisation with several boxes wants to see them all from one: is each
one working, how full is it, which DeltOS does it run, when was it last
heard from. Pairing is how one box learns another exists and can ask it
those things. **Pairing grants nothing else**: a paired box cannot change
the other, read anyone's data, or search it (Track F §7: federated search
and its trust flag are separate, and later).

## 2. What Track F already settled

- Same-network boxes find each other with Avahi/mDNS; boxes on other sites
  are paired by hand over Yggdrasil (E8/E9, P4).
- Each pairing exchanges a **per-peer shared secret**, used until F12's
  single sign-on exists.
- The fleet view shows health (F5), install/update state (F4) and profile.
- Pairing is `pair_box`, `fleet.manage`, re-confirmed (privilege boundary
  §8); unpairing deletes nothing on either box (`base-addons-admin.md` §8).

## 3. Decided for the first build

1. **Same network only, by address.** The first build pairs a box reachable
   at an address the admin types (the other box's address on the shared
   network, as its own Box settings shows it). Avahi is not installed by
   `install.sh` yet; discovery adds a list to pick from later and changes
   nothing below. Cross-site pairing waits for E8/E9 as Track F planned.
2. **A six-digit code, shown on the box being paired, valid 10 minutes, at
   most 5 wrong tries, one use.** The admin of box B presses "Let another
   box pair"; B shows the code; the admin of box A types B's address and
   the code. (Ten minutes and five tries are choices for a person walking
   between two boxes, recorded here, not measurements.)
3. **The code is never sent, and cannot be guessed from what is sent: a
   PAKE (SPAKE2).** A plain hash of a six-digit code can be tried a million
   ways in a second by anyone who sees it. With SPAKE2 both boxes turn the
   code into one shared key, and someone in the middle gets one guess per
   pairing attempt, which the five-try limit ends. The key then confirms,
   in both directions, the TLS certificate each side saw, so a relay is
   caught.
4. **What the boxes keep.** Each keeps, per peer: its box id, name, the
   address, the **CA fingerprint it saw during pairing (pinned: later calls
   trust that CA and nothing else, so the peer's own name-constrained
   certificates keep working)**, a 32-byte secret derived from the SPAKE2
   key, when it was paired and by whom, and when it last answered. In
   `deltd`'s state under `/var/lib/deltos/deltd/fleet.sqlite`; backed up
   with everything else. The secret is not shown again.
5. **What a peer may ask: one read-only call.** `GET /api/v1/fleet/status`
   on the peer, signed with the shared secret (HMAC-SHA256 over method,
   path, a timestamp and a random nonce; a request more than 5 minutes off
   the peer's clock, or a nonce seen in that window, is refused). It
   answers, as built: name, DeltOS version (the release the program link
   points at), capability summary (contract §9's summary fields), free and
   total storage of `deltd`'s state, packs count, and the box's time (the
   asking box compares it with its own). No people, no names, no activity.
   **Since 2026-12-08 (WebOS stage 29)** it also carries `health`, a
   summary of the box's own history from F5's `deltos-healthd`
   (`docs/box-health.md`): whether readings are still being taken, the
   newest load, memory, temperature and throttling, restarts on their own
   and stops in the last 24 hours, and the base services stopped now (by
   manifest name). `null` on a box with no history. Other boxes shows it as
   a Health row ("Working · 48 °C · 1 restart on its own today", or
   "Stopped: Sign-in and people" in amber).
   **Since 2026-12-08 (WebOS stage 30)** it also carries `last_backup`:
   `{"at", "restored_at"}` from the box's own stamp (`docs/box-backup.md`
   §7), or `null` on a box never backed up; never the drive or the file's
   name. Other boxes shows it as a Last backup row ("2 days ago", or
   "Never" in amber); a box on an older DeltOS leaves the key out and the
   row is not shown. Answering at all already says `deltd` is up.
6. **Polling: when an admin looks, not in the background.** The Other boxes
   page asks each peer when it opens and on Refresh; "last seen" is the
   last answer. A background poller with history is F5's (deltos-healthd)
   and is not built; this adds no load to a box nobody is watching.
7. **Both sides list the pairing.** B lists A as "can see this box" with
   when and by whom; either side's admin can unpair (re-confirmed), which
   deletes the secret on that side. When A unpairs, it also tells B with a
   signed `POST /fleet/unpair` if B answers (never waited on); when B
   unpairs, A's next call is refused and A shows "unpaired by the other
   box".
8. **Who.** `fleet.manage` (admin only by default, contract §4.2) pairs,
   unpairs and sees the fleet, over HTTPS; the peer call is box to box and
   carries no person's session.

9. **Details of the build.** The address is an IP address with an optional
   port (443 otherwise); names are not taken. Every box answers its WebOS
   name, so the pairing box connects by address and asks for
   `home.deltos.lan` (contract §8). The SPAKE2 transcript holds both
   messages, both box ids, the certificate the pairing box was served and
   the CA the other box sent; the pairing box also checks, before
   confirming, that the certificate is one that CA issued for that name.
   The password goes in `confirm_password`, as for every re-confirmed
   change, and identityd checks it (`confirm_action`, `docs/identityd.md`).

## 4. What changes where

| Piece | Change |
|---|---|
| `deltd` | `fleet.sqlite`; routes: `POST /fleet/pairing-code` (B: make a code), `POST /fleet/peers` (A: pair with address + code, re-confirmed), `GET /fleet/peers` (both directions, with live status), `DELETE /fleet/peers/{id}` (re-confirmed); box-to-box `POST /fleet/pair` (the SPAKE2 exchange) and `GET /fleet/status` (signed). An outbound HTTPS client pinned to one CA. |
| `deltos-shelld` | Nothing: pairing changes no system state, and shelld has no network (privilege boundary §3). `pair_box` stays on the closed list as the name deltd checks the permission and re-confirmation under. |
| WebOS | "Other boxes" in Box settings: this box's address and "Let another box pair" (shows the code and a countdown); "Pair a box" (address, code, password again); each peer with its status in plain words, last seen, Unpair. |
| Tests | Two `deltd`s on two addresses in the browser rig; unit tests for a wrong code, a relayed certificate, a replayed or stale request, an unpaired peer. |

## 5. Not in this build

Discovery (Avahi), cross-site pairing (Yggdrasil), federated search and its
`federated_rag_trusted` flag, kiosks' default profile per screen, renaming a
peer, and F12's replacement of the shared
secret.
