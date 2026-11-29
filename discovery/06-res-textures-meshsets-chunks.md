# RES resources, textures, MeshSets, and chunks

## RES resource identity

A RES resource is described in a bundle manifest by:
- resource name;
- 32-bit resource type;
- 64-bit resource ID;
- 16 bytes of resource metadata;
- SHA-1 and decoded/original size.

The FBMOD Body::Res record carries resource type, resource ID, and metadata. For a texture, the resource payload is a texture header; pixel bytes live in a chunk.

The backporter indexes RES entries by resource ID and filters by resource type. An ID alone should not be treated as a full semantic identity across unrelated installations.

## Textures

### Texture resource header

The supported *skate.* texture header is 180 bytes. The parser's documented fields include:
- mip block offsets;
- kind (2D, cube, volume, or array);
- format ordinal;
- pool ID;
- flags;
- width, height, depth, and slice count;
- mip count and first mip;
- an 8-byte unknown region at 0x20;
- pixel chunk GUID at 0x28;
- 15 mip sizes;
- chunk size;
- name hash at 0x78;
- additional unknown fields retained as stored.

The reader uses resource metadata version information to recognize the extended header form. Fields whose meaning is not known are preserved rather than normalized.

The texture header's pixel chunk GUID is the authoritative connection from that RES resource to pixel bytes. A texture is not complete merely because its EBX and RES header are present.

### Texture name hash

frostbite-formats::djb2 is the hash documented for the texture header's name_hash field. The source module says stock textures were checked against lowercase resource names. This texture-header hash is distinct in meaning from the chunk H32 relationship, even though the 32-bit algorithms involved are similar.

### Backporter texture handling

The direct asset pipeline:
- derives a canonical role from a texture EBX path's filename suffix, when recognized;
- reads donor texture templates and source texture replacements;
- can build new texture EBX/RES/chunk triples;
- uses a new EBX identity, a new resource ID, and a new chunk GUID when authoring a replacement texture;
- rewrites preset references to donor-compatible textures;
- removes original source texture dependencies only when all relevant project references were redirected.

Texture roles recognized by the current helper include colour/albedo (co), normal (n), mask/material (m), roughness (r), specular (s), ambient occlusion (ao), metallic (metal), emissive (em), alpha (a), and packed ORM/RMA/MRA suffixes (orm). Unknown suffixes are not guessed.

### Thumbnail texture encoding

The thumbnail path uses primase-texcodec and BC7 output for supported donor templates. It only rebuilds a thumbnail when:
- the source item has both expected thumbnail chains;
- those dependencies are exclusive to the source item according to the graph check;
- donor thumbnail templates can be read;
- source and donor dimensions match;
- donor template constraints pass.

The current donor-template check accepts format ordinals 66 or 67, one slice, depth one, one mip, and first mip zero. Unsupported formats/shapes cause this path to decline rather than guess a different header.

## MeshSets and geometry chunks

A MeshSet is a RES resource identified by the MeshSet type ID (MESHSET) and resource ID. Its decoded payload describes LODs and sections. LOD records point to geometry chunks by GUID.

The geometry chunks contain vertex/index data. A MeshSet is therefore not one self-contained vertex buffer: the resource is a directory/description for other chunk assets.

The backporter uses:
- frostbite-formats::meshset to parse/write MeshSet metadata;
- primase-core mesh structures and primase-frostbite::geometry for geometry conversion;
- primase-animation retargeting types for skeleton/skin fitting;
- LOD chunk GUIDs to locate geometry payloads.

A dependency graph may contain a RES MeshSet node and multiple chunk nodes. Keep those separate when building the project.

## H32, logical chunk metadata, and FBMOD chunk records

A Frosty chunk resource stores these fields in order:
1. rangeStart (u32);
2. rangeEnd (u32);
3. logicalOffset (u32);
4. logicalSize (u32);
5. h32 (u32);
6. firstMip (i32).

logicalSize and h32 are separate 32-bit fields. An early converter version accidentally read them together as u64, yielding values such as 0x3ADC894900010000. The corrected parse gives:
- logicalSize = 0x00010000 (65,536);
- h32 = 0x3ADC8949.

The bundle manifest's chunk row has its own logicalOffset and logicalSize. logicalSize is the decoded size of the stored range; logicalOffset is where it sits inside the whole logical chunk.

firstMip is obtained from the bundle's chunk metadata DB when the row is a FirstMip record. If metadata is absent or another body shape, the code falls back to -1 unless another path explicitly specifies zero.

## H32 owner relationship

The Frosty-compatible project loader builds an H32 map while reading EBX and RES project records:
- key = Fnv1.HashString(entry.Name);
- value = the corresponding asset-manager entry.

When a project chunk is not already known and is being added, the loader assigns its H32 and, if the map has a match, adds the matched asset's existing bundle associations to the new chunk. It then appends the chunk's explicitly listed project bundles.

Thus H32 must not be treated as a bundle hash, chunk hash, or generic checksum. It is a lookup key connecting a chunk to an owning EBX/RES asset in this project-loading path.

The latest backporter converter reconstructs an H32 map over project EBX/RES assets and uses the matched asset's bundle names together with the chunk's explicit bundle names when constructing ChunkInfo.added_bundles. The FBPROJECT writer also writes an H32 when the graph identifies an owning RES resource. This reproduction still needs parity testing; see [Experiments](11-experiments-and-open-questions.md).

## Body-shape targets

The Primase reference describes six CAS body-shape targets stored in chunks related to a costume MeshSet. Each target includes positions and tangent frames for a mesh section. If donor targets are copied to geometry with different topology/vertex positions, they can crease the mesh when body sliders are changed.

The backporter implements a local, direct FBPROJECT neutralizer rather than the outfit-level primase_reskate::costume::morphs::neutralise function. It:
- runs only if MeshSet retargeting actually changed the mesh;
- finds the one imported MeshSet;
- reads its LOD geometry chunks;
- parses recognized target chunk blocks;
- checks LOD/section indices and vertex counts;
- replaces six target position arrays with the retargeted section's positions;
- replaces six tangent-frame arrays with the section's tangent frames;
- retains remaining bytes.

The parser validates expected magic, declaration, table layout, vertex count, and spans. It is not a general morph-target parser.

## Why the outfit-level costume helpers were not used

Primase's costume helpers are specialized for a costume/outfit FBMOD with exactly one MeshSet. morphs::neutralise searches the FBMOD for one and errors otherwise. In the backporter's earlier pipeline, a dependency graph that reused an existing ReSkate MeshSet did not include that MeshSet as a project asset. The temporary FBMOD therefore had zero MeshSets.

The backporter now uses the Primase files as references and performs texture/preset/thumbnail/shape operations directly on the project asset vector. This supports item-level cosmetic graphs where an installed MeshSet remains an external ReSkate dependency.

## References

- frostbite-formats/src/texture.rs
- frostbite-formats/src/meshset.rs
- frostbite-formats/src/bundle.rs
- frostbite-formats/src/fbmod.rs
- Primase worlds/reskate/src/costume/{asset,textures,presets,thumbnail,morphs}.rs
