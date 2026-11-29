# Cosmetic backport pipeline

## Source and donor selection

The compare command takes source Data folder/cache, ReSkate Data folder/cache, Oodle DLL, output folder, source cosmetic EBX path, and ReSkate donor EBX path.

The current run_compare requires exactly one source copy and exactly one donor copy. It does not choose an arbitrary copy if several exist.

The source and ReSkate Folder/Source objects are separate. Their indexes must not be merged because GUIDs, resource IDs, paths, and bundle locations belong to their own installations.

## Indexes

GlobalAssetIndex holds:
- EBX path -> locations;
- EBX basename -> locations;
- RES ID -> locations;
- chunk GUID -> locations;
- EBX file GUID -> asset path through GuidNames;
- index counts and unreadable-document counts.

The indexer walks TOCs, reads bundle manifests, and records EBX, RES, and chunk rows. It does not need to decode every payload to index RES IDs or chunk GUIDs. EBX documents are read when their file GUID is needed.

Some chunks occur only in a TOC chunk table. They are indexed as synthetic __toc_chunk__ records so graph traversal can discover them.

## Dependency graph

The source graph starts at the source cosmetic EBX. The donor graph starts at the ReSkate donor EBX. Graph nodes record node ID/kind, label, status, depth, path or identity, locations, and properties. Edges record typed references and confidence.

Default graph limits in source are 64 EBX levels and 100,000 nodes. Graphs are written as JSON and DOT with text summaries.

A graph is not proof that assets are semantically equivalent. A missing/unresolved node is evidence of an unresolved dependency. A structurally similar donor is a candidate, not proof of interchangeability.

## Dependency resolution

- EBX documents are identified by exact path and file GUID. GuidNames translates import file GUIDs into names where a target exists in the same Data folder.
- RES resources are indexed by resource ID and filtered by resource type.
- Chunks are identified by GUID. Payload bytes can be compared when the GUID appears in ReSkate.
- AssetPath-style strings are extracted from relevant item data. A unique candidate may be surfaced, with expected type checked. Ambiguous candidates are not silently selected.

A source asset found in ReSkate by name or ID is not automatically equivalent. The README deliberately distinguishes "path/identity found" from verified semantic replacement. The current pipeline supports specific explicit remap cases; broader EBX field-level and resource/chunk equivalence analysis remains incomplete.

## Project asset creation

build_project_assets converts graph nodes into ProjectAsset records.

- EBX: source EBX bytes, file GUID, and path.
- RES: source resource bytes, type, ID, metadata, and name, unless redirected to an explicit ReSkate replacement.
- Chunk: source chunk bytes and GUID unless the dependency is satisfied by ReSkate. A real bundle-manifest location is preferred over a synthetic TOC-only row for logical metadata.
- Existing ReSkate locations are used to preserve bundle context where available. A genuinely new asset is placed beside the selected donor's known bundle.

The project builder also modifies the target ReSkate item collection and may merge its appearance-preset BundleRefTable resource.

## Direct item-level processing

apply_item_asset_pipeline modifies ProjectAsset records directly. It does not serialize an intermediate costume FBMOD merely to call outfit-level helpers.

Current order:
1. retarget_project_mesh_assets;
2. if and only if a mesh was retargeted, neutralise_project_shape_targets;
3. rebuild_project_thumbnails;
4. rewire_presets_to_donor_textures;
5. remove_redirected_source_texture_dependencies;
6. repair_appearance_preset_assets.

The report records mesh handling, shape-target chunks, repaired presets, source texture redirects, modified presets, new donor-template textures, and thumbnail rebuild status.

### Mesh retargeting

The current implementation uses the selected donor graph and global indexes to locate a candidate MeshSet, then applies the direct geometry/skin retarget path. Only a successful retarget triggers shape-target neutralization.

A reused ReSkate MeshSet is not necessarily copied into the project. This was a key reason the former one-MeshSet costume FBMOD helper failed: the graph correctly omitted a MeshSet that was already present in ReSkate, leaving zero MeshSets in the temporary FBMOD.

### Texture and preset processing

The source texture helper maps recognized filename suffixes to semantic roles. A donor template can create replacement texture EBX/RES/chunk assets with new identities. Appearance-preset imports are rewritten to point at donor-compatible textures.

The source texture dependency group is removed only when all in-graph references were successfully redirected. This avoids leaving a preset with a dangling reference.

Appearance-preset repair is narrowly scoped to AppearanceShaderExpressionPreset documents. It identifies boxed pointer slots overlapping both import offsets and type-info offsets and removes the invalid type-info offset entries before rewriting. This is not a general EBX repair routine.

### Thumbnail processing

The source item is checked for Thumbnail and ThumbnailLarge references. The code verifies the expected item -> CDN -> texture EBX -> Texture RES -> chunk chains and checks that thumbnail assets are exclusive to the source item graph.

The donor's CDN and texture documents provide templates. New textures use BC7-encoded source pictures and new EBX/resource/chunk identities. If source/donor chains, dimensions, or format constraints fail, the helper declines and leaves project data in place rather than guessing.

## Material keys and ShaderBlockDepots

Added 2026-11-29 (see doc 15 part 5 for the measurements behind it).

**Graph.** `GraphBuilder::add_resource` records every MeshSet's section material keys (`material_keys` property) and `add_material_depots` follows them to the ShaderBlockDepot resources (type `0x73312045`) in the MeshSet's own bundle(s). A depot that supplies one of the keys becomes a resource node (`resource_kind=ShaderBlockDepot`, `depot_version`, `texture_references`) joined by a `MaterialDepot` edge whose reference lists the keys. Keys with no depot entry in the MeshSet's bundles are recorded as `material_keys_without_depot` and as a graph diagnostic. Depots are skipped by `resolve_reskate_resource_remaps` and `graph_asset_to_project`, and reported by `compare_source_graph` as `shader_block_depot_handled_by_material_key_step`.

**Packaging** (`attach_material_depots`, after the item asset pipeline, so it sees the final MeshSets):
- No carried MeshSet (the usual case: the source MeshSet is reused from ReSkate by name and type): nothing to do; ReSkate's own depot serves ReSkate's mesh.
- Carried MeshSet: reads every ReSkate program lookup (`0xE2E6955B`), texture-set lookup (`0x2D254A89`) and ShaderBlockDepot. Each key must have a program row and a texture-set row in ReSkate (global tables a cosmetic cannot extend) and a depot entry in ReSkate or in a source depot reached by the graph.
- Entries ReSkate lacks are packaged: if ReSkate has a depot with the same name, the entries are merged into it (kept sorted when ReSkate's was sorted) and it is written as a modified asset with ReSkate's resource ID and bundles; otherwise a new depot holding only the carried keys and their blocks is added beside the MeshSet (its source resource ID, or one derived from the name if ReSkate already uses that ID). User string `reskate-cosmetic-material:v1`.
- Stops project generation, after writing `material_keys_report.txt`, when: a key lacks a global row; a key has no depot entry anywhere; the source depot's version is not one ReSkate uses; two ReSkate depots share the name; a depot block references a texture EBX that neither the project nor ReSkate holds.

**Validation.** `validate_project_dependencies` re-checks every packaged depot's texture references, and `refresh_project_asset_links` links a depot to the texture documents it names.

## Item collection registration

The tool scans source EBXs for exactly one collection whose Items array references the source cosmetic by file GUID. It validates that the external import's class GUID identifies an exported instance in the source item EBX.

It loads the fixed ReSkate collection:
items/_seasons/0.32.0/ownables/0.32.0_itemcollection

The new item import and external pointer are appended to the ReSkate collection's Items array. Existing order/entries are preserved. Matching imports/pointers are handled for idempotent reruns. Conflicting class GUID, malformed pointer array, missing collection, or ambiguous source collection is an error.

The source seasonal collection and donor collection are not used as the target.

## Final validation and outputs

Before writing the project, the command:
- refreshes project asset links;
- validates project dependencies against either project assets or ReSkate index;
- writes the FBPROJECT;
- writes asset_pipeline_report.txt;
- writes item-collection registration JSON/text reports;
- writes source/donor graph JSON, DOT, and text summaries;
- writes source-vs-ReSkate comparison JSON/text.

The project is intended to be opened in ReSkate Studio and compiled there. The converter and comparator are parity tools, not substitutes for loading the project in Studio and testing the mod in-game.

## Runtime interpretation of AssetPaths (source cross-check added 2026-11-29)

The inspected upstream ReSkate source, Engine/Vfs/mod_store_copies.cpp, explicitly distinguishes these values in DelMarCustomizationItemData.AssetPaths:

| AssetTypeId | Meaning |
|---:|---|
| 1 | Morph preset |
| 2 | Base mesh |
| 3 | Appearance preset |

The source treats types 1 and 2 as shape inputs and the remaining appearance path as a look. Earlier probe documentation focused on type 1 and type 3 because that is what the recorded Dickies example exposed. Do not assume type 2 is absent from all clothing or cosmetic items.

For every item being backported, preserve the numeric AssetTypeId and resolve the full AssetName path against an EBX of the expected root type. A same-name asset of the wrong root type is not a valid resolution.

The three paths may have different dependency roles:
- the morph preset describes body/shape fitting data;
- the base mesh points at the geometry asset where the item has its own mesh;
- the appearance preset resolves the material/shader/texture look.

The exact requirements depend on the item category. Do not manufacture a type-2 entry for an item that has none in its source document.

