# deltos-shelld — the Key Holder, and Add-on Installs

_First build 2026-11-23 (stage 3 of `docs/base-addons-admin.md` §11); pack
installs added 2026-11-23 (§7)._
Implements `docs/privilege-boundary.md` §3, §5 steps 6–7, §6 step 3, rules
1–6, 10, 12 and 18, the add-on half of `deltos-installd` (F4,
`docs/base-addons-admin.md` §7) and its pack half (Track F §4, §7 here).
Code: `crates/deltos-shelld`.

## 1. In plain words

`deltos-shelld` is the only program on the box allowed to change it. The
box API (`deltd`) faces the network and holds no powers; when a person asks
to change something, `deltd` passes the request to shelld over a local
socket. Shelld does not take `deltd`'s word for anything. It asks the
sign-in service (`identityd`) itself whether the session is live, was made
over HTTPS, and holds the permission, and for anything that cannot be undone
it redeems the one-use password ticket the person earned by typing their
password again. Only then does it act, and every request, allowed or refused,
goes into a log the box keeps.

It knows a fixed list of actions and nothing else. There is no "run this
command".

## 2. How it runs

| | |
|---|---|
| User | **root** (privilege boundary §3: "privileged"). It writes the network registry (root's alone), the add-on folders and, on a restore, the whole state tree. |
| Door | One Unix socket, `/run/deltos/shelld/shelld.sock`, mode `0660`, in a folder `2750 root:deltos-shellc`. `deltos-deltd` is the group's only member (rule 1). `PrivateNetwork=yes`: no TCP port, no UDP port, only loopback. |
| Callers | Every connection's user id is read from the kernel (`SO_PEERCRED`). Only `deltos-deltd` is served; anyone else is disconnected before a byte is read (rule 2). |
| Its own questions | To `identityd`, which recognises shelld by its user id. **Decided 2026-11-23:** since shelld runs as root, `identityd` runs with `--shelld-user root`. Root may then make only shelld's three calls (`session`, `has_permission`, `redeem_ticket`); a root process could read the register's files directly anyway (rule 2: root already owns the box), so nothing is given away. |
| Unit | `system/systemd/deltos-shelld.service`: after `identityd`, before `deltd`, started by `deltos-box.target`, waits for the first admin like `identityd`. |

**One worker.** Every action that passed its checks runs on one thread, one
at a time, in the order checked. Two actions never change the same register
at once, and installs run one at a time (Track F §4). Checks run on each
connection's own thread, so a long install never delays a refusal.

## 3. The socket's calls

One JSON object per line each way, the same wire format as `identityd`
(`{"ok": ...}` or `{"error": {"code", "detail"}}`, codes from deltd API §7).

| Call | Arguments | Answers |
|---|---|---|
| `describe` | `action`, `args` | The permission, whether it asks again, the argument digest a ticket is bound to, and whether it is long. Changes nothing, needs no session. |
| `act` | `action`, `args`, `session`, `over_https`, `ticket` (if it asks again) | A short action: its result. A long one: `{"job": id}` at once. |
| `job` | `job`, `session`, `over_https` | The job's state. Only the person who started it can read it; to anyone else it does not exist. |
| `list` | `listing`, `session`, `over_https` | `addons`, `addon_sources` (`apps.manage`), `packs`, `pack_sources` (`content.install`), `drives` (`backup.manage`), `leases` (`network.configure`), `action_log` (`admin.console`, the newest 200 entries), `actions` (the list itself, no session). |

**How `deltd` will use a re-confirmed action** (privilege boundary §6): it
calls `describe` with the person's exact arguments, has `identityd` issue a
ticket for that action and digest after the person types their password
(`issue_ticket`), then sends `act` with the ticket. Shelld computes the
digest again itself and `identityd` checks the two match, once, within the
minute. The digest is computed in one place (each action's own crate), so
the two sides can never disagree on the bytes.

`over_https` is `deltd`'s statement of how the request reached the box.
Shelld cannot see the network, so it cannot check this itself; it checks
that the **session** was made over HTTPS, which `identityd` records and no
network request can change. A buggy `deltd` that reports plain HTTP as HTTPS
can still only act for a session that was made over HTTPS by someone who
holds the permission (privilege boundary §11).

**Jobs** (contract §7.2): `queued`, then the action's own states (`fetching`,
`verifying`, `installing`, `installed` for add-ons; `running` for backups),
ending in `done`, `failed_signature` or `failed_rollback` (both terminal,
never retried: contract §7.2) or `failed` with the error. Kept in memory, the newest 64 finished ones; a restart of
shelld forgets them (the log keeps the outcome).

### 3.1 The list as built

| Built | Not built yet (refused by name: "on the list but not built yet") |
|---|---|
| `approve_name`, `remove_name`, `set_address_reservation`, `remove_address_reservation`, `set_uplink_sharing`, `configure_ap` (network, `deltos_net::actions`) | |
| `start_backup`, `review_backup`, `restore_backup` (`deltos_backup::actions`) | `convert_zim_from_drive`, `stage_upload`, `pair_box` |
| `install_addon`, `update_addon`, `roll_back_addon`, `remove_addon`, `set_addon_running` (§4); `set_addon_folder` and the `addon_folders` listing (2026-12-10, `docs/media-hub.md` §4a) | `set_language`, `set_home_screen` (§6 says why each waits) |
| `install_pack`, `remove_pack`, `roll_back_pack` (§7) | |
| `restart_service` (base services, §3.2; 2026-11-30) | |
| `mount_removable`, `eject_removable` (§3.3; 2026-11-30) | |
| `power_box`, `set_clock` (§3.4; 2026-11-30) | |
| `apply_update`, `roll_back_update` (§3.5; 2026-11-30) | |
| `save_support_file`, `export_activity` (§3.6; 2026-11-30) | |
| `join_network`, `leave_network` and the `wifi` / `wifi_scan` listings (§3.7; 2026-11-30) | |

### 3.2 Health and services (2026-11-30)

`crates/deltos-shelld/src/services.rs`. Two listings, both behind
`admin.console`: `services` gives each base service whose manifest
(`/usr/lib/deltos/apps/*.toml`, systemd form) names a unit, with its health in
contract §7.1's words (`healthy`, `starting`, `restarting`, `stopped`,
`failed`, from `systemctl show`'s ActiveState and SubState), memory now
against its declared floor, restarts and since when, and while it is not
running why it stopped (`stopped_because`, from systemd's `Result` and exit
status: `stopped_answering` when its watchdog fired, `data_damaged` for exit
65, `crashed`, `exited_with_error`, `gave_up`, `timed_out`; since
2026-12-08, `docs/box-radio-and-boot.md` §2.2); and the box's own load,
memory, the hottest thermal zone and, on a Raspberry Pi, whether it is
throttled now. It also lists data a base service cannot run from
(`damaged_data`; since 2026-12-08 `network` when the network registry fails
SQLite's `quick_check`, which `deltos-net-render` refuses with exit 65).
`service_log` gives the last 40 journal lines of one service,
named by its manifest's name, never a unit typed in. `restart_service`
(`service.restart`, no re-confirm, a job) restarts one base service by that
name; a name no manifest gives is refused, so `ssh` or any other unit cannot
be reached. `systemctl` and `journalctl` are flags (`--systemctl`,
`--journalctl`) so the browser rig can answer from a file; the VM recipe uses
the real ones.

### 3.3 Storage and drives (2026-11-30)

`crates/deltos-shelld/src/storage.rs`.

**Decided 2026-11-30: the filesystem types rule 19 leaves to Track E.**
Track E named none, and under Commander's delegation the recommended
choice was taken rather than leaving drives unbuilt: the box opens **FAT
(`vfat`), exFAT and ext4**, and nothing else. FAT and exFAT are how USB
sticks and SD cards come; ext4 is what a Linux machine makes. **NTFS is
left out**: its kernel driver is the youngest and largest of the choices,
and a crafted drive is the input rule 19 guards against. A Windows-formatted
drive is listed and refused by name ("this drive's format, ntfs, is not one
the box opens"). Adding NTFS later, read-only, is one line here and a
decision for Track E.

- **Which drives:** only devices the kernel reports as removable or
  hot-plugged (`lsblk` `RM`/`HOTPLUG`), with a filesystem; never the box's
  own disk. A drive is named by its kernel name (`sdb1`) from the
  `storage` listing, never a path (rule 6).
- **How:** `systemd-mount --fsck=no --type=<type> --options=nosuid,nodev,noexec,noatime,ro` at
  `/run/deltos/drives/<name>`; FAT and exFAT also `uid=0,gid=0,fmask=0133,
  dmask=0022`, since they have no owners on the drive. **Read-only unless
  opened for a backup** (`for_backup`, rule 19), which needs
  `backup.manage`; opening to read needs `content.install`, as does eject.
  Neither asks for the password again: nothing on the box changes.
- **Eject:** `sync`, `systemd-umount`, remove the folder. A drive still in use is
  not ejected, and says so.
- **The `storage` listing** (`admin.console`): each removable drive with
  its label, format, size, whether the box opens that format, and whether
  it is open (and writable) or in use elsewhere; and the box's own space:
  total and free on the drive holding the packs, and bytes in packs, packs'
  own data and add-ons.
- **Why systemd mounts it, not shelld** (found on the emulated ARM64 box,
  2026-11-30): shelld's unit gives it a mount namespace of its own
  (`PrivateTmp`, `ProtectHome`, `ProtectKernelModules`), so a drive shelld
  mounted itself was seen by shelld alone and nothing else on the box, and
  the unit cannot load the filesystem's kernel module. `systemd-mount` asks
  systemd to mount it in the box's own namespace, from where it reaches
  shelld's too. `--fsck=no`: no checker is run as root on a drive the box
  does not trust.
- `lsblk`, `systemd-mount` and `systemd-umount` are flags (`--lsblk`, `--mount`,
  `--umount`) so the browser rig, where shelld is not root, answers from
  stand-ins; the VM recipe opens, writes a backup to and ejects a real
  (emulated) USB stick.

### 3.4 Power and time (2026-11-30)

`crates/deltos-shelld/src/power.rs`. Both need `admin.console` over a
secure session (privilege boundary §8).

**Decided 2026-11-30, under Commander's delegation** (the recommended
option each time; none of these is a spec value, and nothing here was
measured or needed measuring):

- **`power_box` `{what: "restart" | "shut_down"}`** asks for the password
  again, and the ticket is bound to `what`, so a ticket to restart is not a
  ticket to shut down. **It never cuts a job short: while any shelld job
  runs (a backup, an install, a clock change), it is refused with `busy`**
  and names the job. The design said "jobs finish or are stopped first";
  refusing is the safe half of that, and stopping a job is left out because
  no job can be stopped halfway safely today. It runs `systemctl --no-block
  reboot` or `poweroff`, so the answer reaches the admin before the box goes
  down; systemd then stops every service in order.
- **`set_clock` `{unix_seconds?, time_zone?}`** (at least one), no
  re-confirm. The WebOS sends the admin's device's time.
  - **A box keeping time from the internet keeps it**: while `timedatectl`
    says NTP is synchronised, a time is refused and only the time zone may
    change. A box that tries NTP but cannot reach a server is exactly the
    one that needs this, so the time is set with `date -u --set=@N` (not
    `timedatectl set-time`, which refuses while NTP is on); when NTP reaches
    a server later, it wins.
  - **A time before `deltos-tls`'s clock floor (2026-11-01) is refused**:
    it is earlier than the box's software, and is what a device with a
    wrong clock (or a box with no clock battery) would send.
  - **A time zone must be one the box's own list names**
    (`timedatectl list-timezones`), checked again just before it is set.
  - After the time moves, shelld restarts `deltos-tls.service`, which
    reissues any certificate made under the untrusted clock and restarts
    `deltd` only if it did (`docs/box-certificates.md`). That is why
    `set_clock` is a job: `deltd` may restart under it and reads the end
    from shelld once it is back. If `deltos-tls` cannot be run, the clock is
    still set and the result says the certificates were not checked.
  - It moves the system clock only. A box with a clock battery keeps time
    itself; writing to the battery-backed clock is left to the system.
- **The `clock` listing** (`admin.console`): the box's time, time zone,
  whether NTP is on and synchronised, whether the time is past the clock
  floor (`trusted`), and the box's list of time zones. Box settings says
  the clock needs the admin when it is before the floor, or more than a
  day from the admin's device (the day `deltos-tls` dates certificates
  back by), unless NTP is synchronised.
- `timedatectl` and `date` are flags (`--timedatectl`, `--date`; power uses
  `--systemctl`) so the browser rig answers from stand-ins that only record.

### 3.5 System updates (2026-11-30)

`crates/deltos-shelld/src/updates.rs`, and `deltos-make-update`, the
release process's tool that makes one (never installed on a box).

**Decided 2026-11-30, under Commander's delegation.** Track E's update
design (E2) is the appliance image's A/B deployments through rpm-ostree;
that image (E1) is not built, and the box as built is the installable stack
(Debian or Ubuntu with `system/install.sh`), for which Track E §3 leaves
updates an open decision. The recommended option, taken:

- **An update is DeltOS's own programs, signed.** A `.deltos-update` file
  is a tar of `release.json` (`schema` 1, `version` MAJOR.MINOR.PATCH,
  plain-words `notes`) and `bin/<program>` for **every** program
  `install.sh` installs, nothing else (no links, no other paths, a program
  left out refuses the whole update). Its `.minisig` is beside it, made
  with the **update key**, separate from the add-on and pack keys (the
  same reasoning as Track F §8: one stolen key opens one door). **No update
  key exists yet, so a real box refuses every update**, as with add-ons
  and packs; the listing then shows the file as not signed and reads
  nothing inside it.
- **Found on a drive**, like packs and add-ons: each drive's top folder
  (opened in Storage, §3.3), and `--update-source` folders.
- **Releases are folders.** `install.sh` puts the programs in
  `/usr/lib/deltos/releases/<version>/bin` and makes `/usr/lib/deltos/bin`
  a link to it, so every unit's `ExecStart` is unchanged. `apply_update`
  copies the file to the box's own disk, checks the signature of that copy,
  reads `release.json`, refuses a version not above the running one,
  unpacks into a folder of its own (programs `0755`, root's, set-user-id
  never kept), then swaps `bin` to it in one rename and links
  `releases/previous` to the one it replaced. **Two releases are kept, never
  more.** `roll_back_update` swaps the two links back. Both ask for the
  password again (`system.update`); applying is a job.
- **Nothing under `/var/lib/deltos` moves**: people, packs, notes and
  settings are the same on either release (Track E §3's boundary). A newer
  release that changed a store's schema and an older one that cannot read
  it is the case this leaves open; schema changes so far only add.
- **Restart:** three seconds after the action ends (so the admin's screen
  reads its end; the WebOS polls a job at most every 2 s), shelld runs
  `systemctl --no-block restart` on `deltos-identityd`, `deltos-deltd` and
  `deltos-shelld`. The one-shot programs (`deltos-tls-provision`,
  `deltos-capability`, `deltos-net-render`) run the new release at their
  next run. Refused, like `power_box`, while any job runs (`busy`).
- **Not built:** rolling back by itself when the new release fails its
  health checks. That is contract §13's rollback trigger, whose window and
  failure count are measured on real hardware, never guessed. Units,
  manifests and `libexec` scripts are not carried by an update yet: a
  release that changes them is installed with `install.sh`.
- A box installed before releases were folders (`bin` a real folder) is
  told to install again with `install.sh`, which turns `bin` into the link.

Each family keeps its own type, checks and `Authorized` in the crate that
owns what it changes: nothing in those crates changes the box except through
a function that takes an `Authorized`, which only that crate's `authorize`
makes. Shelld reads the request into the family's fixed shape
(`deny_unknown_fields`: an extra argument is an error, never ignored) and
hands it over.

### 3.6 The support file and the activity export (2026-11-30)

Two files an admin writes to a drive on request, to hand to whoever helps
them (privilege boundary §8). Nothing is ever sent anywhere (contract §16).
Both take a drive id from a listing, need `admin.console` over a secure
session, and ask no password again: they change nothing on the box. The
drive must be open for writing (as for a backup, §3.3). The file is written
beside its final name and renamed into place, then the folder is synced.

**`save_support_file`** writes `deltos-support-<unix time>.json`. Its
contents were decided under delegation, to answer "what is wrong with this
box" without telling anyone who uses it:

| Carried | Left out, and why |
|---|---|
| The running release; the capability record; the clock (time zone, NTP, whether it is trusted) | The box's list of time zones: it says nothing about the box |
| Each base service's state, memory and restarts, and its last 40 log lines, with network and hardware addresses masked (`[address]`, `[hardware address]`) | Anything else from the journal. DeltOS's services log no reading by design (no query log, contract §16), so the lines left are about the services |
| The box's vitals and space; each drive's type, size and whether it is open | Drive labels: a label is whatever its owner named it ("Amara's stick") |
| Installed packs by id and size, add-ons by id and version | Names of people anywhere |
| The action log's last 200 entries as when, which action and how it ended | Who (`by`), the arguments and the detail: these can name a person, a Wi-Fi network or a drive |
| The box's health history from `deltos-healthd` (since 2026-12-08, WebOS stage 32; `docs/box-health.md`): the summary now, the last 7 days hour by hour (load, memory, temperature, throttling, free space) and the base services' restarts, stops and recoveries in that week, read-only (`--health-db`) | Anything older: a week is what Box settings' Health shows, and enough to say when trouble began (decided under delegation) |

**`export_activity`** writes `deltos-activity-<unix time>.jsonl`: the action
log as kept (§5), the admin's own record of who changed what. It names
people by profile id only, and secrets were never in it.

deltd: `POST /drives/{id}/support-file` and `POST /drives/{id}/activity`
(API §6.8). The WebOS offers them in Box settings' About ("Save a support
file") and Activity ("Save to a drive"), and sends the admin to Storage to
open a drive when none is open for writing.

### 3.7 Joining a Wi-Fi network for the box's internet (2026-11-30)

The box joins a school's or a home's Wi-Fi as a client, **on a second radio**,
while its own hotspot keeps running on the first (`docs/box-network-plan.md`
§3.3). `deltos_net::wifi` holds the checks and the files.

shelld itself has **no network** (`PrivateNetwork=yes`, Unix sockets only), so
it cannot reach a radio: `iw` there answers "Failed to connect to generic
netlink" (found by the VM recipe, 2026-11-30). It asks through two root
oneshot units instead, started with `systemctl start` and waited for:
`deltos-wifi-survey.service` writes `iw dev` and each radio's `iw dev <if>
link` to `/run/deltos/wifi` (0700 root), and `deltos-wifi-scan@<if>.service`
brings one radio up and scans it into `scan-<if>`, or writes the reason to
`scan-<if>.err`. Both run `system/libexec/deltos-wifi-survey`, hold only
`CAP_NET_ADMIN`, and write nothing else. The interface name is checked by
shelld (and never starts with a dot) before systemd sees it, and again by the
script. The tests and the browser rig run `iw` and `ip` stand-ins directly
(`--iw`, `--ip`; `crates/deltos-shelld/src/wifi.rs`).

| Call | What | Needs |
|---|---|---|
| listing `wifi` | Each Wi-Fi interface (`iw dev`) and its role (`hotspot`, `uplink`, `free`), whether the box can join (a hotspot and a free radio), the joined network (name, security, connected, signal, address and router while connected; **never its password**) | `network.configure`, secure |
| listing `wifi_scan` (`name`: the radio) | Brings the radio up and scans (`iw dev <if> scan`, once more after 2 s if busy): one row per network name, strongest first, `security` `open` / `wpa2` / `wpa3`, or `unsupported` `enterprise` (a personal account) or `wep` (broken). Hidden networks are left out. Refused on the hotspot's radio or a name that is not a radio here | `network.configure`, secure |
| `join_network` `{interface, ssid, security, passphrase}` | Kept in the network registry (schema 3, `wifi_uplink`, root-only like the hotspot's password); renders `wpa_supplicant.conf` (0600) and `uplink.env`; `deltos-net-apply` starts `deltos-wifi-uplink` and `deltos-wifi-dhcp`. Joining again replaces the network. Refused on the hotspot's radio, on a box joined to another network (no hotspot), and on a name `iw` does not list | `network.configure`, secure, **re-confirm** (bound to the password's digest) |
| `leave_network` | Forgets the network and its password; the client stops and gives back its address and route; if internet sharing had no other way out, it is turned off | `network.configure`, secure |

The log line names the network and the radio, and writes the password as
`[redacted]`. Joining is asked again because it connects the box to someone
else's network; leaving only takes it off one. `leave_network` is new on the
privilege boundary's closed list (§8); `join_network`'s arguments are the
scan listing's own fields rather than an opaque network id, since a name and
its security are what the admin chose.

deltd: `GET /network/wifi`, `GET /network/wifi/{radio}/scan`,
`POST /network/join`, `DELETE /network/join` (API §6.8). Box settings shows
them under Wi-Fi and network, "Internet over Wi-Fi".

## 4. Add-ons

### 4.1 The pipeline

`install_addon` and `update_addon` take a **source id** from the
`addon_sources` listing (`<origin>/<file>.deltos-addon`; a path is refused
before anything is read, rule 6), and the id and version the admin chose.
The listing gives each bundle's `id` and `version` as its file name says
them (`<id>-<version>.deltos-addon`, the version after the last hyphen
followed by a digit; null when the name says neither), without opening the
bundle; step 3 refuses a bundle that holds anything else (since
2026-12-09, `docs/addon-platform.md` §17).

1. **Fetching.** The bundle and its `.minisig` beside it are **copied** into
   root's staging folder (`/usr/lib/deltos/apps/.staging/<random>/`) before
   anything reads them, so a file swapped on the drive after the check cannot
   be the one installed. At least twice the bundle's size must be free.
2. **Verifying.** The copy's minisign signature is checked against the
   add-on key (§4.3), in shelld, with a small verify-only library (no program
   is started on untrusted input). A failure ends the job `failed_signature`.
3. **Installing.** The bundle (a tar file) is unpacked with **plain files and
   folders only**: a path outside the bundle, a link, a device file or a
   name given twice is refused, every file is written `0644` and every
   folder `0755` whatever the archive says (so nothing set-user-id), at most
   10,000 entries. The manifest must be an add-on, must name the id and
   version the admin chose, and the licence, the compose file and the icon
   it names must be there.
4. **Fit check** (`docs/base-addons-admin.md` §6) against the base manifests
   and every installed add-on (the one being updated left out). **Does not
   fit** ends the job `does_not_fit` with each reason. **Cannot tell** ends it
   `confirmation_required` unless the request said `accept_unmeasured`, which
   makes the action ask for the password again (§4.4).
5. **Placed** by renaming into `/usr/lib/deltos/apps/<id>/<version>/`, its
   data folder `/var/lib/deltos/apps/<id>/` made (`0750`) if new, then
   **registered** in `/var/lib/deltos/apps/installed.json`, written whole,
   synced and renamed into place. A crash before the register is written
   leaves files no register names, cleaned up by the next install.

`update_addon` needs a newer version; the previous one is kept for
`roll_back_addon` and the one before that removed (G1 keeps two).
`remove_addon` always asks again, refuses while another installed add-on
depends on it, takes it out of the register first and then removes its
files, and its data only if the admin chose to delete it.
`set_addon_running` (`service.restart`) records whether the admin wants it
running.

**Running (2026-12-08, WebOS stage 34).** A compose add-on runs under
Podman and systemd (`docs/addon-platform.md` §3, §14): after it is
registered its images are loaded, its network made, a loopback port from
30000 given to each service that publishes one (kept in `installed.json`
as `ports`, with its `units`), one unit per service written to
`/etc/systemd/system/deltos-addon-<id>-<service>.service`, the add-on
firewall written, and the units started, each waiting for its first passing
health check. Anything failing undoes a new install completely, or puts
an update's previous version back. `set_addon_running` enables and starts
the units, or stops and disables them; `roll_back_addon` starts the kept
version's units; `remove_addon` stops them and removes units, images,
network and firewall rule. Every change to the register also writes
`/etc/deltos/addon-routes.json`, which `deltd` proxies by
(`docs/addon-platform.md` §15).

**Dependencies one at a time.** The fit check refuses a compose add-on
until `platform` is installed, so the dashboard installs the platform
first, then the add-on, as two actions. The design's "with the dependencies
the fit check named" in one action can come with the store (stage 6); it
needs a multi-bundle source the store does not have yet.

### 4.2 Where things go

| Path | Holds |
|---|---|
| `/usr/lib/deltos/apps/<id>.toml` | Base manifests, from the system image (unchanged). |
| `/usr/lib/deltos/apps/<id>/<version>/` | **[Decided 2026-11-23]** An add-on's unpacked bundle: its manifest, compose file, icon, licence and image archives. Outside the state tree, so backups never carry image archives (they are reinstalled from their bundles). |
| `/usr/lib/deltos/apps/.staging/` | Installs in progress, on the same filesystem, so placing is a rename. |
| `/var/lib/deltos/apps/<id>/` | The add-on's own data (contract §10, proposed 2026-11-22). |
| `/var/lib/deltos/apps/installed.json` | **[Decided 2026-11-23]** The register of installed add-ons. Inside the state tree, so a backup carries it and a restore knows which add-ons to put back. (App ids cannot hold a dot, so it never collides with an add-on's folder.) |

### 4.3 The add-on key

Bundles must be signed with the project's add-on key (`--addon-key`, a
minisign public key file). **There is no project add-on key yet**: nobody
has made one, and its custody is the project's to decide with the store
(stage 6). Until the system image ships one in `/usr/lib/deltos/shelld.env`,
**every add-on install is refused** with `failed_signature`, never let
through unsigned. How a box trusts a bundle not signed by the project (a
school's own app) is open (`docs/base-addons-admin.md` §10).

### 4.4 An add-on nobody has measured

`docs/base-addons-admin.md` §5.3 lets an admin install an add-on whose floor
is open, after a password re-confirmation. A ticket must be bound to the
request before shelld has read the bundle, so the request carries
`accept_unmeasured`: false, and a "cannot tell" install fails
`confirmation_required` with the reason; true, and the action asks for the
password before it starts. **Stricter than §5.3, decided 2026-11-23:** it
asks whenever the answer is "cannot tell", which includes a box whose own
operating system has never been measured, not only an add-on with an open
floor. Either way the box may run short of memory, and the admin should know.

## 5. The action log

`/var/lib/deltos/shelld/actions.log` (**decided 2026-11-23**, contract §10),
one JSON line per request: `at` (Unix seconds), `by` (profile id, or
`unknown` when no live session was given), `action`, `args` (a summary with
every secret as `[redacted]`: Wi-Fi passwords, backup passphrases; ticket
passwords never reach shelld at all), `result` (`ok`, `started` for a job,
or the refusal or failure code), `detail` and `job`. Refusals are logged as
well as successes. Each line is appended and synced before the answer goes
back; if the log cannot be written, the action reports `internal`.

The file is opened for each entry, not held, because a restore replaces the
state tree and the next entry must go to the file now in place. It is
carried by a backup like the rest of the state tree and never otherwise
leaves the box (contract §16); `export_activity` (stage 4) will write it to
a drive on an admin's request.

## 6. What waits, and why

- **Packs from the catalog, a peer or an upload.** `install_pack` is built
  for packs on a drive (§7); the catalog's download folder (B4/B13), peers
  (D8) and uploads (`stage_upload`, whose trust is open) add origins to the
  same listing when they exist.
- **The capability record** (built 2026-11-24, `docs/box-capability.md`).
  The fit checks (§4.1 step 4, §7.2 step 3) read
  `/var/lib/deltos/capability.json` (contract §9). `deltos-capability`
  writes it when the box is set up, with the profile the person chose, and
  measures the hardware again at every boot before shelld starts. Without
  it every add-on and pack install ends `not_enough_resources` ("the box
  has not measured itself yet"), never guessed. Shelld does not write it:
  the profile is a setup choice, not something a key holder measures.
- **Drives** (`mount_removable`, `eject_removable`): built 2026-11-30, §3.3.
  A mount point made under `/run/deltos/drives/` by root at the console is
  still listed and usable as before.
- **Power and time** (`power_box`, `set_clock`): built 2026-11-30, §3.4.
- **System updates** (`apply_update`, `roll_back_update`): built 2026-11-30
  for the installable stack, §3.5; the appliance image's A/B (E2) waits for
  E1.
- **`set_language`** (the shell's default language): waits for a second
  translation. The WebOS has only English today (`strings-en.js`); a
  choice of one is not built. Each person already picks their own
  language in Settings, from the translations the box has.
- **`set_home_screen`**: carried out by `deltd` itself (2026-11-30, WebOS
  stage 19): the home screen is what the box offers, kept in `deltd`'s
  catalog like the Guest choice per pack, and changes nothing of the
  box's system. The name stays as the permission it is held to.
- **`save_support_file`, `export_activity`**: built 2026-11-30, §3.6. F14's
  aggregate export is a separate thing and still waits for its design.
- **`convert_zim_from_drive`, `stage_upload`**: how a box-converted or
  uploaded pack is trusted is open (privilege boundary §14).
- **`join_network`**: built 2026-11-30, §3.7, on a second radio. Joining on
  the hotspot's own radio (concurrent AP and client on one chipset) waits
  for real hardware (Track E §6, E7).
- **`restart_service` for add-ons**: each add-on service restarts on
  failure, and when its health check fails, on its own (stage 34);
  restarting one by hand from Health and services comes with stage 36.
  Base services are built (§3.2).
- **The internal list** (§9): its callers (`identityd` on kiosk sign-out,
  `deltd`'s catalogue, the health daemon) do not call shelld yet.
- **`deltd`'s side**: the endpoints that pass requests to shelld (deltd API
  §6, privilege boundary §5 step 5) come with the dashboard (stage 4);
  `deltos_shelld::client::Client` is what `deltd` will hold.

## 7. Packs

### 7.1 In plain words

A **pack** is one `.wax` file (SPEC §1): a library of pages. Installing one
means checking that the project signed it, that it is not an older copy of a
pack the box already had, and that the box can run it, and then putting it
where `deltd` serves packs from. `deltd` notices the new file within a few
seconds (it looks every 5 seconds), gives it its own web address and starts
serving it; nothing restarts.

The risky part is **reading** the pack. Its index is made of SQLite
databases written by somebody else, and a database crafted to break SQLite
could take over whatever program opens it. So the key holder never opens
one. It starts a small helper, `deltos-pack-check`, as its own user
(`deltos-packcheck`) with no network and no powers, and the helper says
where the databases lie in the file and what the manifest says. Shelld then
checks what it was told: it reads the 128-byte header itself, hashes the
header and those byte ranges itself, and checks the publisher's signature
over that hash itself. Ranges that are not the ones the publisher signed
give a hash the signature does not cover, and the pack is refused.

### 7.2 The pipeline

`install_pack` takes a **source id** from the `pack_sources` listing
(`<origin>/<file>.wax`; a path is refused, rule 6) and the `archive_uuid`
the admin chose, in its canonical form only (contract §11). It is a job:

1. **Fetching.** At least the pack's size must be free. The pack and its
   `.minisig` are **copied** into the install's own folder under
   `/var/lib/deltos/packs/.staging/<random>/` before anything reads them.
   `.staging` is `0711` (the helper can pass through, not list); the
   install's folder is `0750 root:deltos-packcheck`, so the helper can read
   that one pack and nothing else of root's.
2. **Verifying.** Shelld reads the header and refuses a file that is not
   the pack chosen. The helper (§7.1) answers with the segment ranges and
   the manifest. Shelld checks the ranges are in order, apart, inside the
   file, after the header, at most 64 (SPEC §5.1), and that the last is
   where the header points; computes the SPEC §8.1 digest; and checks the
   minisign signature over it with the pack key (§7.3), prehashed only
   (SPEC §8.2's `-H`), and that its trusted comment names this archive
   (SPEC §8.3). Any failure ends the job `failed_signature`. Then the
   **older-edition check** (§7.4): an older edition ends it `failed_rollback`.
3. **Installing.** The **fit check** is contract §2.3's comparison rule
   against the capability record (§9): `min_ram_bytes` against `ram_bytes`,
   `arch` (`any` or the box's own), `gpu: required` against a box with none,
   and storage. A retired `min_hw_tier` maps to its own floor (contract §11)
   and one that cannot be mapped is refused. **Storage, decided
   2026-11-23:** what is free with the staged copy already counted must
   cover the larger of `min_storage_bytes` and `runtime_storage_bytes`, not
   their sum: both are defined as "beyond the archive itself", so adding
   them would count the same need twice; the larger is the one that must
   fit. Every pack in `depends_on` must be installed. A box already holding
   512 packs refuses a new one (contract §8: `pack_index` 0–511). Each
   reason is named; the code is `not_enough_resources`, or
   `not_enough_storage` when storage is all that is short.
4. **Placed.** The new signature is renamed beside the pack's place first,
   then the pack: `/var/lib/deltos/packs/<archive_uuid>.wax` (`0644`, root),
   or, for an update, the file name the installed edition already has, so
   `deltd` sees an updated pack and keeps its hostname and its readers'
   in-pack storage (contract §8). For an update the old edition's signature
   is kept first as `<file>.minisig.previous` (§7.5). Its writable storage
   `/var/lib/deltos/packs-data/<archive_uuid>/` (contract §10) is made
   `0750`, owned by `deltd`'s user, if new.
5. **Registered** in `/var/lib/deltos/shelld/packs.json` (§7.4).

An install of the edition already installed is refused; an update must be
newer than the installed edition, by version or, at the same version, by
the header's `created_at`.

`remove_pack` always asks for the password again (privilege boundary §8),
refuses while another pack shelld installed lists it in `depends_on`,
removes the file, both signatures and the pack's storage, and keeps the
newest edition seen. `deltd`'s next scan stops serving it and frees its
`pack_index` for a later install at a higher generation: that is
`retire_pack_hostnames` (privilege boundary §9), which `deltd`'s catalog
already performs on every scan, so nothing calls it from shelld.

### 7.3 The pack key

Packs must be signed with the project's pack key (`--pack-key`, a minisign
public key file; Track F §8, "the project key"). **No such key exists yet**,
for the same reason as the add-on key (§4.3): its custody is the project's
to decide. Until the system image ships one in `/usr/lib/deltos/shelld.env`,
**every pack install is refused** with `failed_signature`, never let through
unsigned. Track F §8 describes one project keypair; the box takes the two
keys separately so either custody can be chosen, and the image may point
both flags at the same file. Packs baked into the image (Track F §4,
"starter packs") are in place before the first boot and need no install.

**The admin's own publisher key (2026-12-06, `trust_pack_key`).** Commander
decided the custody: one DeltOS publisher key, made by the publisher on
their own computer in the converter app ("Your publisher key", password
protected, the secret half never leaves that computer), and boxes trust
that key. The admin pastes its public key in Box settings → Packs →
Trusted publisher; `trust_pack_key {key}` (the `.pub` file's two lines or
the `RW…` line alone; `content.install`, **the password asked again**)
writes it to `/var/lib/deltos/shelld/pack-key.pub` (beside, then renamed).
When that file is there it is the key, in place of `--pack-key`; a second
`trust_pack_key` replaces it, so the box trusts one publisher at a time.
Packs already installed stay; later installs, updates and rollbacks are
checked against the new key. `GET /installs` (the `packs` listing) carries
`publisher_key` (`key_id` as minisign prints it, `public_key`,
`chosen_by_admin`) or `null`. Nothing is trusted on first use: a box with
neither key still refuses every pack.

### 7.4 An older edition is refused (Track A §6)

A validly signed older edition of a pack still verifies (SPEC §8.4), so a
box that accepted any signed pack could be walked back to old content.
Track A §6 asks each box to remember the highest edition it has seen and
refuse anything older for the same `archive_uuid`. **Decided 2026-11-23:**
shelld remembers both the manifest's `version` (CalVer, contract §11) and
the header's `created_at` (raised by every append, SPEC §2), and refuses an
edition older in either. The `created_at` half is read by shelld itself, so
a helper that misreports the version still cannot slip an old edition in.
The record is `newest_seen` in **`/var/lib/deltos/shelld/packs.json`
(decided 2026-11-23**, beside the action log, contract §10), kept after a
pack is removed, carried by a backup like the rest of the state tree, and
never lowered by `roll_back_pack`: the admin chose that, and the newer
edition may come back.

### 7.5 Rolling back an update

`roll_back_pack` undoes a pack's last update in place (SPEC §7.5): the
result is byte for byte the earlier edition, so that edition's own kept
signature verifies again. Shelld does not open the pack for this either.
The helper works out the plan (`wax_core::rollback_plan`: the earlier
header, where the file ends, the earlier segments' ranges, checked against
the newest segment's `prev_state_digest`); shelld hashes the earlier header
and ranges itself and checks them against the **kept** signature
`<file>.minisig.previous` before writing a byte, then applies the plan
(`wax_core::apply_rollback`, which touches only bytes: the header, then the
cut, then the v0.13 mirror) and puts that signature back in place. One step
is kept: a second rollback has no earlier signature to check and is refused
`edition_mismatch`, as is a pack whose last update was not an appended
edition. `deltd` sees the header change on its next scan; a page request in
flight during those few seconds can fail once, as during any update.

### 7.6 What the helper can and cannot do

The helper reads one file and prints one answer of at most 1 MiB. It runs
as `deltos-packcheck`, its uid and group are checked after the switch and
before it starts (any other group left and it does not run), it inherits
shelld's lack of network, and it can read only its install's folder. What
a helper taken over by a crafted pack could still do, recorded rather than
hidden:

- **Misreport the manifest** (name, version, floors, `depends_on`). The
  version half of §7.4 is backed by `created_at`, which shelld reads
  itself; the fit check could be fooled into installing a pack the box
  cannot run, which harms only that pack's readers.
- **Misreport where earlier segments lie** in a multi-segment pack whose
  signed bytes it rearranged. Shelld checks every range against the file
  and the newest one against the header, and the signature covers what is
  hashed, but where the newest segment says its predecessor is cannot be
  checked without opening it. The result would be a pack whose earlier
  segment `deltd` reads is not the signed one. `deltd` runs unprivileged
  and serves pack content as untrusted anyway (contract §8), so nothing
  gains a power; closing it fully needs a pack format whose segment
  pointers live outside SQLite, a SPEC question.

### 7.7 Decided under delegation, 2026-11-23

- the register path `/var/lib/deltos/shelld/packs.json` (§7.4);
- the helper's user `deltos-packcheck`, and its binary
  `/usr/lib/deltos/bin/deltos-pack-check` (privilege boundary §3 names a
  user per helper and no names);
- an older edition is judged by version **and** `created_at` (§7.4);
- storage is the larger of the two "beyond the archive" floors (§7.2);
- `roll_back_pack` is short, not a job: it writes a header and cuts the
  file, whatever the pack's size;
- new API code `edition_older` (409, deltd API §7): an older edition than
  the box has had; the job ends `failed_rollback`.

## 8. Tests

`crates/deltos-shelld/tests/packs.rs`, seven tests, against the same real
`identityd` and the real `deltos-pack-check`:

- a pack installed from a source listing, byte for byte, with its storage
  made and staging left empty; the same edition refused; an appended newer
  edition installed as an update, rolled back byte for byte with its own
  signature back, a second rollback refused, the newer edition installed
  again; removal refused without the password, then the pack and its
  storage removed; the older edition then refused `failed_rollback`;
- signed by another key, a box with no key, a byte changed after signing,
  no signature, another pack's genuine signature: each `failed_signature`,
  nothing placed;
- the admin's publisher key, on a box with no key and on one started with
  another: refused without the password, a key that is not one refused and
  nothing kept, then trusted, shown in the listing, and the pack it signed
  installed; the bare key line replacing it, after which an update signed
  by the old key is refused and the installed pack stays;
- a lying helper (no ranges, not where the header points, the header
  counted twice, past the end, overlapping): each refused, nothing placed;
- a pack built for another architecture, one needing more memory than the
  box has, a file that is not the pack chosen, a path as a source, a bare
  uuid, a pack whose `depends_on` is not installed: each refused with its
  reason; a pack with no kept earlier edition cannot be rolled back;
- plain HTTP, and a teacher (no `content.install`), refused for actions and
  listings; an extra argument refused;
- as root: the helper run as another user cannot read another install's
  folder and can read its own, and the pack's storage belongs to `deltd`'s
  user.

`crates/deltos-shelld/tests/shelld.rs`, ten tests, each against a real
`identityd` register on its own socket and shelld on another, called the way
`deltd` will call it:

- a connection from anyone but deltd, disconnected;
- each check refusing on its own: no session, a session said to be plain
  HTTP (a box API that forgot to check), a teacher without the permission, an
  action not on the list, one on the list but not built, an argument outside
  the shape; then the admin allowed, and all eight in the log with who asked;
- a ticket refused for other arguments, accepted once, refused when reused;
- no Wi-Fi password, backup passphrase or admin password in the log;
- an add-on installed (after the real platform manifest), refused a second
  install, updated, rolled back, stopped, refused removal without the
  password, kept from removing the platform it stands on, removed keeping
  its data, put back, removed with its data;
- a bundle signed by another key, a box with no key, a bundle changed after
  signing, and one with no signature: each `failed_signature`;
- a signed bundle holding `../escape`, a symlink and a device file: each
  refused, nothing written outside;
- an unmeasured add-on refused, then refused again without the password,
  then installed with it (verdict `cannot_tell`);
- an add-on too big for the box refused with its reasons; a bundle that is
  not the one chosen refused; a path as a source refused;
- another admin cannot read someone's job.

The emulated minimum-spec box (`system/tests/vm`) also checks shelld as
installed: root, no network, the socket's mode and group, its start order,
deltd's user served, another user and a group member that is not deltd both
refused, and then with the admin's real HTTPS session: a made-up session
and a plain-HTTP claim refused, a name approved and resolved by the phone
with no restart by hand, a backup to a drive as a job, a bundle on the drive
listed and refused for want of a key, and the log as rule 12 says.

**Result, 2026-11-23:** 136 of 136 checks pass on the emulated 2 GB ARM64 box
(results in the project files, `vm-results-2026-11-23/`). The backup through
shelld took 25 s under emulation. Shelld itself used **3.3 MiB** of memory
(resident) idle and **3.3 MiB** after every check, peak 3.3 MiB.
**Packs on the emulated box, 2026-11-24:** with a throwaway test key
(`examples/vm_test_pack`, never in an image) the box lists the packs on a
drive and which are signed, refuses one while it has no pack key, installs
the signed one as a job (the file byte for byte, `0644 root`, its storage
`0750 deltos-deltd`, staging `0711` and empty), `deltd` serves it with no
restart, an appended edition installs as an update and is rolled back byte
for byte with its own signature, an unsigned pack is refused, removal needs
the password again and then takes the pack and its storage, `deltd` stops
serving it, and the older edition is then refused `failed_rollback`.
**149 of 149 checks pass** (results in the project files,
`vm-results-2026-11-24/`). The first run found that nothing wrote the
capability record (§6); the test wrote a stand-in until `deltos-capability`
was built (`docs/box-capability.md`), and now provisions the real one (158 of 158 with it, 2026-11-24). `install_pack`
of a 29 kB pack took 10 s under emulation, the job's one-second polling
included. Shelld's memory: 3.4 MiB idle, 3.4 MiB after every check.

A base manifest for shelld (`system/apps/`) waits for its storage figure,
since the action log's growth has not been measured.
