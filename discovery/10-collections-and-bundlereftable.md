# Item collections and BundleRefTable

## Item collection registration

The target ReSkate collection path used by the current code is:

    items/_seasons/0.32.0/ownables/0.32.0_itemcollection

The collection's Items array contains external pointers. Each pointer indexes the collection's import table. An import records:
- target EBX file GUID;
- class GUID of the exported instance expected in that EBX.

The backporter:
1. scans source EBXs for a document with an Items array that points at the source item's file GUID;
2. requires exactly one source collection;
3. reads the source import and checks its class GUID identifies an exported instance in the source item;
4. loads the fixed ReSkate collection by exact path and expected root type DelMarItemCollectionAsset;
5. appends the item import and an external pointer to the end of the ReSkate Items array;
6. preserves existing entries and handles an already-present matching import/pointer for reruns;
7. writes the modified collection as a project EBX asset.

If the source collection is ambiguous, the ReSkate collection is missing/ambiguous, Items is not an array, an element is not a supported external/null pointer, or a conflicting class GUID exists, the operation stops rather than guessing.

## BundleRefTable role

cas_main_bundlereftable is separate from an item collection. The collection makes the item discoverable in the game's ownables listing. The appearance-preset BundleRefTable maps appearance-preset paths/hashes to bundle registrations.

The backporter inspects and merges the BundleRefTable when a project includes appearance presets. Its intent is to add only the required source preset registrations while preserving ReSkate's existing mappings.

## ReSkate C++ table layout

The ReSkate Engine/Resource/bundle_ref_table.cpp implementation documents this table structure (little-endian):

- header pointer at offset 0: suffix string;
- header pointer at offset 8: lookup rows;
- header pointer at offset 16: path pool (at offset 128 in the observed layout);
- header pointer at offset 24: bundle list;
- header pointer at offset 32: empty string;
- lookup count at offset 72;
- bundle count at offset 76;
- version at offset 92 (value 1 in the observed layout);
- path descriptors in the pool;
- bundle records of descriptor token plus flags;
- lookup rows of u64 hash, u32 bundle index, u32 path token;
- five-word relocation trailer (20 bytes);
- 16-byte resource metadata recording payload size and trailer information.

Lookup rows are sorted by hash. Each row names a bundle index and a path token. The path pool stores full paths and supports parent/path fragments. A shorter leaf-name hash may also exist as a second lookup row for the same preset.

## Merge behavior in ReSkate

The ReSkate bundle_ref::merge implementation:
- parses the base table;
- parses each edit table;
- requires the same bundle-list block for the supported additions-only merge;
- verifies that each base preset remains mapped to its original bundle index;
- identifies new preset paths in edit tables;
- inserts new path records and lookup rows;
- handles leaf-name lookup collisions and reports which existing path shadows a new leaf name;
- writes the updated path pool, bundle records, sorted lookup rows, adjusted pointers, and updated payload metadata.

An edit that moves or drops a base preset, or changes the bundle list under this merge contract, is refused.

## Backporter checks

The backporter translates source bundle assignments by decoding names in the source and ReSkate table contexts. It requires an exact case-insensitive, slash-normalized source-to-ReSkate bundle-name match for a preset registration. It does not guess a different bundle if that name cannot be mapped.

The output table is reparsed and checked to ensure existing ReSkate preset registrations retain their original bundle indices. The inspect-bundlereftable command writes decoded RES, meta, and text reports for investigation. Raw RES/meta files are the strongest evidence; the text report labels candidate offsets when the parser has not fully established a layout.

## Two registrations, two functions

Do not conflate:
- **Item collection registration**: external EBX import plus Items array pointer.
- **Appearance preset registration**: path-hash lookup plus bundle index in cas_main_bundlereftable.

Both may be required for a cosmetic to appear and render correctly, but they solve different lookup problems.

## References

- Backporter src/main.rs: find_source_item_collections, append_item_to_collection, register_source_item_in_reskate_collection, and BundleRefTable inspection/merge helpers.
- Dingo-Shenanigans/ReSkate/Engine/Resource/bundle_ref_table.cpp
- Dingo-Shenanigans/ReSkate/Engine/Resource/bundle_ref_table.h
