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
  --volume /var/lib/deltos/apps/<id>/data/<volume>:<path>:Z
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
**replaced by a measurement** on the emulated ARM64 box once it runs, and
recorded with `evidence = "measured"` only when taken on the minimum spec.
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
| Which devices an add-on may be given, and how (`devices` in the manifest) | Track G, when the first add-on needs one |
| GPU access for add-ons (`gpu = "required"`) | contract §13.2 "which accelerators" |
| Add-ons on a box without `userns` support in its kernel | refused at the fit check; measured when a real board is tested |
