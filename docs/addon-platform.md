# The add-on platform: running add-ons and reaching them (G1 + G2), design

_2026-12-08. WebOS stage 33. Decided under Commander's delegation of routine
decisions (the coordinator confirmed this stage the same day: add-ons are part
of the agreed product, "base DeltOS + optional add-ons", 2026-11-22). Every
choice here that differs from Track G is written as an amendment with its
reason, so it can be overruled in one place._

## 1. In plain words

Add-ons are extra apps a box can run if it has room for them, such as the
video and music library or email (`docs/base-addons-admin.md` §5). Until now a
box could check, verify and unpack an add-on, but nothing could start it.
This document says how a box runs one and how people reach it.

- **Each add-on runs in its own sealed box (a container)**, started and
  watched by the same supervisor that already restarts DeltOS's own services.
  A container that freezes is stopped and started again. One that keeps
  failing is reported to the admin before the box gives up on it, exactly as
  for the base services since stage 27.
- **An add-on brings everything it needs in its signed file.** The box never
  downloads a program from the internet to run an add-on. What the project
  signed is exactly what runs.
- **People open an add-on from the WebOS**, at its own address such as
  `media.deltos.lan`. The box's own web server checks that the person may use
  it, then passes the request on. Nobody signs in a second time, and the
  add-on never sees a password.
- **An add-on gets no more power than it needs.** It cannot see the rest of
  the box, its "root" is not the box's root, it can keep files only in its
  own folder, and it cannot reach the internet unless its manifest says why.

## 2. What Track G and the contract already settled, kept

- **One authoring format, the Compose file** (Track G §2). An add-on bundle
  carries a `compose.yaml`; this document narrows which parts of it a box
  accepts (§4).
- **The app manifest is the one contract** (contract §15, `deltos-app.toml`
  schema 1): resources, address, permissions required and defined, sign-in
  method, health check, backup set.
- **Healing in full** (Track G §14.3, Track E §23.5): a frozen service is
  healed, not only a crashed one; bounded backoff and an alert before the
  terminal `failed`; a failed update goes back to the last good version;
  damaged data is not a restart case.
- **Service surfaces are `<host>.deltos.lan`** (contract §8), covered by the
  box's existing `*.deltos.lan` certificate (`docs/box-certificates.md`).
  Pack content stays under `deltos-packs.lan` and is never proxied.
- **Add-ons listen on loopback only and get no Linux capabilities**
  (`base-addons-admin.md` §5.2). Their data lives under
  `/var/lib/deltos/apps/<id>/` (Track G §2, contract §10), so F10 backs it up.
- **`deltos-shelld` is the only program that changes the box.** Starting,
  stopping and updating an add-on are its actions.

## 3. The runtime: Podman under systemd, not the Docker engine

**[Amends Track G §2 and `base-addons-admin.md` §10 "Docker's engine runs as
root".]** Each add-on service runs as a systemd unit that starts
`podman run`. There is no Docker engine.

| | Docker Engine + Compose | Podman under systemd (chosen) |
|---|---|---|
| A program always running | `dockerd` and `containerd`, root, tens of MiB idle | none: one small `conmon` per container |
| Who restarts a container | the engine's restart policy, a second supervisor beside systemd | systemd, the supervisor every base service already uses (stage 27) |
| A frozen container | restarted only if the engine sees it unhealthy | `--health-on-failure=kill`, then systemd's own restart, backoff and limit |
| Container root | host root unless rootless mode is set up per user | `--userns=auto`: container root is an unprivileged id range on the box |
| Restarts counted by `deltos-healthd` | not seen (the unit stays "active") | seen, like any base service (stage 28) |
| In Ubuntu 24.04 for arm64 and x86_64 | `docker.io` | `podman` 4.9 |

Reasons, in order: the minimum spec is 2 GB, and a daemon that is always
running costs memory whether or not anyone uses an add-on; one supervisor
means one healing model, one restart count and one "Needs you" on the
Overview; and the open security question in `base-addons-admin.md` §10 (a
root engine on a box that holds children's data) is answered by not having
one. The Compose file stays the authoring format: the box reads it and
writes the units (§4), so a bundle's author writes what Track G said they
would.

Per service, the unit runs, in substance:

```
podman run --rm --name deltos-<id>-<service> --replace
  --userns=auto --cap-drop=all --security-opt=no-new-privileges
  --read-only --read-only-tmpfs
  --network=deltos-<id> --publish 127.0.0.1:<port>:<container port>
  --volume /var/lib/deltos/apps/<id>/data/<volume>:<path>:U
  --memory=<limit> --pids-limit=<limit>
  --health-cmd=... --health-interval=... --health-on-failure=kill
  --sdnotify=healthy
  localhost/deltos/<id>/<service>:<version>
```

The unit is `Type=notify` with `--sdnotify=healthy`, so systemd counts the
service started only once its own health check first passes. It carries the
base services' restart rule (`Restart=on-failure`, `RestartSec=2s`,
`RestartSteps=5`, `RestartMaxDelaySec=60s`, `StartLimitBurst=10` in
`StartLimitIntervalSec=10min`, `RestartPreventExitStatus=65`), so a crash
loop backs off and stops at the same ceiling. **These numbers are
provisional**, carried over from the base services; Track G §14.3 says the
ceiling is measured against real restart behaviour, and that waits for a real
board. `ConditionPathExists=/var/lib/deltos/identity/identity.sqlite`, as for
every box unit: a box nobody has set up starts nothing.

## 4. The Compose file a box accepts

A box reads the bundle's `compose.yaml` and refuses anything outside this
list by name, at install, before anything is unpacked into place. Unknown
keys are refused, as in the manifest.

| Accepted (per service) | How the box uses it |
|---|---|
| `image` | Must name an image **in the bundle** (§5); never pulled |
| `command`, `entrypoint`, `working_dir`, `user` | Passed through |
| `environment` | Passed through; the box adds `DELTOS_HOST` (the add-on's address) |
| `ports` | Container port only. The box chooses the loopback port (§6); a host address or port in the file is refused |
| `volumes` | Named volumes only, each a folder under `/var/lib/deltos/apps/<id>/data/`; a host path is refused |
| `tmpfs` | Passed through (the root is read-only) |
| `healthcheck` | Required for every service. It becomes `--health-cmd` and friends |
| `depends_on` | Becomes the units' `After=` and `Requires=` |
| `mem_limit`, `pids_limit` | Kept if lower than the box's own limit (§7) |

Refused, with the reason in the refusal: `build` (a box builds nothing),
`privileged`, `cap_add`, `devices` (declared in the manifest instead, and
only those it lists), `network_mode`, `pid`, `ipc`, `userns_mode`,
`security_opt`, `sysctls`, `extra_hosts`, `dns`, `secrets` and `configs`
naming host files, `restart` (systemd owns restarts), and any `x-` key the
box does not know.

## 5. Images travel in the bundle

**[Amends Track G §5's provenance gap, for add-ons.]** A bundle carries each
image as an OCI archive (`images/<service>.oci.tar`). The bundle's one
signature, checked against the add-on key before anything is unpacked
(`docs/shelld.md` §4), covers the image bytes. shelld loads each archive with
`podman load` and tags it `localhost/deltos/<id>/<service>:<version>`. A box
never pulls from a registry, so a box with no internet installs exactly as
one with internet, and nothing runs that the project did not sign. The
images of the running version and the one before are kept (Track G §2: the
last two); older ones are removed with their version.

## 6. Addresses and ports

- Each add-on gets one podman network, `deltos-<id>`, so its services reach
  each other by service name and no other add-on's.
- **No internet unless declared.** Unless the manifest's `[run]` says
  `internet = true` (with a reason shown to the admin before install), the
  box's firewall drops everything forwarded from that network except replies
  to `deltd`. (A podman `--internal` network would also cut it off, but
  cannot publish the loopback port `deltd` forwards to; checked when built
  in stage 34.) **[New manifest field, schema 1, optional,
  default false.]**
- Each service that publishes a port gets a loopback port from
  **127.0.0.1:30000 to 30999** (decided here; outside every port the base
  uses), allocated by shelld at install, kept in the add-on register with
  the add-on, released when it is removed.

## 7. The box's own limits on every container

`--memory` is the manifest's `peak_ram_bytes` if declared, else twice its
`min_ram_bytes`, so one add-on cannot take the memory the base services need.
`--pids-limit` is 256 unless the file asks for less. **Both provisional**:
the factor of two is a guard, not a measurement, and is revisited when the
first add-ons are measured.

## 8. Reaching an add-on: `deltd` is the proxy

**[Amends Track G §3, "Caddy", for the box's own ingress.]** `deltd` already
answers HTTPS for `*.deltos.lan` with the box's certificate, already knows
every session, and already asks `identityd` for permissions. It now also
answers each installed add-on's `[reach] host`: it checks the person (§9),
then forwards the request to the add-on's loopback port, streaming both
ways, WebSocket included.

Reasons: no second program holding the `*.deltos.lan` key; no second TLS
stack and its memory on a 2 GB box; the permission check is the box's own,
not a forward-auth call out and back; and `deltd` is already watched,
measured and backed up. What `deltd` does not do: it never proxies the pack
zone, never forwards to anything but a registered add-on's loopback port,
and never forwards a request it has not checked. Track G §3's fleet cache
(a caching proxy for other boxes' downloads) is a different job and may
still use Caddy when it is built.

Headers: `deltd` removes every incoming `X-DeltOS-*` header, then adds
`X-DeltOS-Profile` (the profile id), `X-DeltOS-Name` (display name),
`X-DeltOS-Permissions` (the add-on's own permissions the person holds) and
`X-DeltOS-Secure` (`1` over HTTPS with a secure session), plus the usual
`X-Forwarded-For`, `X-Forwarded-Proto` and `X-Forwarded-Host`. An add-on
with `sign_in.method = "forward_auth"` trusts these and nothing else; it
listens only on loopback, so only `deltd` can send them.

## 9. Signing in to an add-on: a one-time code from the WebOS

**[Answers contract §13.2 "How service surfaces under `deltos.lan` sign
people in"; Track G owns it, decided here under delegation.]** The WebOS
cookie stays host-only on `home.deltos.lan` (contract §8). To open an
add-on:

1. The WebOS asks `POST /api/v1/apps/{id}/open`. `deltd` checks the session
   holds the add-on's `[reach] requires` (and is secure if `secure_only`),
   and answers a one-time code: 32 random bytes, valid **60 seconds**, used
   once, bound to that session and that add-on's host.
2. The WebOS opens `https://<host>.deltos.lan/.deltos/enter?code=...`
   (`http` for a plain session, if the add-on is not `secure_only`).
3. `deltd` redeems the code and sets a cookie on that host only
   (`__Host-deltos-app` over HTTPS, `deltos-app` over HTTP; `HttpOnly`,
   `SameSite=Lax`, no `Domain`), whose value maps in `deltd`'s memory to the
   WebOS session. It then redirects to the add-on's start page.
4. Every request after that is checked against the live WebOS session: when
   the person signs out, is removed, or loses the permission, the add-on's
   door closes on the next request. Permissions are cached for at most
   **30 seconds** per session and add-on.

The code never names the person and is useless after one minute or one use.
A request with no valid cookie gets a small page saying to open the add-on
from DeltOS, with a link home; it is never forwarded.

## 10. The actions, in shelld

The add-on actions already on shelld's closed list (`base-addons-admin.md`
§7) gain their running half: `install_addon` now also writes the units,
loads the images and allocates ports; `set_addon_running` (already on the
list: `service.restart`, no password again) starts and stops its units;
`remove_addon` stops them, removes units, images, network and ports, and
keeps or deletes the data as the admin chose; `update_addon` /
`roll_back_addon` switch the units to the other kept version and go back on
their own if the new one never passes its health check (Track G §14.3
property 3). The `services` listing includes each add-on's services, in the
same words as the base ones, so Health and services, the Overview's
"Needs you", the top-bar mark and `deltos-healthd` all see them with no
change.

## 11. The platform add-on

`platform` stays an add-on (`crates/deltos-apps/addons/platform.toml`): it is
the `podman` package and its configuration, installed by the first add-on
that needs it, and never on a Kiosk box. Its manifest's floor (contract §6's
provisional 768 MiB / 8 GiB, written for a Docker engine and Caddy) is
**replaced by a measurement** on the emulated ARM64 box (stage 36, §16):
8 MiB and 51,416 KiB, still `evidence = "provisional"` because the box was
emulated, the same as the base services' figures; `measured` waits for a real
board.
Its `run` changes from a `deltos-platform.service` daemon to `form =
"systemd"` with no daemon of its own (there is none to run).

## 12. Build order

| Stage | What |
|---|---|
| 33 | This design (no code) |
| 34 | The Compose subset check and unit writer in `deltos-apps`; shelld's install loads images and writes units; `set_addon_running`; a test add-on built for the check (a tiny HTTP server image made in the test); the VM recipe installs Podman and runs it, healed when frozen |
| 35 | `deltd` as the proxy and the one-time code; the WebOS launcher opens add-ons; browser check through the proxy |
| 36 | Update and roll back with the health-check rollback; remove with or without data; the platform's floor measured |
| later | The first real add-ons (media hub, email), each measured; the add-on key (none exists, so a real box still refuses every add-on until one is made) |

## 13. Still open, not decided here

| Open | Owner |
|---|---|
| The consecutive-failure ceiling and backoff, measured on real hardware | Track G §14.3; provisional values in §3 |
| The add-on key, and how a box trusts an add-on not signed by the project | Commander (key), contract §13.2 (Q2) |
| Which devices an add-on may be given, and how (`devices` in the manifest) | `removable_storage` answered, read-only folders only (stage 41, `docs/media-hub.md` §4a); the rest (GPU, audio, serial) when an add-on needs one |
| GPU access for add-ons (`gpu = "required"`) | contract §13.2 "which accelerators" |
| Add-ons on a box without `userns` support in its kernel | refused at the fit check; measured when a real board is tested |

## 14. As built: stage 34 (2026-12-08)

What stage 34 built, and the small choices made while building it
(decided under delegation, each the recommended one):

- **`deltos-apps::compose`** checks the Compose file against §4 (unknown
  keys refused by name, an image the bundle does not carry refused, a
  `healthcheck` required on every service, `depends_on` cycles refused) and
  writes the unit of §3 for each service. A volume is mounted with `:U`
  rather than `:Z`: Ubuntu runs AppArmor, not SELinux, and `:U` gives the
  folder to the container's own user range, so an add-on writes its own
  files and nobody else's.
- **shelld** runs the add-on through one small seam (`runtime::Runtime`):
  `Podman` on a box (`podman load`, `podman tag`, `podman network create`,
  `systemctl`), `Recorded` in the tests and the browser rig, which have no
  containers. An install checks the Compose file before the fit check,
  then after registering loads the images, makes the network, takes the
  first free port from 30000, writes the units and the firewall, and starts
  the units, waiting for each to pass its first health check. If any of
  that fails, a new install is undone completely and an update goes back
  to the version that was running. `roll_back_addon` writes and starts the
  kept version's units; `remove_addon` stops them and removes units,
  images, network and firewall rule.
- **The firewall** is its own unit, `deltos-addons-firewall.service`
  (`nft -f /etc/deltos/addons.nft`, table `inet deltos_addons`), which
  every add-on unit needs. Each add-on network's bridge is named
  `dla` + 8 hex digits of its id (an interface name holds 15 bytes at
  most), so the rule names the bridge, not an address range podman chose.
- **Container user ranges**: `install.sh` sets aside
  `containers:2147483647:2147483648` in `/etc/subuid` and `/etc/subgid`,
  far above any person's or service's id, for `--userns=auto`.
- **shelld's own sandbox** gains `AF_NETLINK` (podman reads the interfaces
  when it makes a network); it still has no network of its own, and the
  containers run under systemd, not under shelld.
- **Health and services** lists each add-on service as `<id>/<service>`,
  titled with the add-on's name, from the same systemd facts as the base
  services.
- **Ubuntu 24.04's AppArmor and Podman.** Ubuntu gives `podman` and
  `crun` AppArmor profiles of their own that only name them, and Podman's
  container profile accepts signals only from unconfined processes, so on
  24.04 no container can be stopped, killed or healed at all
  ([Launchpad 2040483](https://bugs.launchpad.net/bugs/2040483), unfixed in
  24.04's packages; found on the emulated box). `install.sh` turns those two
  naming profiles off (`/etc/apparmor.d/disable/`), so the runtime runs
  unconfined as on every other distribution, and every container keeps
  Podman's own confinement. A profile of the box's own for the containers
  was tried and dropped: Podman's health checks then ran under `crun`'s
  label and were refused the network.
- **Podman's own services are masked**: its API socket (a root door the box
  does not use), its registry auto-update and its restart-policy service.
- **Podman ships in the system image** with the base packages (Ubuntu 24.04's
  `podman` 4.9 and what it needs). Nothing of it runs until an add-on is
  installed: there is no daemon. The `platform` add-on stays the draft
  manifest of §11 until stage 36 measures it.
- **The emulated ARM64 box** (`system/tests/vm`) installs the platform and a
  test add-on whose one image is the box's own busybox serving a page
  (`crates/deltos-shelld/examples/vm_test_addon.rs`), and checks that it
  serves on 127.0.0.1:30000 only, runs as an unprivileged user with no
  capabilities inside its memory guard, cannot reach past the box, is
  killed and started again when frozen, stops and starts from
  `set_addon_running`, and is removed with nothing left behind.
- **Stopping promptly.** Every container runs with `--init` (Podman's
  `catatonit` as process 1), so SIGTERM reaches the server and a stop takes
  a second, not the full timeout; the unit counts exit status 143 (stopped
  by SIGTERM) as success and shelld clears a stopped unit's failed state,
  so a stop the admin asked for is never shown as a failure.
- **The platform add-on** runs nothing of its own: its `run` and health
  target are `deltos-addons-firewall.service`, which installing it loads.

## 15. As built: stage 35 (2026-12-08)

- **The routes file.** shelld writes `/etc/deltos/addon-routes.json`
  (`0644`, nothing secret: names, ports, permission names;
  `deltos_apps::routes`) every time its register changes, and once when it
  starts: for each installed add-on with a `[reach] host`, its name, the
  loopback port of its front service, its `requires`, `secure_only`, the
  permissions it defines, its sign-in method and whether the admin has it
  running. The front service is the one publishing the first TCP port in
  the manifest's `run.listens`; an install whose Compose file has no such
  service is refused. `deltd` reads the file (`--addon-routes`), looking
  again every two seconds and reading it only when it changed.
- **deltd as the proxy** (`crates/deltlib/src/addonproxy.rs`), as §8 and §9
  say, with these choices made while building it:
  - `GET /api/v1/launcher` lists the add-ons this person may open here
    (running, every `requires` held, HTTPS with a secure session for a
    `secure_only` one); `POST /api/v1/apps/{id}/open` (the WebOS's origin
    and anti-forgery token, like every write) answers
    `{ url, expires_in: 60 }`. The address keeps the port the WebOS was
    reached on, so a box on a non-standard port works too.
  - The door cookie is `__Host-deltos-app` over HTTPS and `deltos-app`
    over HTTP, `HttpOnly`, `SameSite=Lax`, no `Domain`, a session cookie.
    Doors live in memory only (at most 50,000; a full table drops its
    oldest half): when `deltd` restarts, people open their add-ons from
    DeltOS again. A door whose session has ended is forgotten for good.
  - The live check rides on `deltd`'s session cache (5 seconds, emptied on
    every sign-in and sign-out), tighter than §9's 30 seconds.
  - `X-DeltOS-Name` is the person's name in UTF-8, percent-encoded, since a
    header holds ASCII; `X-DeltOS-Permissions` is comma-separated.
  - The box's door cookie is taken out of the `Cookie` header before
    forwarding, and a `Set-Cookie` from the add-on naming it is dropped.
    Hop-by-hop headers go both ways; a WebSocket upgrade passes through.
    Bodies stream both ways with no size limit of the box's; an add-on has
    5 seconds to accept the connection and 60 to begin its answer.
  - The box's own small pages on an add-on's host: "Open this add-on from
    DeltOS" (403, no door), "switched off" (503), "not answering" (502),
    each with a link home. `/.deltos/` is the box's and never forwarded.
- **The add-on's permissions** go to `identityd` (`set_app_permissions`,
  `docs/identityd.md` §5.6): shelld sends every installed add-on's
  `defines` after each add-on action and when it starts; a new one goes
  into the built-in bundles its `seed_bundles` names, once, and leaves every
  bundle when its add-on is removed. The role editor composes roles from
  them. The routes file lists which are secure-only, and `deltd` names
  those to the add-on only over HTTPS with a secure session.
- **Restart and log** in Health and services take an add-on's service by
  the name the listing gives it, `<id>/<service>` (`restart_service`,
  `service_log`), only for a unit shelld wrote.
- **The WebOS** lists the add-ons from `GET /launcher` under "Add-ons" in
  the launcher, the home screen's apps and search everything. One opens in
  a **new browser tab** (decided under delegation: an add-on is a whole
  site of its own and may refuse to be framed); the tab is opened at the
  tap and sent on when the code arrives, so a popup blocker does not stop
  it, and if one does a message offers the address.
- **Checked** in `crates/deltlib/tests/addons.rs` (codes, doors, headers,
  streaming, WebSocket, sign-out, permission taken away, switched off,
  not answering), in the browser (`tests/webos-e2e`, a stand-in add-on:
  a student opens one over HTTP and is named to it, an admin opens a
  `secure_only` one over HTTPS, signing out shuts the door), and on the
  emulated ARM64 box with the real Podman add-on reached at
  `https://vmweb.deltos.lan/` through a one-time code.

## 16. As built: stage 36 (2026-12-09), the platform measured

- **The floor, measured** on the emulated 2 GB aarch64 box in the VM recipe
  (334/334), replacing contract §6's 768 MiB / 8 GiB:

  | What | Measured |
  |---|---|
  | The platform's packages installed (`podman`, `crun`, `conmon`, `catatonit`, `netavark`, `aardvark-dns` and their libraries) | 51,416 KiB |
  | Running between add-ons | nothing: its one unit, the add-on firewall, is a oneshot |
  | Beside each running add-on's own server: `conmon` / `catatonit` resident | 2,156 kB / 508 kB |
  | The busybox test add-on's whole unit (`MemoryCurrent`: server, `conmon`, `catatonit`, page cache) | 8,056,832 B |
  | Its image in container storage | 4,156 KiB |
  | Installing it (image loaded, unit written, started healthy), under emulation | 149 s |

  `platform.toml` now says 8 MiB and 52,649,984 bytes, `evidence =
  "provisional"` (an emulated box, like the base services' figures) until a
  real board is measured. An add-on's own floor should allow about 3 MiB
  for `conmon` and `catatonit` per service, on top of its server.
- **Opening an add-on from Box settings.** The Add-ons list shows each
  add-on's address (`host` in shelld's `addons` listing) and an Open button
  when the admin may open it now (the same launcher check as §15).
- **Checked on the emulated box:** an add-on's permission joins `/roles`
  (seeded into `teacher`, as `vm_test_addon`'s manifest asks) and leaves
  every role when the add-on is removed.

## 17. As built: stage 37 (2026-12-09), updating and going back

- **Box settings' Add-ons page** (`js/apps/admin.js`):
  - Lists only add-ons. The `addons` listing carries the base services too
    (each has a manifest, `kind = "base"`), and the page had been showing
    them with Start and Remove; Health and services is where they belong.
  - A bundle on a drive is offered by the id and version its file name
    says (shelld's `addon_sources` listing gained `id` and `version`,
    `docs/shelld.md` §4): **Install** when the box does not have it,
    **Update** when it is newer than the one installed, "Installed" or
    "Older than the one installed" otherwise. Before, an install from the
    page sent no id or version and was always refused.
  - When the fit check **cannot tell** (an open floor anywhere, which is
    every box today), the page says so in plain words ("Install VM web
    anyway?") and, if the admin accepts, sends the request again with
    `accept_unmeasured`, which asks for the password. Before, the admin
    saw only "Please enter your password again" with nothing to type it
    into.
  - **Go back** names the version it goes back to and asks first.
- **`roll_back_addon` is a job** now, like install and update: it starts
  the kept version and waits for its health check, which took over two
  minutes on the emulated box, longer than `deltd`'s 90 s wait for an
  answer from shelld.
- **Checked on the emulated box** (VM recipe): an update to 0.2.0 serves
  the new page, also through the door already open; an update whose server
  never passes its health check (`vmweb` 0.3.0 listens where its check
  does not look) fails, and 0.2.0 serves again with nothing of 0.3.0 left;
  going back to 0.1.0 serves it; removing it while keeping its data keeps
  `/var/lib/deltos/apps/vmweb/`.
- **Browser check** (`tests/webos-e2e`): the rig now runs shelld with a
  stand-in `podman`, a throwaway add-on key and the VM's three signed test
  bundles on its stick: install the platform and the add-on (asked
  plainly, then the password), update, go back, remove.
- **Seen once, not yet fixed (2026-12-18):** on a very slow emulated box an
  update restarted the add-on's unit while `podman run` was still creating
  the old version's container (88 s). systemd's stop timed out, `conmon` was
  killed, and something left behind kept the add-on's loopback port, so the
  new version and every later add-on on that port failed with "address
  already in use" until the box restarted. The next run passed. The fix to
  look at: the unit's start should clear a port left held by a container
  podman no longer lists (or the add-on's units use `--cgroups=split` so the
  container dies with its unit). Recorded rather than guessed at, because
  it needs the slow box to show it again (`docs/mail.md` §11).

## 18. As built: stage 46 (2026-12-11), key paths and app keys

An add-on may name **key paths** (`reach.key_paths`) that a program other
than a browser (an e-reader app reading Books' OPDS feed) reaches with an
**app key** instead of the door cookie. A person makes, lists and ends their
keys on the add-on's own host at `/.deltos/keys` (the box's own path, never
forwarded); `deltd` keeps only their hashes in its personal data and, on
every request on a key path, checks the key, asks `identityd` what its
person may do now (`access`), checks `requires`, and forwards as for the
door, never as a secure session and without the key. `docs/books.md` §9.

## 19. As built: stage 50 (2026-12-18), the people, the class and the bell

Three things the platform gives any add-on that asks in its manifest, built
for Messages (`docs/messages.md` §2) and changing no core code for the next
one (contract §15.2):

- **The directory** (`sign_in.directory = true`): `deltd` asks `identityd`'s
  new `directory` call (everyone but Guest, as `access` gives them) and sends
  each running add-on that asked for it the people who hold everything its
  `reach.requires` names, each with profile id, name, class and only the
  add-on's own plain permissions they hold, sorted by profile id:
  `PUT /.deltos/directory` on its loopback port. Every 30 s `deltd` asks
  `GET /.deltos/directory` for the SHA-256 of the bytes it last took in and
  sends the list again only when that differs, so a change and a restarted
  add-on are both caught within 30 s (`crates/deltlib/src/addonbridge.rs`).
  A browser never reaches these paths (§18).
- **`X-DeltOS-Class`** beside the other headers: the person's class or
  group, percent-encoded as UTF-8, empty when none.
- **Notifications** (`participates.notifications = true`):
  `GET /api/v1/notifications` on the WebOS asks every running add-on that
  takes part, which the person may open, `GET /.deltos/notifications` with
  that person's headers, all at once, waiting at most 2 s for each (one that
  does not answer is left out). An answer is kept to its shape: a count, at
  most five items, each title and body cut to 200 characters with no control
  characters, `open` only a path on the add-on's own host (anything else
  becomes `/`). Guest gets an empty list. The routes file carries
  `directory` and `notifications` for each add-on (`deltos-apps::routes`).

Email (`docs/mail.md`, stage 52) is the second add-on to use all three,
with a manifest alone: no change to `deltd`, `identityd` or shelld.
