# Rust codebase

## Package and dependencies

The package is reskate-backporter, version 0.1.0, Rust edition 2024.

Main dependencies in Cargo.toml:

| Crate | Role |
|---|---|
| frostbite-formats | Frostbite containers, EBX, FBMOD, TOC, bundles, CAS, texture, MeshSet |
| primase-foundations | Shared byte, compression, and Oodle primitives |
| primase-core | Geometry, mesh, skeleton, semantic, and pass model types |
| primase-animation | Retargeting and animation/skin fitting primitives |
| primase-frostbite | Frostbite geometry conversion helpers |
| primase-reskate | ReSkate-specific identity/hash/skeleton/quickdrop helpers |
| primase-texcodec | Texture decoding and encoding |
| half | 16-bit floating-point values |
| serde / serde_json | Reports and index-cache serialization |

The game's Oodle DLL is supplied at runtime. It is not bundled with the repository.

## Source layout

### src/main.rs

The main executable contains:
- GlobalAssetIndex and LocatedAsset;
- index-cache serialization/restoration;
- Folder/Source setup;
- source/donor discovery;
- EBX and dependency-graph traversal;
- collection discovery and registration;
- ProjectAsset and the RSPROJT1 v2 reader/writer validation;
- resource remapping and asset comparison;
- texture, thumbnail, and preset processing;
- MeshSet retargeting and shape-target handling;
- command dispatch.

HashMap is used for lookup-heavy indexes. BTreeMap/BTreeSet are used where stable ordering or uniqueness is useful.

### src/bin/fbproject-to-fbmod.rs

The converter:
- validates the project magic/version/profile;
- parses EBX, RES, and chunk records;
- reconstructs an H32-to-asset lookup for chunk bundle inference;
- maps project records to frostbite_formats FBMOD types;
- CAS-encodes decoded payloads using the supplied Oodle library;
- writes and reads the FBMOD back before writing the destination.

Its current CLI requires input FBPROJECT, output FBMOD, and the Oodle DLL path after --.

### src/bin/compare-fbmods.rs

The comparator:
- reads both files as raw bytes;
- reports sizes, first differing offset, byte values, and hex context;
- parses both files when possible;
- compares metadata, entries, body fields, and payload arrays;
- prints CAS block codec/decoded/stored sizes for differing payloads.

The first-difference offset is a file offset. Structural comparison only explains the byte mismatch.

## Oodle boundary

The main executable and converter load the external DLL using Oodle::load(path, Version::V9). frostbite-formats accepts an Oodle handle supplied by its caller. The DLL is not shipped with these crates.

An Oodle-compressed CAS block cannot be decoded without the proper library. The FBMOD converter also needs Oodle to reproduce Studio's compressed payloads.

## Index cache

The main executable writes a binary envelope:
- 8-byte magic RSBIDX01;
- 4-byte little-endian cache version, currently 1;
- JSON-serialized IndexCache payload.

The cache stores the originating Data-folder path, GUID/name pairs, EBX path and basename maps, RES-ID map, chunk-GUID map, counts, and unread warnings. It stores manifest locations, not all decoded payload bytes.

A .bin input is treated as an index cache by the current CLI. The originating Data folder is reopened to read payloads. Cache freshness is not checked against game files: rebuild after a Data-folder update. Incompatible cache versions are rejected.

## Error handling

Most application-level functions return Result<_, Box<dyn Error>>. Checked try_from conversions are used where project fields or FBMOD fields are narrower than in-memory values.

The frostbite-formats library documents checked reads and strict parsing: truncated tables, unknown record kinds, invalid sizes, and out-of-range references are refused rather than guessed. Unknown fields whose meaning is not established are generally retained as stored.

## Build and run

Typical local commands:

    cargo check
    cargo build --release
    cargo run --release -- index <Data-folder> <oo2core_9_win64.dll> <cache.bin>
    cargo run --release -- compare <source> <ReSkate> <oo2core_9_win64.dll> <out> <source-item> <donor-item>
    cargo run --release --bin fbproject-to-fbmod -- <project.fbproject> <output.fbmod> <oo2core_9_win64.dll>
    cargo run --release --bin compare-fbmods -- <studio.fbmod> <converted.fbmod>

See [Commands and validation](12-commands-and-validation.md) for complete examples.

## Code ownership boundary

Do not route the main item pipeline through outfit-level Primase costume helpers without checking their assumptions. Those helpers are specialized for a costume FBMOD with a MeshSet and associated outfit assets. The current backporter uses them as reference material while applying transformations directly to ProjectAsset data.
