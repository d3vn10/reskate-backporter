# Memory

## Me
Devan (GitHub: d3vn10). Builds reskate-backporter, a Rust tool that backports cosmetics from other *skate.* installs into ReSkate.

## Project
Rust CLI + helper bins. Target: *skate.* / ReSkate, profile Skate, game version 625200, Oodle V9 via external `oo2core_9_win64.dll`. Do not assume it works for other Frostbite games.
Docs: `README.md` and `discovery/` (13 numbered notes; index in `discovery/README.md`).

## Commands
| Command | Purpose |
|---------|---------|
| `index <Data> <oodle.dll> <cache.bin>` | Build reusable asset-index cache per install |
| `compare <src> <reskate> <oodle.dll> <out> <src_ebx> <donor_ebx>` | Trace source cosmetic vs ReSkate donor, write graphs, reports, `.fbproject` |
| `inspect-bundlereftable <src> <reskate> <oodle.dll> <out>` | Dump `cas_main_bundlereftable` for parser debugging |
| `catalog-export <Data\|cache.bin> <oodle.dll> <out> [opts]` | Export every item (all fields, AssetPaths, reached meshes/textures) as JSON/TXT/CSV; `--help` for filters, `--baseline` marks new items (doc 12) |
| `src/bin/texture-export.rs` | Export textures to PNG by name/prefix/names file, by id (`--rid`, `--guid`, `--chunk`), or in bulk (`--thumbnails`); `--baseline` = only new vs an earlier build, `--list` = inventory only; resumable (doc 12) |
| `src/bin/fbproject-to-fbmod.rs` | Convert backporter FBPROJECT to FBMOD (parity with Studio) |
| `src/bin/compare-fbmods.rs` | Byte compare, then parsed compare, of two FBMODs |
| `src/bin/material-keys.rs` | Check newer-build MeshSet material keys against ReSkate's program lookup/depot/texture sets |
| `src/bin/project-check.rs` | Check a project's EBX type descriptors against ReSkate's (flags newer-build schema) |
| `src/bin/mod-layout.rs` | List what installed mod folders add per bundle (`EXTRACT_RES=name` dumps a resource) |
| `src/bin/cosmetic-export.rs` | Export cosmetics' LOD0 meshes as GLB, one or in bulk (`--names` list/JSON incl. site cosmetics.json, `--prefix`), base colour texture embedded, `--static` (no skin) for the web, resumable; no appearance compositing (doc 12) |
| `src/bin/meshset-dump.rs` | Dump MeshSet LODs/sections/decls of a project or a ReSkate mesh |
| `src/bin/bundle-list.rs` | List every entry of the bundles whose name contains a substring |
| `src/bin/ebx-dump.rs` | Print an EBX document's instances and fields by exact name |
| `src/bin/build-diff.rs` | Compare assets two installs share by name (EBX identical/values/schema, rid and chunk differences); `DIFF_TYPES=A,B` for field diffs |

`<src>`/`<reskate>` accept a Data folder or an `index` cache. Caches are never auto-refreshed; rebuild after install changes.

`texture-export <Data> <oodle.dll> <out dir> [--name N] [--names FILE] [--prefix P] [--contains S] [--thumbnails] [--rid ID] [--guid GUID] [--chunk GUID] [--baseline FILE] [--list] [--min-dim N] [--max-dim N] [--overwrite]`; at least one selector is required. Its output feeds the site repo's image pipeline (d3vn10/skate-cosmetics-catalog); `catalog-export` JSON feeds its `import_game_catalog.py`.

## Build and test
- Needs a recent stable rustc (edition 2024, so 1.85 or newer). Crates come from crates.io (`primase-*`, `frostbite-formats`).
- `cargo build --release`; run a helper with `cargo run --release --bin <name> -- <args>`.
- `cargo test` (unit tests live next to the code, e.g. arg parsing in `texture-export`).
- Needs the game's `oo2core_9_win64.dll` (Windows, supplied by the user, not in the repo). Game Data folders are large and local; do not commit them.
- Oodle decompression and in-game checks only work on the user's Windows machine, not the cloud sandbox.

## Terms
| Term | Meaning |
|------|---------|
| ReSkate | Target game/install; the full Data folder is the resolution target |
| Source | Newer/different *skate.* install the cosmetic comes from |
| Donor | One chosen ReSkate cosmetic used as a reference for structure and bundle placement; not the only place deps may exist |
| EBX / RES / chunk | Frostbite asset kinds: typed documents / resources (textures, MeshSets) / raw payload blocks |
| TOC / CAS | Table of contents / content-addressed storage archives |
| FBPROJECT | Editable ReSkate Studio project (`RSPROJT1` v2), written by the backporter |
| FBMOD | Compiled mod (Studio FBMOD v6); built by Studio from the FBPROJECT |
| H32 | 32-bit FNV1-style name hash (seed 5381, x33, XOR) Studio uses to find a chunk's owning EBX/RES asset |
| BundleRefTable | `cas_main_bundlereftable`; appearance presets are merged into it |
| Item collection | Fixed target `items/_seasons/0.32.0/ownables/0.32.0_itemcollection` |
| Primase / Frosty | Reference code and crates for Frostbite formats |

## Principles
- Keep source and ReSkate indexes separate; IDs are installation-scoped.
- Exact path/GUID/resource ID/chunk GUID only. No fuzzy, basename, or content search for replacements.
- Matching name does not mean equivalent. Unverified equivalence gets flagged, not assumed.
- Do not delete a source dependency until all its uses are redirected.
- Preserve metadata you don't understand. Refuse narrowing conversions that don't fit.
- A parser round-trip is not proof of in-game behavior.
- Label claims in discovery notes: Confirmed in source / Observed in a test / Working interpretation / Open.
- When changing a reader or writer, update the matching discovery note (field, source function, proving sample, uncertainty).

## Current state (as of 2026-11-29)
- `fbproject-to-fbmod` is byte-identical to Studio for the pink (`out/fb-refs/`), blue_trim and krooked (`out/*.studio.fbmod`) references; header category/description/link are always written empty like Studio. Chunk rule: project bundles -> common bundle list; superbundle `win32/items` -> added bundle constant `0x1C3E4BDD` (name unknown, hard-coded; other superbundles error).
- Bundle names hash with XOR djb2 (lowercase), not primase's `bundle_hash`.
- Shader reference FBMOD is stale vs its FBPROJECT; not usable for parity.
- `compare` now traces MeshSet material keys to ShaderBlockDepots, gates carried meshes on ReSkate's global shader rows, and packages depot entries plus depot-only textures (`material_keys_report.txt`; doc 09, doc 15 part 5).
- Texture chunks are taken whole from the TOC chunk table when the manifest holds only a tail; this makes `reskate_cli compile-mod` accept the kader sneaker and krooked projects (Studio's own build of the old krooked project fails that check).
- In-game round 4 (computer-use, 2026-11-29): `krooked_v2` works (item, equip, render). `kader_v5` (new MeshSet) now loads, previews, equips and renders on the skater without a crash. Crash causes found: (1) AssetPath names a mesh by file name only, the bundle-ref table must register the full blueprint path (MeshSet name without `_mesh`); (2) the game reaches a mesh through three EBX that nothing references back from the MeshSet: ObjectBlueprint `<name>`, SkinnedMeshAsset `<name>_mesh`, MeshVariationDatabase `<name>_cas_main_bundlereftable/meshvariationdb_win32` (Studio adds the same trio, variation named `_variation_N`); `compare` now carries them by exact name. Open: the sneaker renders white while its thumbnail is black/purple (check colorway/textures). Mods are enabled in the launcher's Mod Manager; equip via Menu > E > Clothing, `-` searches; only the launcher starts the game (the official launcher exits after launch). Test files: `out/test-mods/kader_v5.fbmod`. See doc 14.
- Open: what hashes to `0x1C3E4BDD`, H32 collisions, chunk range/special flag, format-aware equivalence checks, in-game verification.
- Krooked texture chunk `06e547cf-2a16-a729-ea52-76cc2875e799` was absent from the ReSkate index earlier; recheck.

## Installs
- ReSkate: `G:\ReSkatePlus` (Data, Oodle DLL). Newer build (backport source): `G:\SteamLibrary\steamapps\common\Skate`. Studio: `D:\Applications\ReSkate Studio`.
- Cross-build facts (doc 15 part 4): EBX file GUIDs are stable by name; resource ids and chunk GUIDs are not; type schemas drift (renderbones, items, presets); thumbnails are re-cooked. Material keys: program rows are global (`delmargameconfiguration_win32_shaderstate_db`), depot entries are per cosmetic bundle; a new mesh is only safe if ReSkate's global DB has its keys (doc 15 part 5).

## Preferences
- Concise output style.
