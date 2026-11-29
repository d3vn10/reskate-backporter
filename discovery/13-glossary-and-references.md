# Glossary and source references

## Glossary

| Term | Meaning in this work |
|---|---|
| Asset | EBX document, RES resource, or chunk represented in a manifest/project/mod |
| Base | Original game content referenced by base TOCs and CAS archives |
| Patch | Added/replaced content stored as a Patch location and described by Patch TOCs |
| Data folder | Directory containing layout.toc and Win32 |
| layout.toc | Native DB describing superbundles, install chunks, archive directories, and layout metadata |
| Superbundle | Top-level TOC and its named bundles/chunks |
| Bundle | Named asset container inside a superbundle TOC |
| Install chunk | Storage/install grouping mapping to a CAS archive directory through persistentIndex |
| TOC | Table-of-contents file describing bundles, regions, and chunk locations for a superbundle |
| Bundle region | File table locating a manifest and stored asset bytes |
| Manifest | Bundle metadata rows for EBX, RES, and chunks plus chunk metadata |
| CAS | Block-framed compressed payload stream stored in CAS archives and FBMOD payloads |
| EBX | Structured document with instances, types, imports, fields, pointers, and fixups |
| RES | Resource payload identified by resource type and 64-bit resource ID |
| Chunk | GUID-identified payload, often referenced by a resource or MeshSet LOD |
| MeshSet | RES resource describing LODs, sections, materials, and geometry chunk references |
| LOD | Level of detail, typically with a geometry chunk |
| BundleRefTable | ReSkate resource mapping appearance-preset paths/hashes to bundle indexes |
| H32 | 32-bit project-loader lookup hash connecting a chunk to an EBX/RES asset by asset name |
| FBPROJECT | Editable ReSkate Studio project; this repository's writer uses RSPROJT1 v2 |
| FBMOD | Compiled Frosty/ReSkate mod file; this work targets the ReSkate Studio v6 variant |
| Donor | Existing ReSkate cosmetic used as a reference for target-compatible assets/structures |
| Source | Installation from which the cosmetic is being backported |

## Backporter source

- Repository: https://github.com/d3vn10/reskate-backporter
- Main implementation: https://github.com/d3vn10/reskate-backporter/blob/main/src/main.rs
- FBPROJECT converter: https://github.com/d3vn10/reskate-backporter/blob/main/src/bin/fbproject-to-fbmod.rs
- FBMOD comparator: https://github.com/d3vn10/reskate-backporter/blob/main/src/bin/compare-fbmods.rs
- User-facing README: https://github.com/d3vn10/reskate-backporter/blob/main/README.md

## frostbite-formats

The frostbite-formats crate describes itself as targeting *skate.* (2025) data and the ReSkate Studio files it has tested. It explicitly says other Frostbite titles are not assumed to match.

- Repository: https://github.com/Kalmarv/frostbite-formats
- Library overview: https://github.com/Kalmarv/frostbite-formats/blob/main/src/lib.rs
- TOC: https://github.com/Kalmarv/frostbite-formats/blob/main/src/toc.rs
- Bundle/manifest: https://github.com/Kalmarv/frostbite-formats/blob/main/src/bundle.rs
- CAS: https://github.com/Kalmarv/frostbite-formats/blob/main/src/cas.rs
- EBX: https://github.com/Kalmarv/frostbite-formats/tree/main/src/ebx
- Folder/archive access: https://github.com/Kalmarv/frostbite-formats/blob/main/src/folder.rs
- Listing: https://github.com/Kalmarv/frostbite-formats/blob/main/src/listing.rs
- Layout: https://github.com/Kalmarv/frostbite-formats/blob/main/src/layout.rs
- FBMOD: https://github.com/Kalmarv/frostbite-formats/blob/main/src/fbmod.rs
- MeshSet: https://github.com/Kalmarv/frostbite-formats/blob/main/src/meshset.rs
- Texture: https://github.com/Kalmarv/frostbite-formats/blob/main/src/texture.rs

## Primase ReSkate reference code

- ReSkate-specific helpers: https://github.com/Kalmarv/primase/tree/main/worlds/reskate/src
- Costume asset donor helper: https://github.com/Kalmarv/primase/blob/main/worlds/reskate/src/costume/asset.rs
- Costume textures: https://github.com/Kalmarv/primase/blob/main/worlds/reskate/src/costume/textures.rs
- Costume presets: https://github.com/Kalmarv/primase/blob/main/worlds/reskate/src/costume/presets.rs
- Costume thumbnails: https://github.com/Kalmarv/primase/blob/main/worlds/reskate/src/costume/thumbnail.rs
- Costume shape targets: https://github.com/Kalmarv/primase/blob/main/worlds/reskate/src/costume/morphs.rs
- Quickdrop helpers: https://github.com/Kalmarv/primase/blob/main/worlds/reskate/src/write/quickdrop.rs

These costume helpers are reference implementations for outfit-level workflows. The backporter's current pipeline is direct-to-FBPROJECT and does not call them for its main item asset processing.

## ReSkate source

- Repository: https://github.com/Dingo-Shenanigans/ReSkate
- Binary bundle implementation: https://github.com/Dingo-Shenanigans/ReSkate/blob/main/Engine/Resource/binary_bundle.cpp
- BundleRefTable: https://github.com/Dingo-Shenanigans/ReSkate/blob/main/Engine/Resource/bundle_ref_table.cpp
- EBX: Engine/Resource/ebx_document.cpp, ebx_writer.cpp, ebx_merge.cpp in the same repository.

## Frosty project/mod reference

The following FrostyToolsuite sources were inspected for project loading, H32 behavior, chunk-bundle assignment, and FBMOD writing. They are reference sources; the backporter does not embed FrostyToolsuite code.

Pinned reference commit: e400dcb283ad743071263ea7b34ff86780ffe910.

- Project loading and H32 map: https://github.com/CadeEvs/FrostyToolsuite/blob/e400dcb283ad743071263ea7b34ff86780ffe910/FrostyPlugin/FrostyProject.cs
- FBMOD writer: https://github.com/CadeEvs/FrostyToolsuite/blob/e400dcb283ad743071263ea7b34ff86780ffe910/FrostyPlugin/IO/FrostyModWriter.cs
- Chunk resource: https://github.com/CadeEvs/FrostyToolsuite/blob/e400dcb283ad743071263ea7b34ff86780ffe910/FrostyPlugin/Mod/ChunkResource.cs
- Common resource fields and bundle hashes: https://github.com/CadeEvs/FrostyToolsuite/blob/e400dcb283ad743071263ea7b34ff86780ffe910/FrostyPlugin/Mod/BaseModResource.cs
- RES resource: https://github.com/CadeEvs/FrostyToolsuite/blob/e400dcb283ad743071263ea7b34ff86780ffe910/FrostyPlugin/Mod/ResResource.cs
- Asset manager chunk behavior: https://github.com/CadeEvs/FrostyToolsuite/blob/e400dcb283ad743071263ea7b34ff86780ffe910/FrostySdk/Managers/AssetManager.cs
- FNV1 hash implementation: https://github.com/CadeEvs/FrostyToolsuite/blob/e400dcb283ad743071263ea7b34ff86780ffe910/FrostyHash/fnv.cpp

## Reference discipline

External source code establishes specific field layouts and loader/writer behavior but is not an official specification for every Studio version. Record build/version and verify fields whose parity matters against actual Studio-produced files.
