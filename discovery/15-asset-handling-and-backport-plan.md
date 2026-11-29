# How ReSkate handles assets, and the plan for backporting a cosmetic

Sources read 2026-11-29: `frostbite-formats` 0.3.0, `primase-frostbite` 0.2.0, `primase-reskate` 0.2.0 (cargo registry), plus this repo's `out/` reports. Labels: **Confirmed in source** (crate docs/code), **Observed** (our files), **Inference** (not yet tested).

## Part 1: what the crates establish

### Identities and references (Confirmed in source)

| Asset | Identity | How other assets reference it |
|---|---|---|
| EBX document | name (lowercase path in the bundle manifest) and 16-byte **file GUID**; each exported instance has an **instance GUID** | `Document.imports`: (file GUID, instance/class GUID) pairs, pointed at from fields as import pointers; `GuidNames` maps file GUID -> name per data folder |
| Resource (RES) | type hash + 64-bit **resource id** (`rid`) + name | an EBX field `Value::Resource(rid)` (a texture asset's `Resource`, a mesh reference); looked up in every loaded bundle, earlier bundle wins |
| Chunk | 16-byte **chunk GUID** | named inside a resource: a texture header (0x28) holds its pixel chunk GUID; a MeshSet LOD record (+0x74) holds its geometry chunk GUID; body-shape target chunks hang off the mesh |
| Shader material | **material key** (u64) in each MeshSet section (+0x138) | `dingolevel_root` lookup tables: key -> program indices, key -> streamable texture set; depot blocks hold the parameters, texture parameters link to texture EBX by file GUID |

- A resource id **must have bit 0 set** (all 12011 stock textures do); an even id is treated as a resolved pointer and crashed the game (`Skate+0x3dc1b71`). Mod writers derive ids and GUIDs from names (`hash::identity` = first 16 bytes of SHA-256; `resource_id` = SHA-256(name/rid)[..8] | 1) so rebuilds are stable.
- The game resolves ids and names across **all loaded bundles** (`scope::Scope`: the earlier bundle wins). Which bundles are loaded together is therefore part of correctness: an asset Studio adds joins the bundle(s) listed on its entry.
- Texture header: 180 bytes; unknown byte 0x20 (byte 0x21 = mip count) and `mip_block_offsets` are not understood; the header's `name_hash` is the XOR-djb2 of the lowercase name. CDN thumbnail docs carry `NameHash` (same hash) and an unexplained `ContentHash`.

### What Studio does when it adds a costume (Confirmed in source, `costume/`)

- Added entries carry user string `reskate-cosmetic-addition`, stored flags 8, handler 0; the item's own bundles go on EBX/RES entries; chunks use Studio's chunk fields (range/offset 0, logical size its own, mesh chunks first mip -1).
- Studio's appearance presets (`AppearanceShaderExpressionPreset`) list a boxed pointer slot in both import and type-info fixups; the game's own presets never do. The type-info listing is the error and is removed (`presets::repair_slots`). The backporter already does this.
- A donor's body-shape targets (6 targets, 2 chunks) crease a mesh they were not made for; `morphs::neutralise` makes them the mesh's own positions.
- New textures are built from a donor texture's documents: new file/instance GUID, `Name`, `Resource` id, authored size; header with the new format/size/levels, one slice, first mip 0; chunk with all levels. Thumbnails follow the same pattern (plus a CDN doc with a `Ref` import and `NameHash`).
- Quick Drop items (`write/quickdrop.rs`) show the **clone** approach: copy a donor's documents, give every GUID the clone defines a new derived value and have every referring place follow (`ebx::remap`: file GUID, instance GUIDs, imports, GUID values, and the raw bytes of images/boxed values/payload), refuse a clone that still holds an old GUID, then register the item in the master collection.
- `ebx::carry` moves values between documents and drops unreachable instances/imports; the donor's reflection table is carried as stored (port of ReSkate's `ebx_merge.cpp`).

### FBMOD and Studio

See docs 07, 08, 11, 14. The chunk rule, header-metadata rule and byte parity with Studio are established for pink, blue_trim and krooked.

### Observed on the krooked shirt (`out/backport_comparison.json`, 94 source nodes)

58 EBX exact-path matches (the shader-parameter documents inspected had an equal file GUID in both builds), 9 resources reused by name and type (the base MeshSet), 15 chunks absent from ReSkate (geometry of reused MeshSets, and the new logo textures' pixels), 8 EBX and 4 resources missing (logo textures, thumbnails, preset, item). Equivalence of the 58 is unchecked.

## Part 2: gaps in the current pipeline

1. "Exact path match" is treated as reuse without comparing content, and a same-name resource is reused by id rewrite without comparing the MeshSet.
2. Same name but a different file GUID or rid is not handled generally (needs referrer rewrites).
3. No check that a carried EBX type schema (reflection table / type signature) matches ReSkate's, or that a carried MeshSet's material keys exist in ReSkate's shader lookup.
4. Identity derivation for carried-and-modified assets is ad hoc, and the final closure is not re-validated against identities.
5. Item kinds other than tops (boards, shoes, hardware) have no recipe.

## Part 3: the plan

**Principle:** classify a source asset by exact identity, compare it structurally, and only then reuse, clone or carry it. Reuse requires proof; "cannot tell" is a flag, never a guess. Source and ReSkate indexes stay separate.

### Phase A: foundation (reuse the parity work)
- Keep `fbproject-to-fbmod` (byte-identical to Studio) as the emitter and `reskate_cli compile-mod` as the loader check.
- Add **null-backport self-tests**: run the pipeline on a stock ReSkate cosmetic against ReSkate itself. Expected: every node Identical, nothing carried. Any deviation is a comparator bug. Also run the three Studio-built references end to end.

### Phase B: typed dependency graph (mostly exists)
Edges by identity kind: EBX import (file GUID + instance GUID), `Resource(rid)`, texture to chunk GUID, MeshSet LOD to chunk GUID, MeshSet section to material key and name, `AssetPath` strings (type-checked, unique), thumbnail CDN chain, item to collection. Record the source identity and every ReSkate counterpart found by **exact identity only**.

### Phase C: classify every node (decision ladder)
Look up the ReSkate counterpart by identity (EBX file GUID, RES (type, rid), chunk GUID); the name is a consistency check, not a key.
1. **Identical** (identity matches, content proven equal): reuse, do not package.
2. **Compatible, different bytes** (same identity, differences that cannot change behaviour, such as instance order or reflection padding): reuse, record why.
3. **Missing** in ReSkate: carry.
4. **Conflict** (same name or id with different content, or same name with a different GUID/rid): carry as a clone with a derived identity and rewrite the referrers.
5. **Unknown** (unsupported type or unparsable): flag for review and block the build.

### Phase D: format-aware equivalence (new)
- **EBX:** read both with `frostbite_formats::ebx`; compare the root type name and signature and the type descriptors used (schema compatibility), then typed field values with GUIDs treated as references (compare the resolved targets, not raw GUIDs), ignoring only identity fields such as `Name`.
- **MeshSet:** `meshset::read`: LOD and section counts, vertex declarations, index format, bounds, bone lists and masks, material names **and material keys**; the geometry chunk by decoded-payload SHA-1.
- **Texture:** header fields except the unknown bytes, `name_hash`, and the pixel chunk SHA-1 (decoded). Different pixels means a clone.
- **Others** (physics, skeleton, depot blocks): same pattern with the crate readers; unsupported means Unknown.
- **Merkle propagation:** a node's verdict includes its children's resolved identities, so one changed leaf makes every ancestor a modified clone (README: an asset that looks unchanged may behave differently if a dependency changed).

### Phase E: rewrite and clone
- For conflicts and clones: derive GUIDs and rids from the asset name (`hash::identity`, `resource_id`, bit 0 set), apply `ebx::remap` over the cloned document set, rewrite import tables and `Resource` values in referrers, and refuse any output that still contains an old GUID.
- For type-schema drift: carry the source values into a ReSkate donor document of the same type (`ebx::carry`) so the reflection table is ReSkate's, not the newer build's.
- Reuse the proven helpers: preset type-info repair, texture retargeting to donor templates, thumbnail rebuild, body-shape neutralisation (only when the mesh was retargeted).

### Phase F: assemble the project
- Entries: kind and flags as Studio writes them (added 8, modified 0, user string `reskate-cosmetic-*`), bundles per the donor item's bundle, the chunk rule from doc 11, derived identities.
- Registrations: `0.32.0_itemcollection` Items append and `cas_main_bundlereftable` preset merge (bundle names translated, existing rows preserved).
- Emit the `.fbproject`, then convert with `fbproject-to-fbmod`.

### Phase G: validation gates (all must pass)
1. Closure walk: every reference in every packaged document resolves to a packaged asset or to a ReSkate asset **with the same identity**; no old-GUID leak.
2. Re-read every packaged EBX, MeshSet and texture header with the crate readers; each texture header's chunk size matches its chunk.
3. Every MeshSet section material key exists in ReSkate's program and streamable-texture lookups. **Inference:** material keys come from `dingolevel_root` tables that a cosmetic mod cannot extend, so a missing key means the cosmetic cannot draw; verify on a real example. Treat as a hard blocker.
4. `fbmod-info` and `reskate_cli compile-mod` accept the FBMOD.
5. Manual in-game test (still the only proof of behaviour).

### Phase H: item kinds, in order
1. **Tops (shirts):** proven path. Add the Phase D checks and rerun krooked and dickies.
2. **Bottoms, shoes, hats:** same customization item graph; add recipes where asset types differ (extra meshes, masks).
3. **Deck graphics and griptape:** mostly texture and preset assets plus thumbnails.
4. **Board hardware and 3D board parts (skateboards):** different item documents (mesh component, prefabs, collision/PhysicsResource, registries as in Quick Drop); a clone-and-register recipe modelled on `write/quickdrop.rs`.

## Part 4: measured differences between the newer build and ReSkate (Observed)

Tool: `src/bin/build-diff.rs` (`build-diff <source Data> <reskate Data> <oodle> <report>`, optional env `DIFF_TYPES=Type1,Type2` prints field-level diffs; about 80 s). Run on `G:\SteamLibrary\steamapps\common\Skate\Data` (newer) and `G:\ReSkatePlus\Data`, all TOCs except levels and loc. Report: `out/build_diff_report.txt`. Names matched case-insensitively, first bundle wins.

**Counts.** EBX 54,380 (newer) vs 53,210 (ReSkate); resources 35,791 vs 35,455; chunks in bundle manifests 16,355 vs 15,941 (15,819 in both).

**EBX documents present in both** (the newer build has 1,627 more):
- 43,262 byte-identical.
- **No document had a different file GUID.** Same name means same file GUID in these builds, so EBX imports by file GUID can be trusted for reuse once content is compared.
- 9,158 same schema, different values; 315 different type schema; 12 import tables differ; 6 differ only in bytes.

**What changes between builds** (non-identical, by root type):
- `TextureAsset` 4,446 and `DingoCdnTexture` 4,435: the texture's `Resource` id differs (4,448 texture resources have a different rid) and the CDN `ContentHash` differs. Thumbnails and many textures are re-cooked with new ids; **resource ids and chunk GUIDs are not stable across builds**, file GUIDs are.
- `SkinnedMeshAsset.MeshSetResource` differs where the MeshSet rid differs (10 MeshSets have different content, not just a different id).
- `DingoMorphPreset.ChunkInfos[].ChunkId` and `Size` differ (re-cooked body-shape chunks).
- `AppearanceShaderExpressionPreset` (11): `ParamInfo` count and `ParamKey` GUIDs differ (e.g. 8 vs 9 entries), and boxed value type codes differ.
- `DelMarBaseItemAsset` (14): `AssetPaths`, `CulledRegions` array lengths and pointer indices change, so item documents are edited between builds.
- `MeshVariationDatabase` (6): `Entries` arrays differ in length and content.
- **Schema drift** (`type_schema_differs`): `DingoProfileOptionAsset` 175, `DingoRenderbonesData` 90 (the type `DingoRenderbonesData_BlendColliderOutputTo` exists on both sides with a different GUID or signature, i.e. it changed), `DingoUISettingAsset` 38, and a new embedded type `EditorGridMaterialPair` in one `DelMarBaseItemAsset`. Cosmetic renderbones documents (for example `adidas_*_renderbones`, 2026) are affected.

**Resources present in both:** 29,960 byte-identical. Of those with a different rid, 4,437 are textures (mostly thumbnails) whose pixel chunk could not be compared because the chunk is not listed in a bundle manifest on both sides (it may be TOC-only; the inventory skips TOC chunk tables), 11 differ in header, 10 are MeshSets with different content, 265 are other types with different bytes.

### What this means for the plan
1. Key reuse on **EBX file GUID (stable)**. Treat **rid and chunk GUID as build-local**: when a source document refers to a resource by rid, translate it to the ReSkate rid of the same name and type, never copy a raw rid across.
2. The comparator must **ignore rid and chunk GUID** when judging equivalence and compare decoded content (texture header minus chunk GUID plus pixels; MeshSet minus chunk GUIDs plus geometry).
3. **Schema drift is real for cosmetic-adjacent types** (renderbones, items, presets). A carried document whose type signature differs from ReSkate's cannot be taken as is; port its values into a ReSkate document of the same type (`ebx::carry`), or refuse. Gate: compare `Document.types` (name, GUID, signature) of every packaged document against the ReSkate version of that type.
4. **Do not reuse thumbnails:** they are re-cooked per build; rebuild them (already done).
5. Presets can differ in parameter sets between builds: the Merkle check must include `ParamInfo` keys, not just the texture imports.
6. The inventory must read **TOC chunk tables** too, or chunk presence is under-reported.

## Part 5: material-key check (Observed, 2026-11-29)

Tool: `src/bin/material-keys.rs` (`material-keys <source Data> <reskate Data> <oodle> <report> [mesh-name filter ...]`, about 2 min). Without a filter it checks every MeshSet that is only in the newer build or whose section keys differ. Report: `out/material_keys_report.txt`.

**Where the tables live** (both builds):
- Program lookup rows (key -> programs): the **global** shader-state DB `configurations/gameconfigurations/delmargameconfiguration_win32_shaderstate_db` (`Win32/globals.toc`) and `dingolevel_root`. Texture-set rows are global too (the key sets match the program rows: 64,295 / 62,273).
- ShaderBlockDepot entries (key -> parameter block): **per cosmetic**, in a depot resource inside the cosmetic's own `..._cas_main_bundlereftable` bundle in `Win32/items.toc`.
- Material keys are per mesh and section (two keys per material: the mesh and its shadow pass), not shared material ids.

**Counts:** newer build has 2,715 program keys and 3,696 depot keys ReSkate lacks. Of 301 new or changed MeshSets checked, 10 have every program row already in ReSkate's global DB, 38 some, 253 none. Most are world/level meshes; among new cosmetic (CAS clothing) meshes, for example:
- **Program rows already in ReSkate** (depot entries missing only): `adidas_sneaker_kader_mesh`, `dickies_pants_doubleknee_base_mesh`, `nike_cardigan_vneckdeep_base_mesh`, `nike_sweater_shellvneck_base_mesh`, `gen_mask_clowngraphic_mesh` (2026). ReSkate's global shader DB evidently already contains rows for some content that ships later.
- **No program rows in ReSkate:** `nike_pants_techshell_base_mesh`, `gen_costumeheadwear_leatherface_mesh`, `gen_mask_skullrealistic_mesh`, `gen_costume_leatherface_base_mesh`, `gen_costume_dembones_base_mesh` (whose keys changed between builds).
- A cosmetic whose MeshSet ReSkate already has (`gen_shirt_tshirtrelaxed_base_mesh`, krooked shirt) has all rows.

### What this means for the plan
1. The dependency graph must follow **MeshSet section key -> ShaderBlockDepot entry** and carry the depot from the cosmetic's own bundle (or merge its entries into a depot in the target bundle). The current graph does not follow material keys at all, so a new mesh would be packaged without its parameter blocks.
2. A new mesh is **backportable without touching global data only when every section key has a row in ReSkate's global program lookup**. Make that a hard gate (classify the cosmetic as "mesh blocked" otherwise).
3. For a blocked mesh, the options are (a) retarget to a ReSkate donor mesh's material keys (what the existing retarget path does for geometry), or (b) add rows to the global shader-state DB, which also needs the program records and permutations those rows name and is a much larger, riskier change. Prefer (a); treat (b) as research.
4. Program indices in a row index the DB's own program list; never copy a row's indices across builds.

### Implemented in `compare` (2026-11-29)

Graph tracing and packaging are described in doc 09 ("Material keys and ShaderBlockDepots"). Results (Observed):
- **Krooked shirt** (MeshSet reused from ReSkate): 2 `MaterialDepot` edges traced; nothing carried; `material_keys_report.txt` says so. The FBPROJECT is identical to the previous one apart from chunk H32 values (from commit `66d6c48`).
- **adidas kader sneaker** (`items/cust_shoes/own_shoesneaker_adidas_kader_00001`, donor `..._busenitzpro_00001`, new MeshSet): all 4 keys have ReSkate program and texture-set rows; a new depot holding only those 4 entries is packaged (version 18415619, the only ReSkate depot version). The depot names the mesh's base textures `adidas_sneaker_kader_c`, `_ny`, `_msk`, which **no EBX references**, so the graph never reached them: they are now carried with their own closure (EBX, texture RES, chunk). Project: 53 assets.
- ReSkate holds 2,475 depots; entries are sorted by key in only 258 of them, so the merge step keeps the order only where the original was sorted.
- **New finding: depot-only textures.** A mesh's base textures can be referenced only by its ShaderBlockDepot. Any closure check that follows EBX imports alone misses them.

### `compile-mod` finding: partial texture chunks (Observed, fixed 2026-11-29)

`reskate_cli compile-mod` rejects the kader FBMOD **and Studio's own build of the krooked shirt** with `Texture resident mip range is truncated`. Both carry texture chunks as the bundle manifest's stored range (logical offset 1,376,256 / size 21,872, first mip 2 for the krooked logo texture): the manifest holds only the tail of a streamed texture. An older krooked build that carried the whole chunk (offset 0, size 1,398,128, first mip -1) passed this check and failed later on an unrelated bundle hash. `primase-reskate`'s costume writer adds texture chunks whole (all levels, logical offset 0, first mip 0). Pink and blue_trim (no carried textures of this kind) pass `compile-mod`.

**Fix (confirmed):** `graph_asset_to_project` now takes a texture chunk whole from the TOC chunk table (the synthetic `__toc_chunk__` row: logical offset 0, size = whole, first mip -1) when that holds more than the manifest row. After the change `compile-mod` accepts both the kader sneaker (`resources=53 bundles=1 tocs=1`) and the regenerated krooked project (`resources=19 bundles=2 tocs=1`). Mesh chunks are unchanged. Studio's own build of the old krooked project still fails, so Studio itself writes the partial form; the whole-chunk form has not been compared against a Studio build, only against the loader check.

## Open questions to resolve with experiments

- Do same-name documents keep their **instance GUIDs** too (the tool compares instance GUIDs, so the 43,262 identical and 9,158 same-schema documents mostly do; confirm for items and presets specifically)?
- Is it safe for a reused asset to live in a different bundle than the item that references it? Existing Studio builds suggest yes for assets in already-loaded bundles; not proven for all.
- What produces the added bundle `0x1C3E4BDD` (doc 11)?
- Does a carried per-cosmetic depot (newer-build ShaderBlockDepot) work with ReSkate's programs, i.e. do the parameter blocks match what ReSkate's programs read for those keys?
- Which type descriptor field changed in `DingoRenderbonesData_BlendColliderOutputTo` (GUID, signature or fields), and does ReSkate's runtime accept the newer layout?
- Meaning of texture header bytes 0x20 and 0x7c and the CDN `ContentHash`.
