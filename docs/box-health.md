# The box's health over time (deltos-healthd, Track F §6)

_Built 2026-12-08, WebOS stage 28. Owner of the design: `docs/track-f-refinement.md` §6 (F5) and §19._

## 1. In plain words

Box settings already shows how the box is **now**: each service working or
not, the processor, memory and temperature (stage 11). It could not show how
the box **has been**: whether it ran hot all afternoon, whether memory crept
up over a week, whether the box's own server restarted itself three times
last night. A small program, `deltos-healthd`, now reads the box once a
minute and keeps what it read, so the Overview shows the last 24 hours as
three lines (processor, memory, temperature) and Health and services lists
what each service did on its own in the last 7 days.

## 2. What it keeps

`crates/deltos-health`, the program `deltos-healthd`, its file
`/var/lib/deltos/health/health.sqlite` (rollback journal, not WAL, so a
reader needs no write access).

| Kept | From | Why |
|---|---|---|
| 1-minute load average and the number of cores | `/proc/loadavg` | "Is the processor busy?" |
| Memory in use (total less available) and total | `/proc/meminfo` | creeping memory shows as a rising line |
| The hottest thermal zone, °C | `/sys/class/thermal/*/temp` | a box in a hot room or a closed cupboard |
| Throttled now (Raspberry Pi firmware) | `get_throttled` | the board slowing itself down |
| Space total and free where DeltOS's state lives | `statvfs(/var/lib/deltos)` | Track F §6: the state tree specifically, where SD card wear shows |
| Uptime | `/proc/uptime` | a drop means the box restarted |
| A base service restarted on its own, stopped, or is working again (with systemd's `Result`) | `systemctl show` of each base manifest's unit | Track F §19: service health and box health as one picture |

The base services are the ones whose manifests (`/usr/lib/deltos/apps/*.toml`,
`[run] form = "systemd"`) name a unit, the same list shelld's `services`
listing uses. The first look after healthd starts only learns the states, so
a restart of healthd never reports old restarts again.

Nothing about people is kept: no names, addresses, devices, pages or
sign-ins. It is not telemetry (contract §16): nothing leaves the box.

## 3. Values decided under delegation (2026-12-08)

| Value | Chosen | Basis |
|---|---|---|
| How often | every **60 s** | Track F §6 says "a fixed interval" and names none. A minute shows a hot afternoon or a creeping leak; the read costs a few file reads and one `systemctl show` per service. |
| Full resolution | **48 hours** | Track F §6's illustrative figure, taken as decided (§15 left it open). |
| Hourly rows, and service events | **90 days** | the same. One year at this shape is about 5,000 rows. |
| Points in one answer | at most **288** (5-minute buckets for a day) | enough for a line the width of a phone; bigger spans use bigger buckets. |

These should be checked on a real board (SD card writes once a minute are
small, one row in one table), like the watchdog's 60 s (box-radio-and-boot §2.2).

It starts once the box has its first admin (the same condition as
identityd's), so a box nobody has set up starts nothing (box-radio-and-boot
§2).

## 4. When things go wrong

* **The history file is damaged:** healthd sets it aside
  (`health.sqlite.damaged-<time>`) and starts a new one, so the box is still
  watched. Unlike identityd's register or deltd's catalog (exit 65, restore a
  backup), the history describes only this box's past and is nobody's work.
* **healthd stops or freezes:** it feeds systemd's watchdog only while its
  file answers, and restarts like the other base services (§2.2 of
  box-radio-and-boot). The Overview says "The box stopped keeping readings"
  when the newest reading is more than 3 minutes old, and Health and
  services shows healthd itself as a service.
* **Backups:** the folder is left out of every backup
  (`docs/box-backup.md` §3): it describes the old hardware.

## 5. Who reads it

`deltd`, through `GET /api/v1/health?hours=N` (1 to 2160, default 24): an
admin's (`admin.console`) over HTTPS, like the rest of Box settings. deltd
opens the file read-only; its folder is `2750 deltos-health:deltos-deltd`,
so no one else reads it. The answer: `points` (each bucket's average and
highest load, memory, temperature, throttled at any time, least free space),
`events`, `running` (a reading in the last 3 minutes), `bucket_seconds`,
`interval_seconds` and `kept`. healthd never goes through `deltos-shelld`:
it changes nothing (Track F §6).

`deltos-shelld` (root), read-only, for the support file an admin saves to a
drive (`docs/shelld.md` §3.6, since 2026-12-08, WebOS stage 32): the summary
now, the last 7 days hour by hour, and the services' events in that week.

## 6. Not yet

| Open | Why it waits |
|---|---|
| Connectivity (E4's connectivity API, Track E §7) | not built; the uplink's state is root's registry and the leases are `deltos-dns`'s, which healthd is not given |
| G1's per-service health API | waits for G1; add-ons do not run yet |
| ~~Per-box health in the fleet view (F6)~~ | Built 2026-12-08 (stage 29): a paired box's status carries `health` (`docs/fleet.md` §3.5) |
| ~~An alert that reaches the admin with Box settings closed~~ | Built 2026-12-08 (stage 31): an amber mark in the top bar counts what needs the admin (`docs/webos.md`); nothing yet outside the page |
| ~~Saving the history or a service's log to a drive~~ | Built 2026-12-08 (stage 32): the support file carries the week's history and events, beside each service's last 40 log lines it already carried (shelld §3.6) |
| Its own memory floor on the minimum spec | measured on x86 only: 4,988 kB resident, 524,288 bytes of history at full retention (`system/apps/health.toml`) |
