# Add-on bundles

Tools that make the signed bundles a box installs add-ons from
(`docs/addon-platform.md` §5). Run them on the machine that builds bundles,
never on a box: a box pulls nothing and runs only what the add-on key signed.

| File | What |
|---|---|
| `fetch-image.py` | One architecture of a public image, by its index digest, every blob checked against its digest, into an OCI archive. `--resolve REPO:TAG` prints a tag's digest, for pinning. Kept for an add-on we decide not to build ourselves; no bundle uses it now. |
| `static-image.py` | A `FROM scratch` image of one static program (the program as `Cmd`, so a Compose `command` replaces it). |
| `make-bundle.py` | A folder packed as a bundle: plain files and folders, fixed times and owners, so the same folder makes the same bytes. |
| `media-hub/` | Video and music (`docs/media-hub.md`), DeltOS's own app: `build.sh ARCH OUTDIR`, its Compose file and its icon. |
| `books/` | Books (`docs/books.md`), DeltOS's own app: `build.sh ARCH OUTDIR`, its Compose file and its icon. |
| `wiki/` | Wiki (`docs/wiki.md`), DeltOS's own app: `build.sh ARCH OUTDIR`, its Compose file and its icon. |

Signing: `minisign -S -m OUT.deltos-addon` with the add-on key. No such key
exists yet, so a real box installs no add-on (`docs/addon-platform.md` §13);
the emulated box signs with a throwaway key it makes itself
(`vm_test_addon --sign`).
