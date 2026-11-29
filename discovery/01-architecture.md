# Architecture and workflow

## Project goal

reskate-backporter is a Rust asset-analysis and packaging tool intended to move a cosmetic from a source *skate.* installation into ReSkate. The source cosmetic's dependency graph is compared against a separate, full ReSkate installation. A selected ReSkate cosmetic is used as a donor/reference for target-compatible structures and bundle placement.

The donor is not treated as the only place where reusable dependencies can exist. An asset may already be present elsewhere in ReSkate's Data folder. Source and ReSkate therefore have independent indexes.

The intended output is an editable ReSkate Studio FBPROJECT containing the source cosmetic, all necessary non-reusable EBX/RES/chunk dependencies, rewritten references where supported, the target item-collection registration, and appearance-preset BundleRefTable changes where required.

ReSkate Studio is then used to compile that FBPROJECT into an FBMOD. A separate Rust converter exists to reproduce that conversion and compare its output with Studio's file.

## High-level pipeline

1. Open both Data folders and load their layout.toc, superbundle TOCs, bundle regions, manifests, and CAS archive mappings.
2. Build a global index for each installation.
3. Resolve the source cosmetic and exactly one selected ReSkate donor cosmetic.
4. Decode both root EBX documents and build dependency graphs.
5. Resolve source dependencies against the full ReSkate index using the relevant identity: EBX path/GUID, RES resource ID/type, or chunk GUID.
6. Reuse an exact ReSkate dependency where the implementation has sufficient evidence; otherwise package the source asset into the donor's known bundle context.
7. Locate the source item's collection and append its external reference to the target ReSkate collection.
8. Build the initial FBPROJECT asset list.
9. Apply item-level asset processing directly to that project list:
   - retarget a MeshSet when a matching ReSkate donor mesh is established;
   - neutralize body-shape target chunks if the mesh was retargeted;
   - rebuild source thumbnails from compatible donor templates when preconditions pass;
   - redirect texture references to donor-compatible texture assets;
   - remove source texture dependencies only after their uses have been redirected;
   - repair known malformed appearance-preset type-info pointer slots.
10. Refresh links, validate project dependencies, write the FBPROJECT, and emit reports.
11. Open the project in ReSkate Studio and build the FBMOD, or use the converter to create a comparable FBMOD.
12. Compare Studio and converter outputs byte-for-byte, then structurally inspect any remaining differences.

The current implementation is asset-oriented. It does not serialize a complete outfit by routing the dependency graph through the Primase outfit-level costume pipeline.

## Subsystem boundaries

### Installation/container layer

Folder, Source, TOC readers, bundle regions, manifests, and CAS readers locate and decode stored data. They do not decide whether two assets are semantically equivalent.

### Index layer

GlobalAssetIndex records EBX names and basenames, EBX file GUID-to-name mappings, RES resource IDs, chunk GUIDs, and all indexed locations. A location is retained because the same identifier can occur in multiple TOCs/bundles.

### Graph layer

DependencyGraph records nodes and typed edges. Nodes represent EBX, RES, chunk, missing, or unresolved references. The graph is exported as JSON, DOT, and a text summary. It is evidence about references, not proof of semantic equivalence.

### Project-authoring layer

ProjectAsset is the backporter's in-memory representation of a project asset. It contains an asset kind, added state, name, user data, RES information, identifiers, bundle/superbundle/link lists, chunk metadata, and raw decoded payload bytes.

build_project_assets constructs the initial project. apply_item_asset_pipeline then changes that list directly.

### FBMOD conversion layer

src/bin/fbproject-to-fbmod.rs reads the backporter's RSPROJT1 version-2 project representation and writes an FBMOD using frostbite-formats. It is separate so project conversion can be tested without rerunning dependency discovery.

### Validation layer

src/bin/compare-fbmods.rs compares raw bytes first. If different, it parses both FBMODs and reports differing headers, entries, resource/chunk metadata, and payloads. Parsed equality is not a substitute for byte equality when exact reproduction is the goal.

## Important principles

- Keep source and ReSkate indexes separate. An identifier is installation-scoped evidence, not a universal alias.
- Match identifiers exactly where possible. A matching filename alone is not proof of equivalence.
- Do not silently choose a result when multiple candidates match.
- Do not delete a source dependency until every relevant project use has been redirected.
- Preserve metadata whose meaning is not understood.
- Refuse narrowing conversions when the value does not fit.
- A successful parser round-trip does not prove game behavior.
