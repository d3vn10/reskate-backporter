# Bundles, manifests, file regions, and CAS

## Bundle region

A TOC bundle entry includes a bundle name and inline bytes of a bundle region. The region is a file table describing where the bundle's files live.

frostbite-formats::bundle::read_region parses:
- an optional inline manifest range;
- a file-table range;
- a file count;
- entries containing a stored file offset and stored size;
- a location identifier that can be repeated or changed as the table proceeds.

The writer emits 8-byte location identifiers and marks whether the location changed from the preceding record. The reader also handles a compact older location representation found in supported data.

The file table order matches the binary manifest's asset order: manifest file first when it is not inline, then EBX documents, then RES resources, then chunks. listing::Bundle uses those counts to map a manifest row to its file-table row.

## Binary bundle manifest

A bundle manifest contains metadata, not all asset payload bytes. It names and describes the assets in the bundle. The supported model contains EBX rows, RES rows, chunk rows, and a chunk metadata DB.

### EBX row

An EBX row names the document path and stores SHA-1 and decoded/original size. The document bytes are in a CAS file selected by the region's file table.

### RES row

A RES row includes resource name, resource type ID, 64-bit resource ID, 16-byte resource metadata, SHA-1, and decoded/original size.

The resource ID is the principal identifier used to find a RES payload from an EBX ResourceRef. Type is retained because the same numeric ID should not be treated as sufficient if a future build reuses an ID across types.

### Chunk row

A chunk row identifies its data by GUID rather than path. It also contains SHA-1, stored/decoded range size, logical offset, and logical size.

Logical offset is where the stored range begins inside the logical chunk. The format reader's Asset::chunk_size() returns logical_offset + logical_size for the whole logical chunk. FBMOD ChunkInfo.logical_size is a 32-bit field, not an arbitrary u64.

### Chunk metadata DB

Chunk metadata rows can carry a firstMip value or another typed structure. The backporter reads FirstMip from the ChunkMetaBody when present and otherwise uses -1. Do not assume every row has the same body. The format reader models recognized DB shapes and refuses unknown layouts rather than guessing.

## CAS archive payloads

CAS is a stream of independent blocks. The frostbite-formats cas::blocks reader treats each block as an 8-byte header followed by exactly the stored payload size.

For supported framing:
- byte 0 is a required zero dictionary/reserved field;
- bytes 1..3 hold decoded block size as big-endian 24-bit;
- byte 4 holds codec ID (top bit reserved);
- byte 5 high nibble is the block flags nibble, expected to be 7 by this reader;
- byte 5 low nibble and bytes 6..7 together hold stored payload size;
- current writer policy uses decoded blocks up to 64 KiB.

Codec IDs recognized by the decoder include raw (0), zlib (2), LZ4 (9), Zstandard (0x0F, currently refused because a dictionary may be needed), and Oodle kinds (0x11, 0x15, 0x19). Oodle decoding requires a caller-provided Oodle handle.

## Oodle encoding policy used by the FBMOD converter

The CAS compressor in frostbite-formats uses:
- independent 64 KiB blocks;
- Oodle Kraken level 4 through the supplied Oodle handle;
- Oodle codec 0x11 when compressed data is smaller;
- raw codec 0 when compression is not smaller;
- one empty raw block for empty input.

This policy was added because the first converter used only raw CAS blocks. For the Dickies Tight Crop Pink sample, that created a 910,116-byte FBMOD while Studio's file was 271,085 bytes. After switching to the Oodle CAS compressor, both files were 271,085 bytes. Equal length did not mean exact equality; the next comparison isolated two chunk metadata differences.

## Distinctions

- **Manifest size**: decoded/original asset size in a manifest.
- **File-table size**: stored size of an entry in CAS.
- **CAS decoded size**: uncompressed bytes in an individual CAS block.
- **Chunk logical size**: decoded size of a chunk range, not necessarily the whole logical chunk if logical offset is nonzero.
- **Texture header chunk size**: another 32-bit field that should be checked against the pixel payload.

## References

- frostbite-formats/src/bundle.rs
- frostbite-formats/src/cas.rs
- frostbite-formats/src/listing.rs
- frostbite-formats/src/folder.rs
