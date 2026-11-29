# ReSkate Studio, its CLI, and other local references

Facts gathered by inspecting files on this machine (2026-11-29). Labels follow the README convention.

## Local locations

| What | Path |
|---|---|
| ReSkate Studio (closed source, native C++, not .NET) | `D:\Applications\ReSkate Studio\ReSkate Studio.exe` |
| Studio CLI | `D:\Applications\ReSkate Studio\reskate_cli.exe` |
| ReSkate game install used for tests | `G:\ReSkatePlus` (Data, `oo2core_9_win64.dll`, `mods/`) |
| ReSkate runtime source | `G:\ReSkatePlus-main` |
| Developer's Studio clone (does not build) | `C:\Users\devan\source\repos\studio-plus-one` (`docs/discovery/*.md`, `reskate-cli-commands.json`) |
| Reference Studio-built pairs | `out/fb-refs/` (pink), `out/dickies_tightcrop_blue_trim.*`, `out/own_topshirt_krooked_tshirtrelaxed_00001.fbproject` + `.studio.fbmod` |

## reskate_cli as a validation oracle

**Observed in a test:** `reskate_cli compile-mod <game-root> <staging-dir> <mod.fbmod>` accepts the converter's pink FBMOD and stages a Patch (`resources=12 bundles=2 tocs=1`, about 14 s). Staging must be an empty or Studio-owned folder outside the game folder. `fbmod-info` and `project-info` read our files without error.

This is evidence the file loads in Studio's own build step, stronger than a parser round-trip. It is still not proof of in-game behavior.

`compile-mod` rejects `.fbproject` input. The only known way to turn an FBPROJECT into an FBMOD is the Studio GUI, so Studio-built references must be produced by hand. Full command list: `studio-plus-one/docs/discovery/reskate-cli-commands.json` (groups: maps, mods, assets, media, cosmetics).

## Chunk bundle rule

See doc 11, "Resolved: chunk bundle fields". Summary: chunk project bundles go in the common bundle list; superbundle `win32/items` maps to the constant added bundle `0x1C3E4BDD`. No string hashing to that value was found in: the two Studio executables (ASCII and UTF-16 strings), every TOC in `G:\ReSkatePlus\Data`, the FBPROJECT strings, or a few hundred thousand constructed names. The literal bytes are also absent from the executables.

## Hash functions

- `frostbite_formats::djb2` is `h = h*33 ^ byte` from 5381 (XOR variant, not classic additive djb2). `primase_reskate::quickdrop::bundle_hash` lowercases and calls it. `G:\ReSkatePlus-main\Extension\Assets\live_mods.cpp` and studio-plus-one `frosty_hash` use the same function. A hash or mismatch that looks like "wrong djb2 variant" is probably something else.

## FBPROJECT / FBMOD notes from studio-plus-one

**Confirmed in source** (`studio-plus-one/src/native/mod_files.cpp`):
- FBMOD writer table: embedded Icon/Screenshot0-3 first, then each resource; payload index, name, SHA-1 of the CAS-encoded payload, size, flags (8 when added), handler, user data, bundle hash list, then RES (type, rid, meta) or chunk (range start/end, offset, logical size, H32, first mip, added-bundle hashes) tail.
- studio-plus-one writes chunk H32 as 0 and uses the superbundle hashes as added bundles; it is not a byte-exact Studio clone.
- Its FBPROJECT writer puts the chunk GUID in both 16-byte id slots and reads logical size as 64-bit (the high 32 bits are the H32 the backporter reads separately). The backporter reader accepts both slot layouts.

## Source mistakes found in the ChatGPT-era notes

- The notes said Studio copies the H32 owner's bundles to the chunk. Disproved; see doc 11.
- An earlier correction in this session wrongly blamed `bundle_hash` being additive djb2. It is XOR djb2; the hash function was not the cause.
- The notes treated `out/dickies_tightcrop_shader.fbmod` and `out/own_topshirt_krooked_tshirtrelaxed_00001.fbmod` as Studio parity references. They no longer match their FBPROJECTs and cannot be used (the krooked one is replaced by `.studio.fbmod`).
- The converter copied category, description and link from the project into the FBMOD header. Studio writes them empty (its UI only has title, author, version).

## studio-plus-one: FBPROJECT <-> FBMOD

**Confirmed in source** (`studio-plus-one/src/commands/mod_commands.cpp:1316` `export_project`, `src/native/mod_files.cpp` `write_fbmod`): studio-plus-one has an FBPROJECT -> FBMOD exporter ("ReSkate Studio did this with Export .fbmod; reskate_cli has no command for it"). It is not byte-exact to Studio: it writes chunk H32 as 0, hashes a chunk's superbundle names with the XOR djb2 for added_bundles (`win32/items` -> `0x6285469D`, not Studio's `0x1C3E4BDD`), keeps the project's description, and falls back to raw CAS blocks if Oodle fails. No FBMOD -> FBPROJECT converter was found there (`mod_dump.cpp` reads FBMODs for dumping only).

## First in-game test: adidas kader sneaker (2026-11-29, Observed)

Result: the FBPROJECT opens in Studio and registers 1 cosmetic (no model preview, textures/mesh not editable: "character table header/layout is unsupported"); Studio builds an FBMOD matching our converter; deploys through Build Patch (warning only: `layout superbundle has no install-chunk owner: win32/loc/wc`); the mod appears in the launcher and is selectable. **The game window opens, then hard-crashes during the splash load** (no loading animation or sound, map never starts), alone and together with other mods. Logs: `G:\ReSkatePlus\logs\discovery\ReSkate.KaderOnly-*.log`; dumps `C:\Users\devan\AppData\Local\ReSkate\Game\Skate\CrashDumps`.

Crash analysis (`tools/minidump_summary.py <dump>`, a dependency-free minidump reader; disassembly with capstone/pefile against `G:\ReSkatePlus\Skate.exe`, SHA-1 prefix `0e809aaf8758`):
- Five dumps today (07:11, 07:17, 07:29, 07:43, 07:46) crash at the same place: `Skate.exe+0x3f59860`, null read at `[rax+0xc0]`, called from a vector-processing routine (function starts `Skate.exe+0x3f59610`) that calls a type-registry lookup `Skate.exe+0x41b5800(type id, key)` and dereferences the result without checking it. The lookup returned null: **some object the loaded data refers to by type id and key is missing**. The routine reads fields at +0xb0 (float, inverted) and +0x40 (pointer), and stores them in per-entry fields (+0x38/+0x3c/+0x40).
- The crash is deterministic across all five runs and identical with and without other mods enabled. The log shows both runs ending a few seconds after "Loading screen chosen", at the splash level.
- Earlier dumps (Nov 11-29) show the game also crashes with other mod sets at `Skate.exe+0x15b59a5`, `+0x3d9a835` and others, so a crash alone is not specific to this mod. No zero-mod control run exists yet.
- What the merge log says about the mod: 2 mods merged (`reskate-backport` and the built-in `reskate-builtin-throwdown_menu`), "885 chunks" of `cas_main_sharedbundle` metadata rewritten, 1 changed asset, 2 added chunks following into other superbundles.

Bisect set for the next in-game runs (all in `out/test-mods/`, each added alone): `dickies_pink_studio_reference.fbmod` (Studio-built, preset and thumbnails only, no mesh/depot), `krooked_regenerated.fbmod` (reused mesh, carries logo textures), `kader.fbmod` (new mesh, new depot, three depot-only textures).

## Second in-game round (2026-11-29, Observed) and what it changed

| Mod | Result |
|---|---|
| clean run, no backport mod | Menu reached; **no crash** at `Skate.exe+0x3f59860` in that session |
| `dickies_pink_studio_reference.fbmod` | Loads; item appears in the inventory; wearable, renders correctly |
| `krooked_regenerated.fbmod` | Loads; item appears; **equipping it (or a shirt in its category) makes the character stop rendering** until another shirt is picked |
| `kader.fbmod` | **Crashes at the splash load** at `Skate.exe+0x3f59860` (same site every launch) |

(An earlier "pink" crash was a mislabelled kader build, not the Studio reference.)

Causes found by comparing our projects with the Studio-built mods installed in `G:\ReSkatePlus\mods` (`src/bin/mod-layout.rs`, `src/bin/project-check.rs`):

1. **Wrong bundle placement.** Studio adds a cosmetic's presets to the donor's own on-demand preset bundle (`<donor>_ap_cas_main_bundlereftable`) and its morph preset, MeshSet and geometry to the donor's mesh/dmpreset bundle; only the item, thumbnails, collection and table go to `cas_main_sharedbundle`. Of 135 MeshSets that installed mods add to item bundles, **none** were in `cas_main_sharedbundle`; ours were (kader, via `donor_bundle`). A Studio-built hoodie mod's `cas_main_bundlereftable` shows the same: 42 added rows, all pointing at two existing donor bundles, bundle list identical to ReSkate's. In an older krooked build the texture chunk's common bundle hash `0xC70E8A70` is the hash of the source's own preset bundle name, which ReSkate lacks (`compile-mod`: "unknown bundle hash").
2. **Overriding a game document with a newer-schema copy.** The krooked project replaced `gen_shirt_tshirtrelaxed_renderbones` (a `DingoRenderbonesData`) with the newer build's version, whose embedded type `DingoRenderbonesData_BlendColliderOutputTo` has a different layout. That document belongs to the whole shirt category, which matches "the character stops rendering". `project-check` flags exactly this document (1 of 10 EBX documents) and none in the pink or kader projects.

Fixes (`compare`, `src/main.rs`): `BundleRouting`/`compute_bundle_roles` place assets by group (item / preset / mesh) in the donor's existing bundles; the table registers presets and mesh/morph paths against those bundles (table bundle names drop the `win32/` prefix and `_cas_main_bundlereftable` suffix) and refuses to create a new bundle name; a ReSkate document with the same file GUID but different bytes is now kept, with the difference reported (`type layout differs: ...`) in `asset_pipeline_report.txt`; item-group chunks carry no common bundle.

New test files in `out/test-mods/`: `krooked_v2.fbmod`, `kader_v2.fbmod` (with their `.fbproject`). Both pass `reskate_cli compile-mod`. The kader crash is not proven to be fixed; it was present only for the mod that added a MeshSet and depot to the always-loaded `cas_main_sharedbundle`, which the new routing no longer does.

## Third in-game round: new-mesh carry-over (2026-11-29, Observed)

`krooked_v2` (existing MeshSet) works: listed, equips, renders with the logo. The kader sneaker (a MeshSet ReSkate lacks) needed two more fixes, found by comparing our project with ReSkate's donor bundle and a Studio-built mod (`bundle-list`, `ebx-dump`, `meshset-dump`):

1. **Registration path.** The item's `AssetPaths` stores only a file name (`Adidas_Sneaker_Kader`). ReSkate's `cas_main_bundlereftable` registers the mesh by the blueprint's full path, which is the MeshSet name without `_mesh` (row `.../busenitzpro/2025/adidas_sneaker_busenitzpro`). Registering the bare file name left the game with no bundle for the mesh: null read at `Skate.exe+0x3f59860` on equip.
2. **Mesh family EBX.** A mesh bundle holds three documents that nothing references back from the MeshSet: `ObjectBlueprint <name>` (its `MeshProxyEntityData.Mesh` imports the asset), `SkinnedMeshAsset <name>_mesh` (`MeshSetResource` = the MeshSet's resource id; imports `cas_default_lodgroup`) and a `MeshVariationDatabase` (source: `<name>_cas_main_bundlereftable/meshvariationdb_win32`; Studio: `<guid>_variation_N`) listing the mesh's materials. Without the blueprint and asset the preview crashed at `Skate.exe+0x3f3b423` (null read +0x20); with all three the sneaker previews, equips and renders. `compare` now adds them by exact name from the MeshSet node. The MeshSet itself matched the donor's layout exactly (6 LODs, Skinned, 0xe0 header, same vertex declarations), so the crash was never a mesh-format mismatch.

Open: the equipped sneaker is white; its item thumbnail is black with purple laces. Check the colorway preset and texture closure.

### Colour investigation (Observed, 2026-11-29): kader renders white, should be black with purple

Checked and ruled out as the cause: (a) the depot: merging the carried keys into the donor bundle's own depot (instead of a second depot) did not change the colour; the merged block has all 124 parameters, every parameter the preset sets is in it (`depot-dump` with `NAMES=`), and its texture references name textures the mod carries; (b) the preset values: they decode to dark colours (region colours about 0.023 linear, purple accents on regions 3a and the stitch colour); (c) textures: all 13 texture resources point at chunks the project carries (`meshset-dump` with `TEXTURES=1`); (d) the item document matches the donor item apart from names; (e) the shader keys: the diagnostic `DIAG_DONOR_MESH=<donor mesh>` (rewrites the carried MeshSet's section keys to the donor's, `out/test-mods/kader_diag_donorkeys.fbmod`) is still white, so the source keys' shader state is not the blocker. Not yet tested: the stock donor shoe's own appearance for comparison; the `_rgb` region mask; the ShaderStateAssetId (32 bytes per bundle, not a plain SHA-256/SHA3/BLAKE2s of the depot payload).
