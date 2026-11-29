# FBPROJECT and ReSkate Studio behavior

## Two related but distinct things

Keep separate:

1. The backporter's own RSPROJT1 version-2 FBPROJECT byte schema, written by write_fbproject and read by fbproject-to-fbmod.
2. The project-loader behavior used by ReSkate Studio/Frosty when project assets enter the asset manager and are written as FBMOD.

The backporter schema is implemented in src/main.rs. The converter assumes that exact schema. It is not a general-purpose parser for every historical Frosty/ReSkate .fbproject version.

The writer uses magic RSPROJT1, version 2, profile Skate, and game version 625200.

## RSPROJT1 v2 header

The writer serializes:
1. 8-byte magic RSPROJT1;
2. u32 version 2;
3. u32-length-prefixed profile string;
4. u32 game version;
5. six length-prefixed strings: title, author, category, mod version, description, link;
6. 40 reserved bytes (currently zero);
7. u32 project asset count.

Project strings use a little-endian u32 byte length followed by UTF-8 bytes. This differs from the zero-terminated strings used in FBMOD entry records.

## Asset record

Each record is serialized in this order:

| Field | Encoding |
|---|---|
| raw kind/flags | u32; low byte is kind, bit 0x100 means added |
| name | length-prefixed UTF-8 |
| user data | length-prefixed UTF-8 |
| resource type | u32 |
| resource ID | u64 |
| RES metadata length | u64 |
| RES metadata | that many bytes |
| first GUID slot | 16 bytes |
| chunk GUID slot | 16 bytes |
| range start | u32 |
| range end | u32 |
| logical offset | u32 |
| logical size | u32 |
| H32 | u32 |
| first mip | i32 |
| bundles | count u32, then length-prefixed strings |
| superbundles | count u32, then length-prefixed strings |
| links | count u32, then length-prefixed strings |
| reserved/flag byte | u8, currently zero |
| payload length | u64 |
| payload | that many decoded bytes |

Known kinds:
- 1: EBX;
- 2: RES;
- 3: chunk.

The writer stores EBX GUID in the first GUID slot, chunk GUID in the second, and zeroes both for RES. For a chunk, the second slot is the identifier the converter uses. Earlier backporter output duplicated a chunk GUID in both slots; the converter accepts that older form too.

For non-RES records, resource type, resource ID, and RES metadata are zero/empty. Chunk metadata fields are defaulted for EBX/RES.

The chunk metadata region is six separate 32-bit fields (rangeStart, rangeEnd, logicalOffset, logicalSize, H32, firstMip). The earlier u64 logical_size parse was wrong because it combined logical_size and H32.

## Project string lists

The backporter schema carries bundles, superbundles, and links independently.

In the current pipeline:
- bundles identifies bundle associations used by the project asset;
- superbundles is retained as a separate TOC/superbundle association list, especially for chunk placement;
- links records outgoing graph relationships and is refreshed before writing.

These backporter project fields should not be assumed to map one-to-one to a single FBMOD entry field. The converter interprets them by asset kind and the Studio project-loader behavior.

## Studio project-loading behavior relevant to chunks

The linked Frosty project-loader reference provides a concrete model of H32 behavior:

1. While loading EBX records, it resolves the named EBX entry and adds a map entry keyed by Fnv1.HashString(entry.Name).
2. It does the same for RES records.
3. The map value is the asset-manager entry, which knows its existing bundle memberships.
4. When a project chunk is not already known and is marked modified, the loader creates a new chunk entry and assigns its H32.
5. If the H32 map contains the key, it calls AddToBundle for every bundle in the matching EBX/RES entry's Bundles.
6. It then appends the explicitly listed project chunk bundles to the chunk's AddedBundles.
7. The FBMOD writer serializes the chunk's AddedBundles into ChunkInfo.added_bundles and writes chunk fields including H32 and firstMip.

The H32 map uses Fnv1.HashString(entry.Name). Frosty's implementation hashes UTF-8 bytes with seed 5381 and, for each byte, hash = hash * 33 XOR byte. BaseModResource.AddBundle hashes lowercase bundle names with the same FNV1-style algorithm.

This is why H32 is not a bundle hash, chunk hash, or generic checksum. It is a lookup key linking a chunk to an EBX/RES asset by asset name in this project-loading path.

## Current converter strategy

fbproject-to-fbmod now:
- hashes each asset's project bundle names (`bundle_hash`: lowercase XOR djb2) into the common entry bundle list, chunks included;
- for chunks, maps project superbundle `win32/items` to added_bundles `[0x1C3E4BDD]` (constant observed in all Studio references) and refuses other superbundles;
- does not inherit bundles from the H32-linked owner asset (the earlier model, disproved by the reference FBMODs; see doc 11).

The main FBPROJECT writer calculates a chunk H32 from the owning RES parent's asset path when the graph identifies one.

This is a working reproduction of the observed loader flow, not yet proven parity. See the experiments document for the required retest.

## What is not claimed

- RSPROJT1 v2 is not asserted to be a universal .fbproject specification.
- Every chunk is not assumed to have exactly one owning resource.
- H32 collisions are possible. The converter currently keeps the first project EBX/RES inserted for a hash key.
- Project bundle names, base-game bundle memberships, and added bundles are not the same concept.
- A converter output is not identical to Studio until the byte comparator reports IDENTICAL.

## References

- Backporter src/main.rs: write_fbproject, validate_fbproject, project_asset_name_hash, graph_asset_to_project.
- Backporter src/bin/fbproject-to-fbmod.rs: read_project, project_to_fbmod, studio_superbundle_hash, add_oodle_payload.
- Frosty reference pinned commit e400dcb283ad743071263ea7b34ff86780ffe910: FrostyProject.cs, FrostyModWriter.cs, BaseModResource.cs, ChunkResource.cs.
- frostbite-formats/src/fbmod.rs
