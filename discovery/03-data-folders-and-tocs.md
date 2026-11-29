# Frostbite Data folders, layout.toc, and superbundle TOCs

## Data-folder shape

A game Data folder is not a simple directory of loose EBX files. The reader works from a directory containing:
- layout.toc, which describes superbundles and install chunks;
- a Win32 directory containing superbundle .toc files and the CAS archives referenced by bundle regions;
- TOC bundle regions, which locate each bundle's binary manifest and asset payload files.

frostbite-formats::folder::Folder::open recursively scans Win32, discovers TOCs and CAS archive files, reads layout.toc, and builds the mappings needed to resolve stored file locations. The backporter does not guess a CAS archive path from an asset name.

## layout.toc

The format reader describes layout.toc as a native DB preceded by a TOC envelope. The typed Layout representation includes:
- superBundles: superbundle names the game loads; each name corresponds to a <name>.toc under the Data folder;
- installManifest.installChunks: install chunk IDs, archive directory names, persistent indexes, and the superbundles held by each install chunk;
- installGroups, excluded superbundles, platform, bundle format, and additional DB fields.

The install chunk's persistentIndex is the number embedded in a stored file-location identifier. It is used to find the directory containing the associated CAS archives.

## Superbundle versus bundle

These terms are related but not interchangeable.

- **Superbundle**: represented by a TOC file and its bundle/chunk indexes. Its name is usually path-like, such as Win32/items.
- **Bundle**: one named entry inside a superbundle TOC. It has a bundle region, a binary manifest, and asset payloads.
- **Chunk**: a globally identified payload, normally by a 16-byte GUID. It can be referenced by RES resources and MeshSet LOD records and can appear in bundle manifests or only in a TOC chunk table.
- **Install chunk**: a storage/install grouping used to locate CAS archives. It is not an asset chunk.

A superbundle can contain many bundles. A bundle can list many EBX documents, RES resources, and chunks. The storage Loc used by a file table points into an install chunk/archive; it does not identify the bundle by itself.

## Base and Patch locations

The TOC location structure is:

    Loc { patch: bool, chunk: u32, archive: u16 }

The Loc is encoded in a 64-bit identifier:
- bits 0..16: archive number;
- bits 16..48: install-chunk number;
- bits 48..56: base/Patch flag (0 base, 1 Patch);
- bits 56..64: reserved and expected to be zero by this reader.

The exact implementation uses the little-endian byte representation to decode/encode the identifier. A Patch TOC can override selected base bundles/chunks for the same superbundle name.

## TOC envelope and contents

The frostbite-formats TOC module documents:
- a 0x22C-byte envelope before the TOC's own data;
- a big-endian header;
- a bundle table and a chunk table;
- perfect-hash tables for bundle names and chunk GUIDs;
- flags:
  - HAS_BASE_BUNDLES (1): the Patch TOC retains base bundles not overridden by patch entries;
  - HAS_BASE_CHUNKS (2): the Patch TOC retains base chunks not overridden by patch entries;
  - HUFFMAN_NAMES (4): bundle names are Huffman-coded, as observed in base-game TOCs.

The supported samples have Huffman-coded names in base-game TOCs. Patch TOCs written by the format writer use plain strings.

## TOC chunk table

A TOC chunk row carries a GUID in the byte order used by bundle manifests and a file location/stored size, or a removed marker. The TOC stores the GUID in reversed byte order relative to the bundle chunk table representation. Normalize before comparing text or raw bytes from different layers.

Some chunks occur in TOC chunk tables but not any bundle manifest. The backporter adds synthetic index rows for these as __toc_chunk__ with index usize::MAX. This allows discovery/read but does not provide all metadata available from a real manifest row. If the same chunk also has a real bundle-manifest entry, that entry is preferred for logical offset, logical size, and first-mip metadata.

## Reading strategy

1. Open layout.toc and resolve install-chunk directories.
2. Enumerate superbundle TOCs under Win32.
3. Parse each TOC's bundle/chunk lookup tables.
4. Read each bundle region.
5. Read the bundle manifest located through that region.
6. Resolve EBX/RES/chunk manifest rows to file-table entries.
7. Resolve each file-table location to a CAS archive, offset, and stored size.
8. Decode CAS only when an operation needs the payload.

## References

- frostbite-formats/src/layout.rs
- frostbite-formats/src/folder.rs
- frostbite-formats/src/toc.rs
