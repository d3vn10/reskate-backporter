# Experiments, observed failures, and open questions

This file separates what terminal output has established from explanations that still need testing.

## FBPROJECT-to-FBMOD parity: Dickies Tight Crop Pink

Files used in the reported test:
- out/dickies_tightcrop_pink.fbproject
- out/dickies_tightcrop_pink.fbmod (compiled by ReSkate Studio)
- out/dickies_tightcrop_pink.backport.fbmod (created by Rust converter)

### Experiment A: raw CAS payloads

The first converter used Fbmod::add_payload, which wraps decoded input in raw CAS blocks.

Observed:
- Studio FBMOD: 271,085 bytes.
- Backporter FBMOD: 910,116 bytes.
- First differing offset: 0xF7.

The large size difference was consistent with different CAS compression policies.

### Experiment B: Oodle CAS compression

The converter was changed to use the Oodle CAS compressor with an external Oodle V9 DLL.

Observed:
- Studio FBMOD: 271,085 bytes.
- Backporter FBMOD: 271,085 bytes.
- First differing offset: 0x2CD (decimal 717).
- Both files parsed successfully.

The parsed difference report identified two entries.

Chunk 75deae40-858d-403e-a00d-94a80d43c7a1:

Studio:
- range_start = 0
- range_end = 0
- logical_offset = 0
- logical_size = 65536
- h32 = 987531593 (0x3ADC8949)
- first_mip = 0
- added_bundles = [473844701] (0x1C3E4BDD)

Backporter before the H32 correction:
- all fields above matched;
- added_bundles = [1652901533] (0x6285469D).

Second chunk 2d37488c-d577-4996-9aca-9fa3a6240fe1:

Studio:
- logical_size = 589824
- h32 = 4244930767
- first_mip = 0
- added_bundles = [0x1C3E4BDD].

Backporter before the H32 correction:
- logical size, H32, first mip, and other chunk fields matched;
- added_bundles = [0x6285469D].

The comparator showed the common entry bundles list was empty for both versions. It reported no other parsed header, entry, or payload differences.

### Interpreting the two hash values

0x6285469D is the Frosty FNV1-style hash of lowercase win32/items using seed 5381, multiply-by-33, XOR each UTF-8 byte. That was the value the earlier converter produced by hashing the FBPROJECT superbundle string.

0x1C3E4BDD is what Studio wrote for both chunks. The exact name behind that Studio hash had not been established from the user-provided comparison output.

The project-loader reference establishes that a new chunk's H32 is used to find an EBX/RES owner asset and that the new chunk inherits the owner's base Bundles associations. It also appends the chunk's explicitly listed project bundles. This explains why simply hashing a superbundle path was wrong.

### Superseded code change (owner-inherited bundles; disproved, see "Resolved" below)

After the comparison above, the backporter was changed in two places:

1. The project writer calculates chunk H32 from the owning RES parent's asset path using Studio's FNV1-style name hash.
2. The converter builds an H32 map from project EBX and RES assets. It combines a matching owner's project bundle names with the chunk's explicit project bundle names to generate ChunkInfo.added_bundles.

Commits:
- 6c7778baaf2a47721ac18627f956b47d104383a8 — Resolve chunk added bundles through Studio H32 mapping.
- 66d6c48a0589c8ea6adc54a46ddcfd79788f0ed7 — Populate FBPROJECT chunk H32 from owning resource names.

**This was tested and disproved:** it produced `0x04308B5D` where Studio writes `0x1C3E4BDD`. See "Resolved: chunk bundle fields".

## Resolved: chunk bundle fields (FBMOD parity)

**Observed in a test:** with the H32-owner logic, the converter differed from Studio only in the chunk bundle hashes (written `0x04308B5D`, Studio `0x1C3E4BDD`; also at 0x2CD/0x4E3 in the Dickies Tight Crop Pink sample).

**Cause (confirmed against reference FBMODs):** the H32-owner inheritance was the wrong model. In every Studio-built reference with chunks (pink, blue_trim, shader, krooked) the rule is:
- a chunk's project `bundles` go to the common entry bundle list, hashed like any other entry (for example `...cas_main_bundlereftable` -> `0xE1068C32`, `...cas_main_sharedbundle` -> `0x04308B5D`);
- a chunk whose project superbundle is `win32/items` gets added_bundles `[0x1C3E4BDD]`, whatever its H32 (including 0) or project bundles;
- the owner asset's bundles are not inherited.

Entry bundle names are hashed with primase's `quickdrop::bundle_hash`, which lowercases and applies frostbite-formats `djb2` (`h = (h*33) ^ byte`, seed 5381), the same function as H32 and as `live_mods.cpp` in the ReSkate runtime. (An earlier version of this note wrongly called `bundle_hash` an additive djb2; the hash function was never the problem. The wrong part was inheriting the owner's bundles.)

**Still open:** the string behind `0x1C3E4BDD` is not known. It is not the XOR/additive djb2, FNV-1/1a, CRC32 or MD5/SHA of `win32/items`, `chunks`, or any bundle/superbundle/TOC name in the ReSkate Data folder (searched), and the constant is not stored in the game files. The converter hard-codes it for `win32/items` and errors on any other chunk superbundle (`studio_superbundle_hash`).

**Header metadata (observed):** Studio's Project panel has only Title, Author and Version. For the krooked project (category `Cosmetics`, description set) Studio's FBMOD had empty category, description and link while title, author and version carried over. The converter now always writes those three empty.

**Result:** `fbproject-to-fbmod` output is byte-identical (`cmp`) to Studio's FBMOD for `out/fb-refs/dickies_tightcrop_pink`, `out/dickies_tightcrop_blue_trim` and `out/own_topshirt_krooked_tshirtrelaxed_00001` (Studio build: `out/own_topshirt_krooked_tshirtrelaxed_00001.studio.fbmod`; it has chunks with project bundles). `dickies_tightcrop_shader` is not a valid parity target: its `.fbproject` no longer matches the committed `.fbmod` (the mod has two extra entries). The old `out/own_topshirt_krooked_tshirtrelaxed_00001.fbmod` is likewise stale; use the `.studio.fbmod`.

## Why the costume helper path failed

An earlier implementation routed the dependency graph through Primase's costume FBMOD helpers. morphs::neutralise requires exactly one MeshSet resource in its FBMOD input. The user's graph reused the ReSkate MeshSet and therefore did not include it in the new FBPROJECT. The temporary FBMOD had zero MeshSets and the helper failed with:

    A costume FBMOD must contain exactly one MeshSet resource, found 0.

The implementation changed to operate directly on the ProjectAsset list. It only reads/neutralizes shape-target chunks if its own mesh-retarget step actually changed a MeshSet. This avoids requiring an already-installed MeshSet to be duplicated into the project.

## Chunk logical-size parse failure

A project chunk failed conversion with:

    logical_size=4241415895701848064 (0x3ADC894900010000)

The payload was 65,536 bytes. The 64-bit value split into:
- high 32 bits: 0x3ADC8949, H32;
- low 32 bits: 0x00010000, logical size.

The project reader had incorrectly read logical size and H32 together as u64. The project writer and converter were corrected to store/read two u32 fields.

## Chunk GUID slot failure

A chunk record failed validation because the converter assumed both 16-byte GUID slots were nonzero. The actual record had:
- first GUID slot: all zeros;
- second GUID slot: the chunk GUID.

The writer/validator and converter were corrected:
- EBX GUID in first slot;
- chunk GUID in second slot;
- RES both slots zero.

The converter accepts the older backporter format that duplicated the chunk GUID in both fields.

## Historical missing texture-pixel chunk

A previous investigation identified texture pixel chunk:

    06e547cf-2a16-a729-ea52-76cc2875e799

Parent texture resource:

    characters/materials/logo/licensed/krooked/logo_krooked_2x2_001_co

Reported source bundle:

    win32/characters/maincharacters/generic/cas/clothing/licensed/krooked/apparel/top/shirt/tshirtrelaxed/2023/colorways/krooked_shirt_tshirtrelaxed_00001_ap_cas_main_bundlereftable

The chunk was absent from the full ReSkate index at that time. It is a texture pixel chunk, not mesh geometry. The exact downstream cause of the Studio build error was not conclusively established. Recheck current source/ReSkate indexes before treating this as still unresolved.

## Open questions

1. **H32 parity:** Resolved. Chunk H32 is written as the project value; bundles do not depend on it (see "Resolved").
2. **Bundle name source:** What string (if any) hashes to 0x1C3E4BDD, the added bundle Studio gives `win32/items` chunks? Currently hard-coded.
3. **Chunk bundle semantics:** How do owner base Bundles, project-listed chunk bundles, and the special chunks bundle interact for new, existing, and TOC-only chunks?
4. **H32 collisions:** Can multiple EBX/RES assets in a project produce the same 32-bit H32? The converter currently keeps the first asset for a hash key.
5. **Project format scope:** Are there other Studio FBPROJECT versions/records different from RSPROJT1 v2?
6. **FBMOD parity beyond one sample:** Do asset kinds, payload sharing, embedded screenshots, custom handlers, and legacy resources need more handling?
7. **Chunk ranges and special flag:** Are rangeStart/rangeEnd and AddToChunkBundle reproduced correctly for all texture/mesh chunks?
8. **Semantic equivalence:** More format-aware equivalence checks are needed before automatic reuse of same-name assets.
9. **Thumbnail metadata:** CDN ContentHash and some texture-header unknowns are not fully understood.
10. **Runtime verification:** A successful FBMOD parse/read-back does not prove game loading. Studio compilation and in-game testing remain separate stages.

## Recording new experiments

Record exact input files and builds, command line, output sizes, first differing byte offset, parsed entry/payload differences, source code/field layout explaining the difference, and whether the explanation was reproduced on other assets/files.

## Follow-up: marker implementation and latest source state (2026-11-29)

The current converter source now contains a guarded marker patch at absolute offset 0x2CD. It checks for the known bytes DD 4B 3E and replaces them with 5D 8B 30. This is an implementation fact, not a new Studio-parity test.

The prior parity measurements in this file pre-date at least some of the later H32/owner-bundle and marker changes. Do not treat the historical 271,085-byte size match or the historical two-chunk diff as the current final parity result. Rebuild the same FBPROJECT with Studio and the converter and rerun compare-fbmods from the current commit.

## New runtime symptom: detected by launcher, not rendered

**User-observed, 2026-11-29:** a new Claude-generated backport is detected by ReSkate Launcher, but the item is not rendering in game.

No FBMOD, FBPROJECT, current runtime log or in-game diagnostic from that Claude run was independently inspected in this review. The failure point is therefore unknown.

The upstream ReSkate item reader provides an important diagnostic boundary: it matches mod bundle names to bundles in the game's TOCs, requires Patch-backed entries, and reads added/changed item EBXs. It separately extracts item thumbnail data. The same code distinguishes AssetPaths type 1 morph preset, type 2 base mesh and type 3 appearance preset. Launcher detection can therefore be successful while later item collection, appearance BundleRefTable, geometry, texture or material resolution still fails.

Do not assume the marker patch is the cause of the rendering failure. It concerns FBMOD identification/parity at the file header and is separate from the correctness and availability of the cosmetic dependency graph.

Use discovery/15-runtime-item-discovery-vs-rendering.md for the diagnostic sequence. The first missing evidence is the exact Claude FBMOD/FBPROJECT and the current ReSkate.log section from the launch that attempted to load it.

