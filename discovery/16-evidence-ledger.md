# Evidence ledger: confirmed facts, observations and hypotheses

**Review date:** 2026-11-29  
**Rule:** "confirmed" always means confirmed within the specific code revision, output artifact or test stated. It does not mean universal Frostbite behavior.

## Confirmed by repository source or reproducible parser behavior

| Claim | Evidence | Scope / limits |
|---|---|---|
| The backport tool is a Rust project named reskate-backporter. | Current repository tree, Cargo.toml, README.md and src/. | Describes this repo and current branch. |
| The project uses frostbite-formats 0.3 and Primase 0.2 crates. | Cargo.toml. | Does not mean every crate supports every Frostbite title. |
| The tool scans TOCs/manifests and creates separate indexes for source and ReSkate Data. | src/main.rs and architecture docs. | Indexes are only as current as their source Data folders and cache files. |
| The tool indexes EBX names/GUIDs, RES IDs and chunk GUIDs. | GlobalAssetIndex source and donor-probe code. | An index hit proves a manifest listing/reference was found, not that runtime rendering will succeed. |
| EBX external imports are identified through the import table; imported class GUIDs identify exported instances in the referenced file. | EBX reader and collection code. | Must still point to the intended document and instance. |
| Resource references may exist in decoded EBX values and raw EFIX reference slots. | src/main.rs resource collector. | Both representations must be checked; reading only decoded values can miss refs. |
| MeshSet LODs refer to geometry chunks; Texture resources refer to pixel chunks. | MeshSet/Texture parser and graph output. | Complete payload and runtime placement must still be validated. |
| The backporter distinguishes item collection registration from appearance-preset BundleRefTable registration. | src/main.rs and discovery/10. | They serve different lookups; neither substitutes for the other. |
| The current collection registration path is items/_seasons/0.32.0/ownables/0.32.0_itemcollection. | Current backporter code/docs. | Version-specific; validate against the installed target build. |
| The backporter writes an RSPROJT1 v2 FBPROJECT-like project format. | src/main.rs / project writer and discovery/08. | This is the tool's documented layout, not a complete general FBPROJECT specification. |
| The project-to-mod converter reads its own RSPROJT1 v2 output and reads the resulting FBMOD back to check entry/payload counts. | src/bin/fbproject-to-fbmod.rs. | Read-back success does not establish Studio or game acceptance. |
| The converter loads Oodle V9 from the supplied external DLL. | Converter and Oodle wrapper code. | Correct DLL/build still matters; it is not a redistributable game asset. |
| The current converter includes a guarded Studio marker patch at offset 0x2CD: it expects the known marker bytes and writes the Studio marker bytes DD 4B 3E -> 5D 8B 30. | Current src/bin/fbproject-to-fbmod.rs implementation. | Source behavior is confirmed. That alone does not prove full byte parity, Studio acceptance or in-game runtime behavior. |
| ReSkate's item reader matches mod bundles against bundles in the game's TOCs and skips a bundle absent from the game. | Dingo-Shenanigans/ReSkate Engine/Vfs/mod_store_copies.cpp. | Confirmed in the inspected upstream revision, not automatically every release. |
| That reader skips bundles whose region has no Patch-backed files, then reads added/changed EBX payloads. | Same source, read_mod path. | A mod's mere presence in a TOC is not enough for this scan. |
| ReSkate's item reader classifies AssetPaths type 1 as morph preset, 2 as base mesh, and 3 as appearance preset. | Same source's shape_kind / item-content logic. | Confirmed for the inspected ReSkate source revision. Keep type/path/root type consistent. |
| ReSkate has a separate mod item scan that resolves imported CDN thumbnails through TextureAsset and texture pixel chunks. | Engine/Vfs/mod_items.cpp. | A displayed launcher thumbnail is not proof that the game renderer loaded its MeshSet/material chain. |
| The ReSkate merge code has special DelMarItemCollectionAsset handling. | Engine/Vfs/mod_merge_combine.cpp. | Must inspect the exact merge outcome and current collection version. |
| ReSkate documents mods under Mods/ and the runtime log as logs/ReSkate.log beside Skate.exe. | Dingo-Shenanigans/ReSkate README.md. | Installation root may vary; use the running installation's path. |

## Reproducible observations from saved output artifacts

| Observation | Captured evidence | What it does not prove |
|---|---|---|
| In the donor-probe run, the Dickies Tight Crop Baseball item was found once in Win32/items.toc / cas_main_sharedbundle. | donor_report / source dump saved 2026-11-27. | It does not prove the backported target renders. |
| The donor item root type was DelMarBaseItemAsset; file GUID 617dcd6a-7388-42bb-bd11-ee7f1454b524. | donor report. | GUIDs are scoped to that build/content set. |
| The item's DelMarCustomizationItemData had AssetPaths type 1 Gen_Shirt_CropTightBaseball_complex_dmPreset and type 3 Dickies_Shirt_CropTightBaseball_00002_AP. | donor report. | Does not prove these exact references are right for another item. |
| The donor had three direct imports: two DingoCdnTexture thumbnail EBXs and items/cust_tops/cust_tops. | donor report. | These are direct item imports, not its complete recursive asset closure. |
| One donor scan indexed 185,301 EBX GUID/name associations, 145,421 RES IDs and 43,855 chunk GUIDs; no unreadable docs or GUID/name conflicts were reported. | donor-probe scan output. | These counts describe that one Data folder and run. |
| A source-vs-ReSkate scan recorded 6,029 source EBX items, 6,111 ReSkate EBX items, 108 new paths, 190 removed paths and zero unreadable manifest/document entries. | out/scan_summary.txt. | These are item-path counts, not all assets or proof of semantic compatibility. |
| The old FBMOD converter wrote raw CAS and produced 910,116 bytes versus Studio's 271,085 bytes. | discovery/11 and captured comparison. | The raw-output mismatch was addressed by changing compression; it is historical. |
| After switching to Oodle CAS compression, both pink Dickies FBMODs measured 271,085 bytes and parsed. | saved comparison. | Same size is not same content; they differed at offset 0x2CD. |
| The earlier structural comparison found two chunk entries whose added_bundles differed; other parsed header/entry/payload fields reported equal. | compare-fbmods output described in discovery/11. | This comparison pre-dated the later H32-owner mapping and marker adjustment. |
| The old incorrect added_bundles value was 0x6285469D; Studio wrote 0x1C3E4BDD. | saved parsed difference report. | The old value came from hashing the generic win32/items string; the exact semantic source of Studio's chosen value was not then proven. |
| The user now reports Claude generated a backport that ReSkate Launcher detects, but it does not render in game. | User report 2026-11-29. | It is not independently reproduced here and does not establish which loader/render stage failed. |

## Historical implementation findings

### EBX GUID companion files in the ReSkate asset dumper

Saved 2026-11-01 development notes report:
- a .gameguid.ebx companion was generated for every exported EBX;
- when a dumped asset replaced a base-game EBX, the companion used the original game's file GUID;
- for a new asset with no base-game counterpart, the companion kept the mod's own GUID;
- a Release build completed after that change.

The same saved notes state that the normal dumped EBX retained the mod GUID. This is a historical feature implementation, not proof the current ReSkatePlus branch still has exactly that behavior.

### GLB geometry export

Saved notes describe a GLB writer and decoder added to the dumper:
- first-pass export handled positions and indices;
- later iterations added UV sets and computed area-weighted normals for some skinned layouts;
- usage 52 was not identified with certainty;
- tangents and vertex colors were not fully exported;
- the files opened in Blender but were reported 90 degrees forward and significantly off-center.

This is valuable evidence about earlier geometry-export work, but it does not establish a corrected coordinate transform or a round-trip geometry importer.

## Open hypotheses: do not present as established facts

| Hypothesis | Why plausible | How to prove/disprove |
|---|---|---|
| Launcher detection succeeds because the item EBX and thumbnail path are readable, while a type-3 appearance dependency is missing. | ReSkate has separate item scan and full runtime merge/render paths. | Compare launcher item scan results with runtime log and recursively resolve all AssetPaths. |
| Appearance preset is not registered in cas_main_bundlereftable. | Item collection and preset BundleRefTable are separate. | Decode the exact target table and verify full path/hash -> bundle-index row plus bundle name. |
| One asset was reused by name/type but is not semantically compatible. | Backporter uses exact name/type and structural signatures as reuse evidence; those are not semantic identity. | Compare decoded RES/EBX contents, MeshSet LOD structures, texture headers/pixels and all referenced chunks. |
| Mesh or morph mismatch makes the item invisible or invalid. | Type-1/type-2 shape data and MeshSet/skeleton are separate from the item identity. | Build a donor-shape control and replace one shape dependency at a time. |
| A geometry or texture chunk is present in the FBMOD but placed in a TOC the runtime path does not use. | ReSkate loader is bundle/TOC aware; chunk references and chunk placements are distinct. | Verify chunk GUID membership, TOC ownership, bundle association and log messages. |
| The item is detected but not selectable because the item key, collection entry, slot/category or item version is wrong. | Discovery and wardrobe/equipment selection are distinct behaviors. | Determine exactly where the item appears and test the collection/key and donor control. |
| The current Studio marker/H32 serializer still has another mismatch. | The old converter had known differences; the newest source changes were not yet fully compared against fresh Studio output. | Build the same FBPROJECT through Studio and converter from identical inputs, compare full bytes and parsed fields. |

## Do not overstate these terms

- **Parsed:** a format reader accepted the bytes.
- **Round-trip:** decoded data was written and read back under the tool's own implementation.
- **Studio parity:** the converter's output matches the Studio output in the same controlled test.
- **Launcher detected:** some launcher-side reader found an item or its metadata.
- **ReSkate accepted:** runtime merger did not leave out/reject the mod.
- **In-game catalog entry:** the game exposes an item entry during play.
- **Equippable:** the item can be selected/equipped.
- **Rendered:** the equipped item visibly renders correctly.

These are separate milestones and should always be reported separately.
