# ReSkate Backporter

A Rust tool for backporting cosmetics from newer or different games into ReSkate by analyzing, comparing, extracting, and packaging their required assets.

## Goal

The goal is to take a cosmetic from a source game's Data folder and make it work in ReSkate, even when some of its assets or dependencies do not exist in ReSkate's version of the game.

A donor cosmetic from ReSkate is provided as a reference, but the tool must also be able to resolve assets against the **entire ReSkate Data folder**, not just the donor cosmetic's dependencies.

The final output should be a functional backported cosmetic with all required assets, references, and collection registrations.

## How it should work

1. **Scan both installations.** Build independent indexes of their EBX assets, RES resources, chunks, GUIDs, and bundle locations.

2. **Analyze the source cosmetic.** Starting from its EBX, recursively traverse all dependencies and references. Every referenced asset must be resolvable within the source game's Data folder.

3. **Resolve dependencies in ReSkate.** Look for each dependency using its actual asset path, GUID, resource ID, or chunk GUID. Do not use fuzzy matching, basename searches, or content searches to discover alternative assets.

4. **Compare existing assets.** If an exact reference exists in ReSkate, perform a lightweight, format-aware comparison against the source version. The purpose is to establish whether reusing the ReSkate version will preserve the source asset's behavior.

5. **Extract what is necessary.**
   - If an asset is missing from ReSkate, extract it from the source installation.
   - If an existing asset has meaningful differences, extract the source version as a separate asset.
   - If an asset is equivalent, reuse the existing ReSkate version.
   - If equivalence cannot be established, flag it for review rather than assuming it is safe.

6. **Build the backport.** Include extracted assets and their dependencies, preserve or update references as necessary, and register assets in the `itemcollection` and any other collections required by the game.

7. **Validate the result.** Walk the complete dependency graph and ensure every reference resolves either to an existing ReSkate asset or to an asset supplied by the backport.

## Comparison philosophy

Comparison should be structural and format-aware rather than relying solely on raw file hashes.

Examples include:
- **EBX:** Compare instance types, fields, values, arrays, references, and imported instance types.
- **RES:** Compare resource types and available metadata.
- **Chunks:** Compare decoded payloads using hashes where possible.
- **MeshSets:** Compare mesh counts, LODs, geometry metadata, and material references.
- **Textures:** Compare dimensions, formats, mip levels, and content where practical.

Comparison must also account for dependencies. An asset that appears unchanged may still behave differently if one of its referenced assets has changed.

The goal is not necessarily to perform an exhaustive semantic comparison of every asset. It is to provide enough confidence to determine whether an existing ReSkate reference can safely replace the source game's version.

## Current implementation

The existing Rust project already includes:
- Frostbite Data folder and TOC scanning.
- Global asset indexing for EBX, RES, and chunks.
- EBX decoding and inspection.
- Dependency extraction and recursive dependency graph generation.
- Resource, MeshSet, and texture inspection.
- FBMOD generation and donor asset probing.
- JSON, DOT, and text reporting.
- Source item-collection discovery and an editable ReSkate Studio FBPROJECT writer that packages the source dependency graph with the modified `0.32.0` ReSkate item collection.

## Important design principles

- Keep source and ReSkate asset indexes separate. Their GUIDs and resource IDs belong to their respective installations.
- Exact references determine which assets are compared. Content comparison does not discover replacement assets.
- Never assume matching names or identifiers guarantee equivalent behavior.
- Reuse existing ReSkate assets only when their equivalence has been verified.
- Every source dependency must be accounted for.
- The final backport must be self-contained with respect to all assets that ReSkate does not already provide.

The intended result is an automated cosmetic backporting workflow, not just a dependency scanner or asset extraction utility.

## Reusable asset index caches

Generate one cache for each installation. This scans the TOCs and bundle manifests once and stores the resulting EBX GUID/name table, asset lookup indexes, and CAS file locations in a versioned `.bin` file:

```powershell
cargo run --release -- index "G:\\UpdatedGame\\Data" "G:\\UpdatedGame\\oo2core_9_win64.dll" ".\\source_game.bin"
cargo run --release -- index "G:\\ReSkate\\Data" "G:\\UpdatedGame\\oo2core_9_win64.dll" ".\\reskate_game.bin"
```

Use the cache paths anywhere an indexed Data folder is accepted, including both inputs to `compare`:

```powershell
cargo run --release -- compare ".\\source_game.bin" ".\\reskate_game.bin" "G:\\UpdatedGame\\oo2core_9_win64.dll" ".\\out" "items/cust_tops/source_item" "items/cust_tops/reskate_donor"
```

The normal extraction command also accepts a cache in place of its Data-folder argument. The cache records the original Data-folder path, so the tool still opens that installation to read asset payloads; it simply skips rebuilding the manifest indexes.

Caches are intentionally not refreshed or validated against the game files. Rebuild them with `index` whenever the corresponding Data installation changes. The cache format is versioned and incompatible versions are rejected with an instruction to regenerate the file.

## Inspecting the BundleRefTable

Use this command when `compare` fails while parsing `cas_main_bundlereftable`. It extracts the table from both installations without requiring the current table parser to accept the layout:

```powershell
cargo run --release -- inspect-bundlereftable "G:\\UpdatedGame\\Data" "G:\\ReSkate\\Data" "G:\\UpdatedGame\\oo2core_9_win64.dll" ".\\bundle-ref-inspection"
```

It writes these files for each installation:

- `source_cas_main_bundlereftable.res` / `reskate_cas_main_bundlereftable.res`: exact decoded resource payloads.
- Matching `.meta` files: the 16-byte resource metadata.
- Matching `.txt` files: resource location, raw header values, candidate section offsets/counts, raw 8-byte bundle-section entries, lookup rows, token decode attempts, and relocation trailer.

The raw `.res` and `.meta` files are the authoritative evidence. The text dump deliberately labels section interpretations as candidates because the Skate table layout is still being verified. Send all six files when reporting a parser failure so the source and ReSkate layouts can be compared directly.

## Comparing a source cosmetic against a ReSkate donor

The `compare` command traces one cosmetic from the source installation and one donor cosmetic from ReSkate, then checks the source dependency graph against the full ReSkate asset index.

```powershell
cargo run --release -- compare "G:\\UpdatedGame\\Data" "G:\\ReSkate\\Data" "G:\\UpdatedGame\\oo2core_9_win64.dll" ".\\output" "items/cust_tops/own_topshirt_krooked_tshirtrelaxed_00001" "items/cust_tops/own_topshirt_adidas_tshirtrelaxed_00001"
```

The command writes:

- `source_graph.json/.dot` and `source_graph_summary.txt`: the source cosmetic's dependency graph.
- `donor_graph.json/.dot` and `donor_graph_summary.txt`: the ReSkate donor's dependency graph.
- `backport_comparison.json` and `backport_comparison.txt`: source dependencies and the ReSkate matches or missing references found so far.
- `<cosmetic-name>.fbproject`: an editable ReSkate Studio project containing the source cosmetic dependency graph and the modified `items/_seasons/0.32.0/ownables/0.32.0_itemcollection` asset.
- `item_collection_registration.json` and `item_collection_registration.txt`: the source collection membership, matched ReSkate collection, copied file/class GUIDs, appended array index, and project path.

For registration, the tool scans source EBXs for an `Items` array that references the selected cosmetic and reads the item's external-reference class GUID. It then loads ReSkate's fixed `items/_seasons/0.32.0/ownables/0.32.0_itemcollection` asset, appends the new import and external pointer to the end of its `Items` array, and includes the modified collection in the project. The source game's seasonal collection and the donor cosmetic's collection are not used as targets. Existing ReSkate entries and their order are preserved. If the required collection is missing, duplicated, or does not have the expected pointer layout, project generation stops rather than guessing.

The FBPROJECT writer uses ReSkate Studio's `RSPROJT1` version-2 format. It packages EBX, RES, and chunk payloads reachable from the source cosmetic's dependency graph, with bundle associations and resource/chunk metadata. Geometry `AssetTypeId=2` paths are resolved to MeshSet resources, and chunks that exist only in TOC chunk tables are indexed and packaged too. The project also contains the modified ReSkate item collection. For appearance presets, it also merges only the required preset registrations into ReSkate's `cas_main_bundlereftable`, preserving the ReSkate table's existing registrations. Bundle assignments are translated by decoding the bundle names in each table: the source preset's bundle name must have an exact case-insensitive, slash-normalized match in ReSkate, and the resulting registration uses ReSkate's bundle index. Different bundle lists are allowed; a missing equivalent bundle produces an error naming the source bundle and preset. The merged table is reparsed and checked to ensure every existing ReSkate preset retains its original bundle index. Dependencies that already have an exact ReSkate identifier are marked as replacements; otherwise they are marked as added assets. Unresolved or unreadable source dependency nodes, unsupported bundle-table layouts, or a graph traversal limit prevent project generation. Open the resulting `.fbproject` in ReSkate Studio, add it to the builder, and compile it there.

This is the first end-to-end project packaging pass. It does not yet perform format-aware equivalence checks or remap source references to alternate ReSkate GUIDs. Those cases remain explicit backporting work rather than being silently treated as equivalent.

Exact EBX paths and identifiers are used for direct dependency matches. Same-name resource matches and donor MeshSet structural signatures are reported as leads, not confirmed replacements. EBX field-level and resource/chunk payload equivalence checks remain future work.

## Technical discovery notes

A detailed, source-linked reference for the format and workflow investigations is maintained in [`discovery/`](discovery/README.md). It covers the Rust implementation, Frostbite Data/TOC/bundle/CAS structure, EBX/RES/chunks, FBPROJECT/FBMOD, ReSkate Studio behavior, item collections, BundleRefTable handling, parity experiments, and unresolved questions.
