# EBX documents

## EBX in this workflow

EBX is Frostbite's structured document format. A bundle manifest gives the document asset path, file metadata, and location in CAS. The decoded EBX payload contains type information, instances, fields, arrays, references, imports, and fixup data.

frostbite-formats::ebx models the document as typed values and reflection/type descriptions, not just raw offsets.

## Container sections

The reader recognizes a RIFF-style EBX\0 or EBXS container and important sections:
- EBXD: document data and instance payloads;
- EFIX: fixups, including the file GUID;
- EBXX: array metadata and boxed-value records;
- REFL or RFL2: reflection/type metadata.

The reader validates offsets, counts, type layouts, imports, and references. Strings are retained as bytes because Frostbite strings are not guaranteed to be UTF-8.

## Instances and types

A document can contain multiple instances. An instance has a GUID and a type reference. The root type is not necessarily the same as the EBX file name. The project uses Document.root_type and Document.type_name(instance_index) to identify asset classes.

The typed value model includes nested objects/structures, pointers, arrays, strings, booleans, integer/floating-point scalars, GUIDs, SHA-1 values, resource references, boxed values, and type references.

## GUIDs and imports

These identities have distinct roles:

- **EBX file GUID**: identifies the EBX document. An external import refers to the target file GUID.
- **Instance GUID**: identifies an instance inside an EBX document.
- **Import class GUID**: identifies the exported instance/class that the importing document expects in the target EBX.
- **Chunk GUID**: identifies a chunk payload, not an EBX document.
- **Resource ID**: a 64-bit identifier stored in an EBX ResourceRef and the bundle manifest.

An external import is not just a file GUID. It contains file_guid and class_guid. When appending an item to an item collection, both are required:
- file_guid points at the item's EBX;
- class_guid points at the exported item instance in that EBX.

The backporter verifies that the source collection's class GUID identifies an exported instance before reusing it.

## Display GUID byte order

GUID bytes and canonical text are not always interchangeable. ReSkate's guid_text helper reverses the first 4-byte, 2-byte, and 2-byte groups when formatting text. TOC chunk GUIDs and bundle chunk GUIDs also have a documented byte-order relationship. Normalize first; do not infer identity from a raw byte string copied out of a file.

## Pointers and external references

A Pointer::External(index) is an index into the document's import table. The target EBX is resolved through the import's file GUID; class GUID identifies the exported instance intended.

The main executable recursively visits pointers inside objects and arrays. It also counts external pointer uses so inspection reports distinguish unused import-table rows from referenced imports.

Collections commonly hold arrays of external pointers. The backporter checks the Items array of candidate item-collection EBXs and refuses to append if the array contains values outside the supported pointer/null representation.

## Resource references

A Value::Resource(id) is a 64-bit resource ID. The project traverses these references to RES assets. Resource type and name come from the bundle manifest/index and decoded resource header as appropriate.

A resource ID is not the same as the file GUID of an EBX that describes the resource. A texture often has:
1. an EBX document describing the texture and holding the Resource ID;
2. a Texture RES header with that resource ID;
3. a chunk GUID in the texture header pointing at pixel data.

## Rewriting and preservation

The EBX writer reconstructs output from typed values and stored layout information. A read/write round-trip preserves values; bytes are expected to be identical when the input already uses the writer's layout. A value-preserving rewrite does not guarantee byte-identical output for every original EBX if it used another valid layout.

The writer carries boxed values together with arrays and strings their boxed payloads point at. Prefer typed EBX edits over raw payload offset edits where possible.

New EBX identities are generated through deterministic derived-identity helpers from primase-reskate. Identities must be unique in the target installation and references must be rewritten consistently.

## References

- frostbite-formats/src/ebx/mod.rs
- frostbite-formats/src/ebx/decode.rs
- frostbite-formats/src/ebx/encode.rs
- frostbite-formats/src/ebx/carry.rs
- frostbite-formats/src/names.rs
- ReSkate: Engine/Resource/ebx_document.cpp, ebx_writer.cpp, ebx_merge.cpp
