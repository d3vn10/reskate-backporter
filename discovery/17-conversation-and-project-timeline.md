# Conversation and project timeline

**Purpose:** transfer the durable history of the ReSkate, Frostbite, Primase and asset-dumper work into a form another assistant can continue using.

## Coverage note

This is a structured reconstruction from available conversation summaries, saved conversation artifacts, repository state and generated reports. It is not a verbatim export of every message in every historical chat. The indexed artifacts preserve substantial code, logs, reports and development notes, but some old conversations are represented only by summaries. Where a result was not reproduced or its artifact is missing, the uncertainty is stated.

## Project threads

### ReSkate source consolidation and build integration

The ReSkate project work involved maintaining a fork/source tree and comparing upstream ReSkate, ReSkatePlus and Animator Studio snapshots.

Key durable decisions:
- Maintain separate stable and integration branches rather than continuously moving the stable branch.
- For major upstream changes, compare exact source snapshots and commits rather than copying whole directories.
- Use the ReSkate build system and CMake source registration deliberately; changes to CMakeLists and cmake/Core.cmake, Runtime.cmake and Features.cmake must be merged along with new source files.
- The user's ReSkatePlus source has been used for runtime/launcher work, while Dingo-Shenanigans/ReSkate is the upstream comparison point.
- A saved file map compares 11 local snapshots. It identifies likely donors for the per-item chooser, Animator Studio, outfit shuffler and dumper, but explicitly is not a complete source archive.

A prior source map identified:
- per-item chooser UI and persistence from the choose-items snapshot;
- expanded Animator Studio from an Animator Studio source snapshot, with a 55-joint editor rather than the older 25-joint variant;
- outfit shuffle code from the ReSkatePlus source snapshot, with integration across native cosmetic application and multiplayer session/menu files;
- the more advanced dump/mesh-export implementation from a later Animator Studio root snapshot.

These are candidate donor mappings. Preserve the integration contracts and tests when porting; do not replace entire directories on the strength of a file-name match.

### Asset dumper and mesh-export history (2026-11-01 saved conversation)

The asset-dumper work added or discussed:
- .gameguid.ebx companion output for every dumped EBX;
- replacement assets get the original game file GUID in the companion file;
- new assets keep their own GUID in an identity companion;
- item-oriented grouping in the launcher Assets panel, with each BaseItemAsset as an item root and its supporting assets linked through dependency metadata;
- disabling an item should disable its dependent EBX/RES/chunk assets;
- shared assets remain enabled when another enabled item still depends on them;
- disabled item GUIDs were removed from DelMarItemCollectionAsset item lists during merge.

The saved transcript says the Release build completed for the dumper changes. It also says regression tests and full UI verification were not all completed at that point.

The GLB exporter evolved from a placeholder:
1. add a GLB writer and static/skinned mesh vertex decoding;
2. support static mesh headers as well as skinned layouts;
3. export positions/indices;
4. add UV0/UV1;
5. compute smooth area-weighted normals when stored normals were not present in checked layouts.

Open limitations recorded:
- usage 52 was not conclusively identified;
- tangents and vertex colors were not fully exported;
- the user observed the resulting GLBs opening in Blender but rotated 90 degrees forward and far off-center;
- no final transform correction or geometry round-trip importer was verified in the saved notes.

This geometry-export work is separate from the present new-item backport pipeline, but useful if a newly backported item requires actual new geometry rather than a compatible ReSkate donor mesh.

### ReSkate snapshot inventory and version research (2026-11-08 artifacts)

A large manifest/diff artifact records source trees for:
- reSk8Plus;
- ReSkate;
- Animator Studio source and copies;
- ReSkatePlus launcher;
- ReSkateStudio-MIA variants;
- ReSkate main;
- choose-items snapshot.

Reported diff totals:
- 2,456 content-difference patches;
- 838 whitespace-only comparisons;
- 39 unique paths.

The source map warns that the archive did not contain full bytes for all identical files, so it cannot prove every dependency/call relationship.

A captured ReSkate log from 2026-11-07 shows ReSkate release v2.1.4-2 and a successful example built-in mod merge. The log records referenced bundle chunks accompanying mesh/texture additions, added chunks following assets into other mods' superbundles, and modified assets being applied to other mods' copies. This is evidence that the ReSkate merge system has explicit chunk placement and copy-propagation behavior. It is not evidence that a separate cosmetic FBMOD is correct.

### Runtime fingerprinting and executable analysis (2026-11-13 artifacts)

The skate-fingerprinter work includes build-specific runtime headers and RVA/fingerprint research. Ghidra and BinExport were used to analyze a large game executable. A saved RVA sweep contains a large candidate list, but a candidate RVA is not a validated callable function or stable address.

Keep runtime reverse-engineering claims separate from Frostbite file-format claims. A function address only applies to the exact executable fingerprint until its signature/contract has been revalidated.

### Primase / Frostbite asset extraction work

The user worked in a local Primase repository and on Frostbite Data extraction:
- index the Data tree and TOCs;
- build asset indexes for bundle/manifests;
- use Oodle V9 from the game installation;
- inspect EBX and resource relationships;
- export selected MeshSets/rails rather than bulk decoding every 2D texture.

Known local paths from the saved context:
- Primase working tree: C:\Users\devan\source\repos\primase
- Data: G:\ReSkatePlus\Data
- Oodle: G:\ReSkatePlus\oo2core_9_win64.dll
- a separate game Data path under G:\SteamLibrary\steamapps\common\Skate\Data

A rail export test used MeshSet ID 6336790010165119179 and produced exports/curvedroundrailangledtall.glb. The Primase/Frostbite toolchain successfully compiled the export_rail path. Further details and limitations are in 18-primase-and-asset-extraction.md.

### Donor dependency graph and Dickies test item (2026-11-27 artifacts)

A Rust diagnostic project named reskate-donor-probe was used to inspect the known Dickies Tight Crop Baseball item and construct a recursive, machine-readable dependency graph.

Target:

    items/cust_tops/own_topshirt_dickies_croptightbaseball_00002

The scan found one target EBX in Win32/items.toc and the bundle:

    win32/characters/customization/configs/cas_main_sharedbundle

Its root type is DelMarBaseItemAsset and file GUID:

    617dcd6a-7388-42bb-bd11-ee7f1454b524

Its DelMarCustomizationItemData AssetPaths included:
- type 1: Gen_Shirt_CropTightBaseball_complex_dmPreset
- type 3: Dickies_Shirt_CropTightBaseball_00002_AP

Its direct imports were:
- thumbnail/cdn/img_own_topshirt_dickies_croptightbaseball_00002_lrg
- thumbnail/cdn/img_own_topshirt_dickies_croptightbaseball_00002
- items/cust_tops/cust_tops

The direct imports are only the first layer. The recursive graph follows external EBX imports, AssetPaths, RES references, MeshSet geometry chunks and texture pixel chunks.

The probe is structural: it does not clone, remap or register assets. Its donor_probe.fbmod is an inspection artifact that replaces the donor at its original path; it is not a standalone new cosmetic.

### Backporter FBPROJECT/FBMOD serialization work (2026-11-27 to 2026-11-29)

The active Rust backporter evolved toward:
- indexing source and ReSkate Data separately;
- tracing imports and resource references;
- comparing source cosmetic EBXs to a ReSkate donor;
- reusing ReSkate assets only when structural checks support it;
- extracting assets absent from ReSkate;
- retargeting MeshSet references;
- rebuilding thumbnail Texture resources;
- rewiring appearance-preset textures;
- removing source-only texture dependencies once references are redirected;
- repairing known malformed appearance-preset type-info pointer slots;
- updating the ReSkate item collection;
- merging the appearance-preset BundleRefTable;
- writing an editable FBPROJECT;
- compiling through ReSkate Studio or the backporter's converter;
- comparing the two FBMODs.

A temporary plan to use Primase costume FBMOD helpers was abandoned for one operation. Primase morph neutralisation required exactly one MeshSet in its FBMOD input, but the dependency graph reused an existing ReSkate MeshSet, so the generated project had zero new MeshSets. The helper failed with "A costume FBMOD must contain exactly one MeshSet resource, found 0." The implementation was changed to operate directly on the ProjectAsset collection and only touch shape-target chunks when mesh retargeting actually changes a MeshSet.

The FBPROJECT reader/writer also had two format corrections:
- logical_size and H32 are two separate u32 values, not one u64;
- the chunk GUID is stored in the second GUID slot, with the EBX GUID in the first slot; RES records leave both GUID slots zero.

These were corrected in the converter/writer based on observed project records.

### FBMOD parity experiments

For the pink Dickies FBMOD:
- raw CAS payloads produced a 910,116-byte backport versus Studio's 271,085 bytes;
- after using Oodle CAS compression, both measured 271,085 bytes;
- the first differing offset was 0x2CD;
- structural comparison found two ChunkInfo.added_bundles differences; the rest of the parsed fields and payloads reported equal for that comparison.

The old backport hash 0x6285469D was the FNV-like result of hashing the generic win32/items string. Studio used 0x1C3E4BDD. The exact name/semantic owner behind Studio's hash was not initially understood.

Later source changes attempted to derive chunk H32 from the owning EBX/RES asset path and to populate added_bundles from the owner plus explicit chunk bundle references. The saved notes explicitly say those changes needed a new user-run parity comparison.

The current converter source also contains a guarded three-byte marker update at offset 0x2CD. Treat this as a source-level implementation detail, not proof the full file is now identical to Studio. A fresh same-project Studio-vs-converter comparison is still required.

### Current situation (2026-11-29)

The user reports that Claude has backported an item and ReSkate Launcher detects it, but it is not rendering in game.

This is now the immediate investigation. The next milestone is not "make the launcher see it"; that has reportedly happened. The next milestone is to determine exactly how far the item travels:
- launcher scan;
- runtime merge accepted;
- in-game catalog entry;
- equip/select;
- preset resolution;
- geometry/material rendering.

See 15-runtime-item-discovery-vs-rendering.md for the source-level loader rules and diagnosis steps.

## Useful saved artifact names

- ReSkate-file-map.md: 11-snapshot source/diff map.
- Pasted text(20261101-132509).txt: asset dumper, GUID variants, GLB writer, metadata and item-grouping history.
- Pasted text(20261108-094528).txt: large source-tree file inventory snapshots.
- Pasted text(20261113-074737).txt: runtime fingerprint/RVA sweep output.
- Pasted text(20261127-161122).txt: Dickies donor dependency scan output.
- Pasted text(20261127-163256).txt: EBX/dependency graph source and report snippets.
- Pasted text(20261127-164554).txt: donor-probe Rust source.
- out/scan_summary.txt, out/backport_comparison.txt, out/item_collection_registration.txt and out/bundle-ref-inspection/: generated backporter evidence.

When using these artifacts, verify current contents and commit state. A saved code excerpt may predate the current repository.
