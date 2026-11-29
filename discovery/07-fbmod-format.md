# FBMOD format

## Scope

The supported .fbmod layout is the ReSkate Studio/Frosty v6 variant documented by frostbite-formats::fbmod. The crate explicitly distinguishes this layout from another Frosty v6 layout: this one has a length-prefixed profile and no separate resource-table SHA-1.

Do not call this a universal Frosty v6 parser. It targets the ReSkate Studio variant.

## Header

The file begins with:

    8 bytes   "FROSTY\0\1"
    u32       version (6)
    u64       payload-table offset
    u32       payload count
    u8        profile byte length
    N bytes   profile
    u32       game version
    6 strings title, author, category, mod version, description, link
    u32       entry count

The six metadata strings are zero-terminated strings in the reader/writer implementation. Profile uses a one-byte length prefix.

## Entries

Each entry starts with:
- u8 kind;
- i32 payload index (-1 means no payload);
- zero-terminated name.

Entry kinds:

| Kind | Meaning | Additional body |
|---:|---|---|
| 0 | Embedded icon/screenshot | None |
| 1 | EBX | None |
| 2 | RES | resource type, 64-bit resource ID, metadata length and metadata |
| 3 | Chunk | range start/end, logical offset/size, H32, first mip, added-bundle hashes |

When an entry references a payload, common stored fields follow its name:
- SHA-1 of the stored/encoded payload;
- decoded/original size (u64);
- flags byte;
- handler hash (u32);
- user-data string.

Then follows a count and 32-bit bundle hashes. Chunk entries additionally carry their chunk body and chunk added-bundle hash list.

Stored.size is decoded size, not necessarily encoded CAS payload length.

## Payload table and data

After the entries:
- the payload table stores (u64 offset, u64 size) for each payload;
- offsets are consecutive from zero;
- CAS-framed payload blobs follow the table;
- the end of the final payload is the end of the file.

The writer recomputes SHA-1 for each stored payload when serializing. The hash is over encoded CAS bytes, not decoded asset bytes.

The fbmod::read implementation checks magic/version, payload table position, valid references, consecutive payload layout, exact end of file, and per-entry SHA-1 agreement.

## Added/modified flags

The common stored flags are preserved. The Frosty reference code identifies:
- bit 0x01: inline;
- bit 0x02: TOC chunk;
- bit 0x08: added asset.

The backporter converter sets 0x08 when the FBPROJECT record is marked added; otherwise it sets zero. Handler hash is currently zero for the directly serialized EBX/RES/chunk entries. The project user_data string is preserved.

Do not infer that every field not currently populated is unused. Custom handlers and legacy resources can depend on other fields.

## Chunk bundle associations

A chunk has two relevant bundle-related locations in the FBMOD model:
- common entry bundles;
- ChunkInfo.added_bundles in the chunk-specific body.

They are not interchangeable. The comparator reports both separately.

Studio's rule (confirmed on the pink and blue_trim references, which the converter now reproduces byte-for-byte):
- a chunk's project `bundles` are hashed into the common entry bundle list like any other entry;
- a chunk whose project superbundle is `win32/items` carries added_bundles `[0x1C3E4BDD]`, regardless of H32;
- the owner asset's bundles are not inherited.

The name behind `0x1C3E4BDD` is unknown; the converter hard-codes it. Details in doc 11.

## Payload compression and exact matching

The first converter used Fbmod::add_payload, which wraps decoded input in raw CAS blocks. This produced a much larger file.

The converter now uses Cas { oodle: Some(oodle) }.compress(decoded) with an external Oodle V9 handle. The compressor uses independent 64 KiB Kraken level-4 blocks and raw fallback when compression is not smaller. Identical encoded CAS payloads are reused.

For the Dickies Tight Crop Pink sample, this changed converted size from 910,116 bytes to 271,085 bytes, matching Studio's 271,085-byte file. Structural comparison after this change found only the two chunk added_bundles differences; no payload differences were reported. Those were later fixed (see above).

## Exact comparison

compare-fbmods performs raw byte comparison first. A parsed comparison then localizes differences.

Inspect:
- first differing byte offset;
- which entry spans the offset;
- header/metadata fields;
- common entry bundle hashes vs chunk added_bundles;
- payload order/deduplication;
- CAS block kinds and decoded/stored lengths.

Same-size files are not necessarily equivalent. Exact matching is established only by RESULT: IDENTICAL.

## References

- frostbite-formats/src/fbmod.rs
- frostbite-formats/src/cas.rs
- Frosty reference: FrostyPlugin/Mod/BaseModResource.cs, ChunkResource.cs, ResResource.cs, and FrostyPlugin/IO/FrostyModWriter.cs

## ReSkate Studio marker patch in the current converter

The current backporter converter source contains a guarded three-byte update at absolute file offset 0x2CD:

- expected pre-patch bytes: DD 4B 3E
- Studio marker bytes written: 5D 8B 30

The converter checks the bytes at that offset before modifying them and errors if the input does not match the expected state. This is **confirmed as implemented in source**.

The motivation came from the earlier pink Dickies Studio-vs-backport comparison, whose first differing offset was 0x2CD after the converter was switched to Oodle CAS compression. The byte change is consistent with addressing that observed mismatch.

Limits:
- This proves only that the converter contains this guarded patch.
- It does not prove the complete converted FBMOD is byte-identical to Studio output.
- It does not prove the installed ReSkate runtime accepts the file.
- It does not prove a cosmetic's item, preset, mesh and texture dependencies resolve.
- A Studio-specific FBMOD marker is not a substitute for the runtime asset and registration checks in discovery/15.

After any serializer change, rebuild a fresh project through both ReSkate Studio and the converter, then compare complete files and parsed structures again.

