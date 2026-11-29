# Claude handoff instructions

**Current task:** continue the cosmetic backport work in this repository and diagnose an item that is reportedly detected by ReSkate Launcher but does not render in game.

## Read these first

1. README.md
2. discovery/README.md
3. discovery/01-architecture.md through discovery/13-glossary-and-references.md
4. discovery/14-repository-inventory-and-source-map.md
5. discovery/15-runtime-item-discovery-vs-rendering.md
6. discovery/16-evidence-ledger.md
7. discovery/17-conversation-and-project-timeline.md
8. discovery/18-primase-and-asset-extraction.md
9. this file

The original discovery documents are still the primary format and implementation notes. The new files consolidate repository scope, the runtime diagnostic and historical evidence.

## Evidence discipline

For every material claim, label its basis:

- **Confirmed in source:** exact source function or structure was inspected.
- **Confirmed by output:** a saved report, binary comparison or parser output shows it.
- **User-observed:** the user reported it, but it has not been reproduced in this session.
- **Hypothesis:** plausible but not established.
- **Needs re-test:** previously implemented or measured, but the latest source/output has changed.

Never turn a hypothesis into a fact just because it explains the symptom. Preserve contradictory results and old/new states with dates and commit hashes.

## Current symptom: launcher detects it, game does not render it

The user says a Claude-generated backport is now detected by ReSkate Launcher but is not rendering in game.

Do not assume that:
- launcher detection equals successful runtime merge;
- a thumbnail equals a usable appearance preset;
- a valid FBMOD means every EBX/RES/chunk reference exists;
- collection registration equals BundleRefTable registration;
- a same-name/same-type donor asset is semantically compatible;
- matching FBMOD file size means matching Studio output;
- a model with matching LOD count/material names is compatible with the target skeleton or morphs.

First determine exactly what "detected" means:
- listed by the launcher's mod item scan;
- visible in the launcher's mod status page;
- visible in the in-game cosmetic catalogue;
- selectable/equippable;
- equipped, but visually invisible or missing material.

Then follow discovery/15 step by step. Obtain the exact FBMOD and FBPROJECT, the ReSkate version/game build and relevant logs/ReSkate.log. Inspect the first stage that fails.

## ReSkate item-specific source facts

The inspected upstream ReSkate source includes an item reader that:
- matches mod TOCs to game TOCs;
- matches bundle names to bundles the game already loads;
- requires a Patch-backed file in the bundle region;
- reads added/changed item EBXs;
- extracts the item content and AssetPaths.

The inspected source labels AssetPaths types:
- 1 = Morph preset;
- 2 = Base mesh;
- 3 = Appearance preset.

For standard clothing cosmetics, verify every required path and its expected root type. Follow appearance preset imports and RES/Texture/chunk dependencies. Check collection and cas_main_bundlereftable independently.

The inspected source revision is not proof of the user's exact runtime version. Pin the actual runtime release/commit before making version-specific assumptions.

## Backporter implementation boundaries

The current project is designed to:
- compare source and ReSkate Data separately;
- resolve exact EBX/RES/chunk identifiers;
- construct a source dependency graph;
- reuse compatible ReSkate assets where justified;
- extract new/changed dependencies where needed;
- process item EBXs, appearance presets, textures, meshes, thumbnails and collection registration;
- write an editable FBPROJECT;
- compile it through ReSkate Studio or the project's converter.

Do not remove or bypass existing run configurations or CLI behavior while debugging. Preserve report generation and current command-line argument order. Run the existing checks before and after edits.

Do not rewrite all of main.rs to work around a missing helper. Inspect current types and functions first; prefer small, testable changes.

## Known FBPROJECT / FBMOD caveats

- The FBPROJECT writer uses the project's custom RSPROJT1 v2 representation, not a general-purpose specification.
- The converter writes FBMOD using the ReSkate Studio/Frosty v6 variant and Oodle V9.
- The converter source contains a guarded marker patch at offset 0x2CD, replacing the known pre-patch bytes DD 4B 3E with 5D 8B 30.
- Earlier Oodle output matched Studio file size at 271,085 bytes for pink Dickies, but a byte/structural mismatch remained at 0x2CD at that time.
- Earlier H32/added_bundles corrections were not marked as fully re-tested against a fresh Studio build in the saved notes.

Therefore, when changing serialization, compile the same FBPROJECT with both ReSkate Studio and the converter, then compare bytes and parsed structures. Do not assume the three-byte marker adjustment proves full Studio parity.

## Safe next workflow

1. Inspect current Git status and branch; record HEAD.
2. Read the current converter and project writer before editing.
3. Run cargo check/build and the repository's existing validation commands.
4. Obtain the exact Claude FBMOD/FBPROJECT and inspect its file metadata, entries, bundles, payloads, CAS blocks, EBX GUIDs, resource IDs and chunk GUIDs.
5. Identify the exact target item EBX and verify that it is in a bundle the installed game loads.
6. Verify collection import file GUID and exported class GUID.
7. Verify typed AssetPaths: type 1, type 2 if present, type 3.
8. Verify every appearance preset EBX import and RES reference; check cas_main_bundlereftable.
9. Verify every MeshSet and Texture resource plus geometry/pixel chunk placement.
10. Read ReSkate's runtime merge log and record whether the mod was accepted or left out.
11. Change only one layer at a time; compare to a known-good ReSkate donor.

## Report format

At the end of a debugging pass, provide:
- exact repository commit used;
- exact game and ReSkate version/build used;
- files changed;
- command lines run and exit status;
- test results;
- what was proven;
- what remains a hypothesis;
- the next single experiment that most reduces uncertainty.

The goal is a working item that is selectable and visibly rendered. Parser acceptance and launcher detection are intermediate results only.
