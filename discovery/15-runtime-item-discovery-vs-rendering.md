# Runtime item discovery versus in-game rendering

**Purpose:** explain why a cosmetic can be visible to a launcher or item scanner but still fail to appear on a skater, and provide a test sequence that separates the pipeline stages.

## The key distinction

An item showing up in a launcher is not the same as the game resolving and drawing its complete cosmetic dependency chain.

At least four different operations exist:

1. **Mod scan / launcher discovery:** read mod TOCs and manifests, identify newly added or changed EBXs, extract item keys and possibly thumbnails.
2. **Mod merge / runtime asset availability:** merge the mod's EBX, RES and chunk payloads into the game's bundle/CAS layout, respecting bundle order, conflicts, TOCs and chunk placement.
3. **Item registration:** make the item's EBX reachable through the collection(s) the game uses and ensure the item and its preset paths are discoverable.
4. **Cosmetic realization / rendering:** resolve the AssetPaths, preset EBXs, textures, mesh resources, geometry chunks, skeleton/shape data, materials and slot data needed to build the visible item.

A successful earlier stage does not prove later stages.

## Confirmed upstream loader behavior

The following comes from the inspected Dingo-Shenanigans/ReSkate source, especially Engine/Vfs/mod_store_copies.cpp and Engine/Vfs/mod_items.cpp. Treat it as source-confirmed behavior for that source revision, not automatically as proof about every past ReSkate build.

### Item reader bundle constraints

The upstream item reader:
- scans the mod's TOCs;
- looks up the matching game TOC;
- looks up each mod bundle by a case-normalized bundle name in the game's bundle list;
- skips a bundle that the game does not have;
- skips bundles whose region contains no Patch-backed files;
- reads the mod bundle manifest and compares EBX names/SHA-1 values with the game's version;
- reads mod-owned or changed EBX payloads, rather than unchanged passthrough copies;
- parses the EBX document and extracts item content from it.

The source comment is explicit: an item only loads from a bundle the game loads, and the lists the game reads items from are in one of those. A mod's own map-level bundles are not examined as an item source by that path.

For a normal clothing item, verify the bundle is in the correct game-loaded bundle family, typically the items TOC path used by the item's existing base/donor equivalent. Do not assume that merely creating a new bundle name in the mod TOC is enough.

### AssetPaths are typed, not interchangeable

The inspected ReSkate runtime reader classifies DelMarCustomizationItemData.AssetPaths using AssetTypeId:

| AssetTypeId | Runtime meaning in inspected ReSkate source |
|---:|---|
| 1 | Morph preset (shape/fitting data) |
| 2 | Base mesh |
| 3 | Appearance preset (the actual visual/material appearance for most ordinary cosmetics) |

The source helper calls types 1 and 2 shape assets and classifies other item assets as looks. For clothing, type 3 is normally the appearance preset.

This is important because the backporter's donor graph and earlier documentation sometimes discussed only type 1 and type 3. Do not collapse type 1, 2 and 3 into one generic "preset" category. Preserve the correct type and target root asset.

### Launcher item scanning is a different path

Engine/Vfs/mod_items.cpp exposes a read_mod_items-style scan used to identify item EBXs and build thumbnail previews. It:
- checks that a mod TOC has a corresponding game TOC;
- matches bundle names against the game TOC;
- looks for Patch-backed entries;
- parses added EBX documents and their imports;
- follows a CDN thumbnail import to a TextureAsset;
- reads the texture header and resolves the texture's pixel chunk from the bundle or the mod TOC.

This explains how a launcher can learn an item key and display a thumbnail without having demonstrated that the in-game character renderer can resolve every appearance dependency.

### Runtime item collection handling

Engine/Vfs/mod_merge_combine.cpp has dedicated handling for DelMarItemCollectionAsset. The collection is not the same thing as a bundle or a BundleRefTable.

The backporter's own registration path uses the current target collection path:

    items/_seasons/0.32.0/ownables/0.32.0_itemcollection

It appends an external import and Items pointer, where the import identifies:
- the item's EBX file GUID;
- the exported instance's class GUID.

This is a different registry from the appearance preset BundleRefTable.

### Appearance preset BundleRefTable

The backporter's BundleRefTable work targets cas_main_bundlereftable. Its job is to associate appearance-preset paths/hashes with bundle indices.

It is not the item collection. A newly listed item may still fail to resolve its look if its appearance preset is not present in the correct BundleRefTable or its bundle association is wrong.

Do not treat either registration as a substitute for the other.

## Current observed failure

**User observation, 2026-11-29:** Claude has backported an item; ReSkate Launcher detects it; the item does not render in game.

This is an observation, not a reproduced test in this review. It does not yet establish:
- whether the runtime reports the mod as successfully merged;
- whether the in-game item catalog contains the item;
- whether the item can be selected/equipped;
- whether the equipped item has no mesh, an invisible mesh, a fallback mesh, or an appearance/material failure;
- whether the item is rejected due to a missing dependency or incorrect bundle mapping.

The exact symptom needs to be split into: "launcher lists it", "in-game catalog lists it", "it can be equipped", and "it is equipped but visually absent." These identify different pipeline stages.

## Diagnostic sequence

Use one test at a time and preserve the outputs.

### 1. Establish whether ReSkate accepted the mod

- Check that the FBMOD is enabled and placed in the intended Mods folder.
- Confirm its game version matches the installed ReSkate-supported game build.
- Check the current mod status in the launcher / in-game Mods page.
- Read logs/ReSkate.log beside Skate.exe, as documented by upstream ReSkate. If the installation uses a different ReSkate root, locate that installation's logs directory.
- Record warnings about outdated mods, unreadable bundles, missing assets, conflicts, rejected variants or merge failures.

If ReSkate left the mod out, do not debug model rendering yet.

### 2. Confirm the item is in a game-loaded bundle

For the item EBX and its supporting assets:
- record the source TOC and bundle names;
- record the generated project/mod bundle names;
- confirm the bundle is present in the corresponding game TOC;
- confirm the mod TOC contains Patch-backed entries for the new/changed assets;
- ensure the item EBX is not only in a custom map/superbundle bundle.

This is one of the most important checks because the upstream item reader explicitly ignores bundles that the game does not load for items.

### 3. Inspect the item EBX itself

Record:
- EBX path and file GUID;
- root type (the Dickies donor example is DelMarBaseItemAsset);
- exported item instance GUID and class/type;
- Key and Name;
- HashedAssetKey;
- DelMarCustomizationItemData fields;
- every AssetPaths entry and its AssetTypeId.

For a normal clothing item, confirm that each AssetPaths path resolves to an EBX of the expected root type:
- type 1 to a DingoMorphPreset;
- type 2 to a base mesh asset when present;
- type 3 to an AppearanceShaderExpressionPreset.

Don't let a resolver select an arbitrary candidate just because a basename matches. Keep the full path, expected root type, GUID and bundle location together.

### 4. Check collection registration independently

- Confirm that the item file GUID is the imported target.
- Confirm that the import's class GUID matches the exported instance in that item EBX.
- Confirm that the Items array contains an external pointer to the correct import-table index.
- Check for duplicate/conflicting collection entries.
- Confirm the collection is actually the collection read by the installed game version; the backporter's current 0.32.0 path is version-specific.

A malformed collection registration can make the item undiscoverable even when the item EBX and texture files exist.

### 5. Check appearance-preset registration and its dependency graph

For the type-3 appearance preset:
- verify it is packaged as an EBX with the expected root type;
- follow all EBX imports;
- collect all RES references, including the raw EFIX resource-reference slots;
- verify each Texture resource ID resolves in the correct Data/index context;
- parse Texture headers and verify the referenced pixel chunks are available;
- follow the material/shader parameter imports and any linked texture assets;
- confirm the preset path and bundle index are in the ReSkate cas_main_bundlereftable;
- confirm the mapped bundle is the bundle that actually carries the asset, not merely a same-looking path string.

A texture header existing without its pixel chunk is not a complete texture. A RES existing without its expected payload metadata is not necessarily usable.

### 6. Check shape, MeshSet and geometry

For type 1/2 shape references and any mesh resources:
- verify the expected MeshSet RES exists and its resource type is correct;
- record resource ID, name, type, metadata and bundle locations;
- parse every LOD, section and material name;
- resolve every LOD geometry chunk GUID;
- verify the geometry chunk is present in a bundle or superbundle TOC where the game can find it;
- compare LOD count, section names, vertex/index layouts, skeleton expectations and shape targets against a known-good ReSkate donor.

A same-name MeshSet with the same LOD count and material-name signature is only a structural candidate. It does not prove geometry, bind pose, skeleton, morphs, scale, or materials are compatible.

### 7. Test a controlled minimal variant

Create two experiments from the same base item and same bundle placement:

A. Use the known-good ReSkate donor's complete type-1/type-2/type-3 references and MeshSet, changing only the item identity and collection registration.

B. Change one layer at a time: first appearance preset, then textures/materials, then morph/base mesh, then geometry.

If A renders but B does not, the new dependency layer is isolated. If A does not render, the failure is more likely item registration, item key/slot semantics, bundle placement or the way the item is being selected/equipped.

Do not change bundle names, EBX GUIDs, preset references, MeshSet and textures simultaneously. That makes the cause ambiguous.

## Hypotheses, not findings

These are plausible explanations, not conclusions:

- The item is found by the launcher's added-item scanner but one or more required EBX files are not included in the merged bundle.
- Its type-3 appearance preset exists but is not registered correctly in cas_main_bundlereftable.
- The item collection points to the wrong class GUID or wrong collection version/path.
- One AssetPaths type/path is wrong, omitted, or points to a source-only asset.
- A texture EBX or RES has been reused by name/type even though its pixel chunk, shader inputs or metadata are not equivalent.
- A MeshSet was reused because its name/type or LOD/material signature matched, but the geometry or skeleton/shape-target data is incompatible.
- A geometry/texture chunk exists in the mod file but is not referenced/placed in the correct TOC/superbundle/bundle.
- The item is in the catalog but is gated by the wrong item key, slot/type, category, season or ownership/unlock metadata.
- A mismatch exists between the converter's FBMOD conventions and the installed ReSkate/Studio version.

None is proven by the current "Launcher detects it but it does not render" report.

## Minimum useful evidence to gather next

For the failing Claude-produced item, preserve:

1. Exact FBMOD, and FBPROJECT if Claude generated one.
2. ReSkate Launcher/runtime version and installed game build.
3. The mod status and relevant ReSkate.log section from launch.
4. Exact item EBX path, file GUID, root type, exported instance GUID and Key.
5. Full AssetPaths list including AssetTypeId.
6. Item collection entry and its import/class GUID pair.
7. Appearance preset path plus BundleRefTable row and resolved bundle.
8. Complete dependency graph for the item, including unresolved EBX/RES/chunk nodes.
9. MeshSet/texture resource summaries and all geometry/pixel chunk GUIDs.
10. A precise description of whether it appears in the launcher only, in the in-game catalog, is selectable/equippable, or is equipped but invisible.

With those inputs, debug the first failed resolution stage rather than guessing at a global rendering bug.
