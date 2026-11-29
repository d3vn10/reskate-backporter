# Primase, Frostbite extraction and asset-dumper research

**Purpose:** preserve the related toolchain work that feeds the backporter: Primase crates, Frostbite Data indexing, Oodle decoding, donor inspection, and MeshSet/texture export.

## Toolchain relationship

The active backporter and the earlier donor probe use Rust crates from two related families:

### frostbite-formats

Used in the backporter and donor probe for format-oriented operations such as:
- Data folder / TOC scanning;
- bundle manifest listings;
- EBX read/write and pointer/resource interpretation;
- RES resource extraction;
- Texture header parsing;
- MeshSet parsing;
- chunk GUID matching;
- FBMOD parsing and serialization.

The project currently depends on frostbite-formats 0.3.x. Treat its readers as scoped to the supported Skate (2025) data and the ReSkate Studio format variants that were tested. It is not a promise of broad support for other Frostbite games.

### Primase crates

The active backporter Cargo.toml references:
- primase-core 0.2
- primase-animation 0.2
- primase-frostbite 0.2
- primase-reskate 0.2
- primase-texcodec 0.2
- primase-foundations 0.3

The donor probe uses primase-reskate 0.2 and primase-foundations 0.3.1 with the compression feature.

The names and imports show the division of responsibility, but do not infer undocumented API guarantees from crate names alone. Inspect the exact crate source/version before reusing a function. In saved code, the donor probe calls primase-foundations::compress::oodle::Oodle and primase-reskate::write::quickdrop::{bundle_hash, GAME_VERSION, PROFILE}.

### reskate_cli

The Studio+ repository README describes the ReSkate Studio engine files as reskate_cli.exe plus a Native folder. Studio+ invokes this engine for project/mod building and other asset operations. It is an alternative authoring/build tool, not a Rust crate dependency of the backporter.

## Local working paths recovered from previous work

These are paths from the user's saved working context, not paths assumed to exist in another environment:

- Primase source tree: C:\Users\devan\source\repos\primase
- ReSkatePlus Data: G:\ReSkatePlus\Data
- Oodle DLL: G:\ReSkatePlus\oo2core_9_win64.dll
- Steam game Data: G:\SteamLibrary\steamapps\common\Skate\Data
- bam_levelroot index: G:\SteamLibrary\steamapps\common\Skate\Data\primase_asset_index

The exact installed game, ReSkate and source Data folders must be recorded for every reproducible scan. Never mix indexes created from separate Data folders.

## Oodle dependency

The tooling loads the Oodle DLL supplied from the game installation. The donor probe explicitly loads Oodle version V9 through primase-foundations. The backporter also takes an explicit Oodle DLL path.

This establishes how the tool expects to decode/encode the tested CAS blocks. It does not establish that arbitrary Oodle builds or other Frostbite compression settings are interchangeable.

## Indexed Data sets

Saved output from earlier Primase indexing recorded:

| Index | Bundles | Entries |
|---|---:|---:|
| buildkititems | 531 | 138,576 |
| bam_levelroot | 1,857 | 462,272 |

These are counts from the recorded index run, not guaranteed counts for every later game build or Data folder.

The user intentionally avoided decoding every 2D texture because of disk-space constraints. The workflow preference was to index first and selectively decode only needed assets.

## Selected MeshSet / rail export test

A recorded export_rail experiment used:
- TOC: Win32/buildkititems.toc
- MeshSet resource ID: 6336790010165119179
- Bundle: win32/items/bkrails/own_bkrails_generic_curvedroundrailangledtall_00002_ecs.3518682149_bundle
- Output: exports/curvedroundrailangledtall.glb

The material/shader lookup run reported 2,759 depots and 61,989 program rows / 61,989 texture-set rows. Four materials were bound and 13 textures were exported. The export_rail cargo check --release path succeeded.

This proved the selected export path compiled and produced the recorded GLB output. It did not prove that all rails or all geometry types export correctly, nor that the output was ready to round-trip into the game.

## Donor dependency probe

A separate small Rust tool was described in saved material as reskate-donor-probe. It is a diagnostic utility, not the backporter and not the actual cosmetic creation pipeline.

Its scan procedure:
1. open the supplied Data folder;
2. load the supplied Oodle V9 DLL;
3. scan TOCs and readable bundle manifests;
4. build global indexes for EBX file GUID/name, paths/basenames, RES IDs and chunk GUIDs;
5. load exactly one selected target EBX;
6. follow external EBX imports, including imports with zero decoded structured pointer uses;
7. follow DelMarCustomizationItemData.AssetPaths;
8. follow decoded Resource values and raw EFIX resource-reference slots;
9. parse Texture headers and MeshSet resources;
10. follow Texture pixel-chunk and MeshSet geometry-chunk GUIDs;
11. emit text, JSON and DOT graph outputs.

Its documented graph has a 10,000-node safety cap and default EBX recursion depth 5. Resource/chunk edges can extend beyond the EBX depth cap.

The generated donor_probe.fbmod replaces the selected donor EBX in its original bundle. It is explicitly described as an inspection artifact, not a deployable new item.

### Important donor-probe semantics

- EBX nodes are identified by file GUID.
- EBX imports carry a file GUID and a class/instance GUID relationship.
- RES nodes are identified by resource type and resource ID.
- Chunk nodes are identified by GUID.
- AssetPath edges are strings plus AssetTypeId, not EBX imports.
- MeshSet LODs point to geometry chunks.
- Texture headers point to pixel chunks.
- Multiple bundle locations may hold the same resource ID or chunk GUID.
- The tool records ambiguous candidates rather than silently selecting one.

A graph can be structurally complete while an asset is still not semantically interchangeable with a donor.

## Costume-specific Primase helpers and why the backporter bypassed one

Prior work explored Primase's costume donor helpers, including functions described as read_donor and texture_asset, for donor textures and thumbnail processing.

One attempted mesh/morph step failed because the helper's morph neutralise path required exactly one MeshSet in the FBMOD. The backporter reused a ReSkate MeshSet, so the FBPROJECT could contain zero MeshSet resources of its own. The helper rejected the project with a message equivalent to "A costume FBMOD must contain exactly one MeshSet resource, found 0."

The implementation was changed to operate directly on the backporter's ProjectAsset list and only neutralize shape-target chunks when a mesh retarget actually occurred.

This is an important design lesson: helpers written for a self-contained costume FBMOD may impose assumptions that do not hold when a backport project deliberately reuses base-game resources.

## Asset extraction and geometry export history

The related C++ ReSkate asset dumper was developed in parallel. Saved notes record:
- EBX dumps with original and mod GUID information;
- .gameguid.ebx companion files for every exported EBX;
- item-centric dependency grouping in the launcher Assets panel;
- GLB output for each MeshSet LOD;
- support for static and skinned mesh layouts;
- positions, indices, UV0 and UV1 in exported GLBs;
- computed smooth area-weighted normals for layouts without decoded normal data.

The same historical notes record unresolved limitations:
- usage 52 was not conclusively decoded;
- vertex colors and tangents were not fully represented;
- early GLBs opened in Blender rotated about 90 degrees forward and were significantly off-center;
- the coordinate transform was not shown as finally corrected;
- a successful C++ build did not always mean a real mesh had been tested.

Do not describe the exporter as a verified mesh round-tripper. The evidence only supports a partial extraction/export path.

## Practical use in the current backport

Use the donor probe and Primase/Frostbite readers to answer specific questions:
- Does the item EBX reference this asset by import or by AssetPath?
- What is the real RES ID and resource type?
- Which manifest(s) contain the RES?
- What chunk GUID does the Texture or MeshSet header reference?
- Does the chunk exist in the same bundle, another bundle, or a TOC/superbundle chunk list?
- Are there duplicate locations and differing metadata?
- Is the target a donor candidate or an exact structural/semantic match?

Do not decode everything pre-emptively. Start with the target item, recurse its graph, and decode the actual geometry/texture payload only when needed to prove a reference or compatibility claim.
