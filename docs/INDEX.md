# DeltOS Design Documents

Authoritative design documents for the DeltOS / WAX project. **Markdown is canonical**
— these files are the source of truth an implementer reads. Word/PDF renderings exist
for human reading only and are generated from the same source; if they ever disagree
with these files, these files win.

Read `cross-track-contract.md` before any other document.

## Reading order for an implementation task

1. **`cross-track-contract.md`** — Normative values for every vocabulary more than one
   track consumes: hardware tiers and their floors, deployment profiles and their
   mapping, role strings, the progress-event schema, service/install state enums,
   origin and hostname patterns, filesystem paths, language/version/license formats.
   **Where this and a track document disagree, this document wins.** A track document
   restating one of these values is descriptive, not binding.
2. The track document you are implementing (below).
3. `implementability-sweep.md` — the known-defect register. Check whether your track
   has open findings before you start. The Contract’s §13 is **the enumerated list of blocking decisions with their answers**; §13.2 is the short list of what is still genuinely open.

## The documents

| File | Owns |
|---|---|
| `cross-track-contract.md` | Every shared vocabulary. Read first. |
| `track-and-phase-plan-v2.md` | The component inventory, deployment profiles, phase sequencing. **The inventory is stated by enumeration, never by a fixed total** — an earlier entry here read "A1–H10", which the catalogue has since outgrown. |
| `track-a-refinement.md` | The .wax container format, storage engine, signing. §15–§18 are implementation resolutions from real build passes. |
| `track-b-refinement.md` | Content & interop: ZIM conversion, crawling, manifests, catalog. §20 holds the zim2wax blockers. |
| `track-c-refinement.md` | The shell: launcher, privilege split, search, profiles, sandboxing, accessibility. |
| `track-d-refinement.md` | Search & intelligence: FTS, vectors, local LLM, RAG. |
| `track-e-refinement.md` | Hardware, OS, networking, updates, radio. |
| `track-f-refinement.md` | Admin, identity, roles, install pipeline, fleet. |
| `track-g-refinement.md` | Orchestration, reverse proxy, platform services. |
| `track-h-refinement.md` | The application catalog and its third-party services. |
| `privilege-boundary.md` | Who may change the box: sessions, the checks between a browser and `deltos-shelld`, the closed action list. Contract §13 decision 2. |
| `deltd-api-v1.md` | The `deltd` API v1 and how pack content is served. Companion to `privilege-boundary.md`. |
| `box-network-plan.md` | Why the box answers its own DNS and runs DHCP on its hotspot, what it tracks about names and addresses, and how phones' "no internet" checks are handled. Proposes values for contract §8/§10 and Track E §14; binds nothing until those adopt them. |
| `addon-platform.md` | How a box runs add-ons and people reach them (G1 + G2), design 2026-12-08: Podman under systemd (no Docker engine), a strict Compose subset, images inside the signed bundle, `deltd` as the proxy, and a one-time code to sign in to an add-on. Amends Track G §2/§3, answers contract §13.2's service sign-in. |
| `media-hub.md` | Video and music (H2), the first real add-on: DeltOS's own Rust app (`crates/deltos-media`) playing the box's videos and music in the browser's own player, no transcoding on the box; folders from drives; each person's place; the curator hides files. 2026-12-10, replacing the Jellyfin design. |
| `books.md` | Books (H11), DeltOS's own add-on (`crates/deltos-books`): e-books read safely in the browser, PDFs, audiobooks, places kept, teacher hides; folder kinds per add-on; the OPDS plan. 2026-12-11. |
| `wiki.md` | Wiki (H6), DeltOS's own add-on (`crates/deltos-wiki`): pages a class writes together, every version kept, edits never lost, search, teacher locks. 2026-12-11. |
| `box-health.md` | The box's health kept over time: `deltos-healthd` (F5) reads the box every minute, keeps two days of minutes and ninety of hours and every service restart, for Box settings. Built in `crates/deltos-health`. |
| `box-radio-and-boot.md` | The box's own Wi-Fi hotspot (E3) and what starts at boot, in what order, as which user with which powers. Built in `crates/deltos-net` and `system/`. |
| `box-certificates.md` | The box's own certificate authority: what it makes (one name-constrained CA, two server certificates), lifetimes and renewal, the clock floor, how a teacher's device trusts the box once, and how Track G's proxy reuses the root later. Built in `crates/deltos-tls`. |
| `box-backup.md` | F10 backup and restore of the box's own state: what is in a backup and why (packs listed, not copied), the passphrase lock (age), the staged review and the swap, and how the same certificate stamp comes back. Built in `crates/deltos-backup`. |
| `identityd.md` | The box's sign-in service: how people, sessions, sign-in cards, remembered devices and re-confirmation tickets are stored, the local socket `deltd` uses, and the session lengths and other values it runs on. Built in `crates/deltos-identity`. |
| `shelld.md` | The box's key holder, `deltos-shelld`: how it runs (root, one socket only `deltd` may open, no network), its calls, the closed list as built, the add-on install pipeline (copy, verify, unpack safely, fit check, place, register), pack installs (an unprivileged helper reads the pack, shelld checks the signature over the bytes itself, older editions refused, rollback in place), the action log, and what waits and why. Built in `crates/deltos-shelld`. |
| `box-capability.md` | How the box measures itself and writes its capability record (contract §9): each field's measurement (RAM rounded to the size sold, the whole drive, render-node GPU, radio, clock, `os_ram_bytes` before any service), setup once with the chosen profile, again at every boot. Built as `deltos-capability` in `crates/deltos-apps`. |
| `e2e-check-2026-11-29.md` | End-to-end check of the box services on the emulated ARM64 box with three real packs: sign-in, personal data, Classroom and progress, export, admin from the WebOS, across a `deltd` restart and a backup-and-restore. VM recipe 228/228; one converter defect fixed (EPUB 3 licence); findings recorded. |
| `converter-app.md` | The converter app (Wax Service Shell for the desktop): capture a website or convert a file into a pack, watch it live, preview it through the box's own pack serving, keep it ready for DeltOS. Screens, the decisions made, the stages and what stays open. Built in `crates/wss-desktop` and `crates/wss-desktop-app`. |
| `webos.md` | The DeltOS WebOS, the screen the box serves every device: how `deltd` serves its files (versioned, cached, gzipped, strict CSP), sign-in in the browser, what each stage holds, what the first visit costs, the choices made and what stays open. Built in `crates/deltlib/webos/`. |
| `base-addons-admin.md` | Base DeltOS versus add-ons, the app manifest's wire format (contract §15) and how a box checks an add-on fits, the capacity of the fed WebOS (what runs out first, measured so far and still to measure), and the Admin Dashboard's design. Built in `crates/deltos-apps`, `system/apps/`. |
| `design-language.md` | Visual and interaction system for the shell. |
| `implementability-sweep.md` | The known-defect register from the audit — a record of what was found, **not a to-do list**. Several of its Critical findings are already fixed in the Contract; check there before citing one as open. |
| `baseline.md` | Measured figures every later session compares against, and the prerequisites. Transcribed into the repo so nothing depends on a document outside it. |
| `adr/` | Architecture decision records. One file per decision, with the options, the measured trade-offs and why. **ADR-0001** settles the text-compression codec; **ADR-0003** the zstd level, dictionary size, media policy and the 8 MiB window bound. |
| *a handoff PDF, if filed here* | **Reference only. Below every document above in precedence**, including this index. It records history; it decides nothing. |

## Ground rules for implementing from these

- **Never invent a value that belongs in the Contract.** If you need a tier floor, a
  role name, an enum member, a path or an identifier format and it is not in
  `cross-track-contract.md`, that is a defect report against the Contract — not a
  decision to make quietly. Stop and say so.
- **Stopping is correct.** Three earlier build passes were halted by missing
  specifications, and every one of those halts was the right call. A build that
  proceeds on an invented assumption costs more than one that stops.
- The Contract is new and has not been through a full implementation pass. Defects in
  it are expected; report them against it rather than working around them.

## Provenance

These files come from **upstream** — they are installed into this repo, not
authored in it. Do not edit them here: a correction belongs in the upstream
source, which is what review sign-off applies to, and the next install
overwrites local changes. The retired `.docx`-extraction pipeline that once
produced `track-a-refinement.md` is gone; markdown is now the canonical form
end to end.

## Relationship to `SPEC.md`

`SPEC.md` (repo root) is the byte-exact **implementation contract** for WAX
format v0.9. `track-a-refinement.md` is the **design rationale** behind it.
Where the Refinement doc is silent or self-contradictory, its own §15–§18
record how each ambiguity was resolved, and `SPEC.md` carries the resolution.
Where `SPEC.md` and `cross-track-contract.md` disagree, the Contract wins and
`SPEC.md` is the defect.
