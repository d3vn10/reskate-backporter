# ReSkate Backporter discovery notes

A durable technical notebook for the backporter work: Frostbite containers and identifiers, ReSkate data layout, EBX and resource structure, ReSkate Studio project/mod behavior, the Rust implementation, and the experiments used to validate it.

These notes describe the specific *skate.* / ReSkate implementation being investigated. They are not a claim that every Frostbite title or build uses identical layouts.

## Claim labels

- **Confirmed in source**: directly visible in this repository or a linked format implementation.
- **Observed in a test**: a command run against actual files produced the recorded output. This does not automatically prove every project behaves the same way.
- **Working interpretation**: current code relies on the explanation, but it still needs another independent check.
- **Open**: the value or behavior is not established. Do not hard-code it without new evidence.

Similar field names do not imply identical serialization formats. Where formats differ, the notes identify which writer/reader is being discussed.

## Contents

| Document | Subject |
|---|---|
| [01 Architecture](01-architecture.md) | Project purpose, pipeline, and subsystem boundaries |
| [02 Rust codebase](02-rust-codebase.md) | Crates, modules, binaries, data types, and caches |
| [03 Data folders and TOCs](03-data-folders-and-tocs.md) | Data, layout.toc, superbundles, base/Patch locations, install chunks |
| [04 Bundles, manifests, CAS](04-bundles-manifests-cas.md) | Bundle regions, manifest rows, file locations, CAS payloads |
| [05 EBX documents](05-ebx-documents.md) | EBX sections, instances, imports, pointers, GUIDs, rewriting |
| [06 RES, textures, MeshSets, chunks](06-res-textures-meshsets-chunks.md) | Resource identity, texture headers, mesh geometry, chunk metadata |
| [07 FBMOD format](07-fbmod-format.md) | ReSkate Studio FBMOD v6 layout and byte-comparison method |
| [08 FBPROJECT and Studio](08-fbproject-and-studio.md) | Backporter RSPROJT1 v2 schema and Studio project-loader behavior |
| [09 Cosmetic backport pipeline](09-cosmetic-backport-pipeline.md) | Dependency discovery, donor usage, asset processing, validation |
| [10 Collections and BundleRefTable](10-collections-and-bundlereftable.md) | Item collection registration and appearance-preset registration |
| [11 Experiments and open questions](11-experiments-and-open-questions.md) | Failures, fixes, measured comparisons, unresolved work |
| [12 Commands and validation](12-commands-and-validation.md) | Cargo commands, run configurations, repeatable tests |
| [13 Glossary and references](13-glossary-and-references.md) | Terminology and source code links |
| [14 Studio tools and external references](14-studio-tools-and-external-references.md) | Studio/CLI locations, validation oracle, hash functions, studio-plus-one notes |
| [15 Asset handling and backport plan](15-asset-handling-and-backport-plan.md) | How the Frostbite/ReSkate crates handle identities and costumes; gaps; the staged plan |

## Scope and date

Written against d3vn10/reskate-backporter main as of **2026-11-28**, plus the linked Frostbite, Primase, ReSkate, and Frosty reference code. The repository source can change after these notes are committed.

The current target is *skate.* / ReSkate, profile Skate, game version 625200, and the game's externally supplied oo2core_9_win64.dll loaded as Oodle V9. Do not assume the tools are universal for other Frostbite games.

## Maintenance rule

When changing a reader or writer, update the relevant note with:
1. the exact field or behavior changed;
2. the source file/function that establishes it;
3. a sample or test proving it;
4. any remaining uncertainty.

Prefer reproducible observations over unqualified statements such as "Studio always does this."

## Expanded handoff material added 2026-11-29

The original format/implementation notes above remain the reference for detailed structures. These newer files add repository-wide context and a focused rendering diagnosis:

- **14-repository-inventory-and-source-map.md** — the connected ReSkate-related repositories, external sources, snapshot archive limitations and which source should answer which question.
- **15-runtime-item-discovery-vs-rendering.md** — upstream item-reader behavior, the typed AssetPaths rules, and a step-by-step diagnosis for items that appear in the launcher but not in game.
- **16-evidence-ledger.md** — source-confirmed facts, report-backed observations, user observations and unproven hypotheses in separate sections.
- **17-conversation-and-project-timeline.md** — reconstructed development history from saved conversations, code excerpts, logs and reports.
- **18-primase-and-asset-extraction.md** — Primase crates, Frostbite extraction, Oodle, donor graph tooling, MeshSet/rail export and asset-dumper history.
- **19-claude-handoff.md** — suggested reading order, evidence rules and the next debugging workflow.
- **20-other-project-handoffs.md** — links to the additional project-specific Claude handoffs in the user's other repositories.

### Current failure under investigation

As of 2026-11-29, the user reports that a Claude-generated backport is detected by ReSkate Launcher but does not render in game. This is a user observation, not an independently reproduced result. Treat launcher discovery, runtime merge acceptance, item registration, equipping and rendering as separate validation stages.

### Important typed AssetPaths correction

The inspected upstream ReSkate item reader distinguishes three AssetTypeId values: **1 = morph preset, 2 = base mesh, 3 = appearance preset**. Earlier notes that mention only type 1 and type 3 are incomplete for items that use a separate base-mesh path. See 15-runtime-item-discovery-vs-rendering.md.

### Evidence labels

Continue using the labels already defined in this README: confirmed in source, confirmed by output, user-observed, hypothesis and needs re-test. A parsed FBMOD or a launcher-discovered item is not evidence that the cosmetic renders.

