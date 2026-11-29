# Repository inventory and source map

**Review date:** 2026-11-29  
**Purpose:** identify every connected repository that could contribute to the ReSkate/Frostbite investigation, and distinguish primary implementation sources from adjacent tools.

## Coverage and confidence

The connected GitHub account repository list was enumerated and the recursive trees of the relevant projects were inspected. The ReSkate-related source repositories below were reviewed at the path/manifest level, with key implementation files opened. This is not a claim that every source file in every repository was line-by-line audited.

Older local working copies and snapshot archives appear in saved conversation artifacts. Some of those trees are no longer directly accessible through the connected GitHub account. Their role is recorded, but conclusions that depend on unseen file contents remain provisional.

## Primary repositories

### d3vn10/reskate-backporter

**Role:** active Rust backport/conversion tool. This is the repository containing this discovery folder.

Key paths:

- src/main.rs: source-vs-ReSkate indexes, EBX dependency graph, donor comparison, asset extraction/reuse, item collection updates, BundleRefTable merge, FBPROJECT writing, report generation.
- src/bin/fbproject-to-fbmod.rs: custom FBPROJECT reader and FBMOD serializer/converter, Oodle CAS compression, Studio marker handling.
- src/bin/compare-fbmods.rs: structural and byte-level comparison of two FBMODs.
- discovery/: current technical notebook.
- out/: captured projects, FBMODs, EBX dumps, donor graphs, BundleRefTable inspection, GUID traces, and comparison reports.

Important dependencies from Cargo.toml:

- frostbite-formats 0.3: Frostbite TOC, bundle, EBX, RES, chunk, FBMOD and related format readers/writers.
- primase-core 0.2, primase-animation 0.2, primase-frostbite 0.2, primase-reskate 0.2, primase-texcodec 0.2.
- primase-foundations 0.3.
- serde / serde_json and half.

The backporter is a format-aware converter for the supported skate. / ReSkate Studio conventions. It is not a general-purpose Frostbite modding library.

### d3vn10/ReSkatePlus

**Role:** user's ReSkate SDK/runtime/launcher source tree. It is the most relevant local source for how ReSkate applies mods, reads assets, registers item sources, and exposes runtime features.

The inspected tree contains the following relevant areas:

- Engine/Resource: bundle_ref_table, cas_codec, ebx_document, mesh_set, toc and associated readers/writers.
- Engine/Vfs: mod_catalog, mod_items, mod_item_sources, mod_merge and its component files, mod_asset_filter / mod_asset_metadata, plus tests for item choices, BundleRefTable, added assets, mesh checks, merge conflicts and build stamps.
- Extension/Customization: local_cosmetic_catalog.
- Extension/Multiplayer/Remote: native_cosmetics and cosmetic recipe code.
- Fingerprint/build data under Engine/Game/Build/20260929.

This repository contains two distinct kinds of evidence:
1. format and loader implementation, which can confirm what this branch does;
2. version-specific runtime fingerprints/addresses, which are build-specific and must not be reused against a different Skate.exe without validation.

Do not assume that a feature in this fork exists in the exact ReSkate runtime the user currently has installed. Check the local ReSkate version and build before using version-specific offsets or runtime contracts.

### d3vn10/skate-fingerprinter

**Role:** reverse-engineering support for the in-process skate. executable.

The inspected repository has 423 paths. Its Fingerprints/20260929 data includes local cosmetic catalog, native cosmetics, mesh settings, skater body/model/skeleton/render/slot headers and related build-specific information.

Use it for:
- locating and documenting native runtime structures;
- checking cosmetic catalog and mesh-settings assumptions;
- mapping known functions/addresses to the 20260929 build.

Do not use the fingerprints as universal addresses. They are evidence about the fingerprinted executable only. They do not prove an FBPROJECT or FBMOD is serialized correctly.

### d3vn10/studio-plus-one

**Role:** separate ReSkate Studio+ mod-authoring and asset inspection tool.

Its README describes:
- browsing game assets;
- editing EBX properties;
- previewing/exporting textures, meshes, sounds, videos, levels and clips;
- replacing meshes and creating selectable board items;
- opening FBPROJECT projects and exporting FBMODs;
- building/installing mods;
- command-line and MCP command interfaces.

The inspected tree has a native layer for asset indexes, EBX, MeshSet, glTF, FBPROJECT and FBMOD handling, plus third_party ReSkate engine code and Blender integration.

This is a valuable independent validation/reference tool. It is not proof that the backporter's custom serializer matches Studio+. Compare the exact files and output from the same project and game build. Studio+ itself documents that its build targets a particular Skate.exe and should be rebuilt after a game update.

Relevant areas:
- src/native/
- src/commands/cosmetic_commands.cpp
- src/gui/cosmetics_page.cpp
- docs/discovery/reskate-cli-commands.json
- third_party/reskate/Engine/Resource and Engine/Vfs.

### d3vn10/ReSkateMusicPacker

**Role:** music-packing project that also contains a useful ReSkate resource/VFS implementation subset.

The inspected tree includes:
- Engine/Resource/binary_bundle
- bundle_ref_table
- cas_codec
- ebx_document / ebx_writer
- toc
- Engine/Vfs/game_bundles
- CAS codec tests.

This is a supporting implementation reference for ReSkate's resource and container handling, not the primary cosmetic loader or the active backport project.

## Adjacent user repositories

### d3vn10/2010-rust-rewrite-mashup

This is a separate Skate-era Rust rewrite/reimplementation project with asset, animation, geometry and renderer modules. It may be useful for general game-engine, geometry, animation or rendering ideas, but it is not the 2025 skate. Frostbite/ReSkate asset pipeline. Do not assume its geometry formats or runtime contracts apply to the current cosmetic backport.

### d3vn10/codeimage

A code editor project. No relevant ReSkate/Frostbite paths were found in the inspected tree.

### d3vn10/swarm-login_fix

An unrelated login fix repository. No ReSkate/Frostbite-related paths were found in the inspected tree.

### d3vn10/steam-idler-plus

No ReSkate/Frostbite-specific source paths were identified in the inspected tree. It is not part of the asset pipeline.

### d3vn10/YimMenuV2

A separate game-mod menu project. No ReSkate/Frostbite asset-pipeline dependency was identified for this work. Do not mix its GTA-specific data or formats with Skate/ReSkate.

## External source repositories

### Dingo-Shenanigans/ReSkate

**Role:** upstream ReSkate implementation. This is the primary external source to consult for current mod loading and runtime behavior.

The inspected main branch includes the same major Engine/Resource and Engine/Vfs systems listed above. The README says mods in Mods/ are merged into the game at launch, describes the supported game build, and documents the runtime log path as logs/ReSkate.log beside Skate.exe.

Important source observations from the inspected code:
- Engine/Vfs/mod_store_copies.cpp reads mod-added/changed item EBXs from bundles that correspond to bundles in the game TOCs. The code explicitly states an item only loads from a bundle the game loads.
- Engine/Vfs/mod_items.cpp has a separate scan path that reads mod item EBXs and follows CDN thumbnail texture imports for launcher display.
- Engine/Vfs/mod_merge_combine.cpp contains special handling for DelMarItemCollectionAsset lists.
- Engine/Resource/bundle_ref_table.cpp implements appearance-preset bundle registration.

A source file search result referenced upstream commit 086fb03ea3ffe416f858fe48c34fcf4bb7aab6aa. When investigating an installed runtime, check its exact version/commit instead of assuming this branch is identical.

### FourthStudio/ReSkate-Animator-Studio

**Role:** Animator Studio fork of ReSkate, inspected as a related external source. It shares the core ReSkate resource/VFS source layout and includes Animator Studio assets. It is useful for comparing Studio-side behavior, but check its commit against the exact Studio executable that produced a reference FBMOD.

## Local projects and artifacts recovered from saved conversations

### C:\Users\devan\source\repos\primase

This local repository path was repeatedly used in prior work. It was not present among the connected GitHub account repositories and was not directly opened from a live GitHub tree in this review. Information about its use below comes from saved conversation context, checked-in backporter dependencies, and recorded command output.

### ReSkate source snapshots and comparison archive

A saved ReSkate file map records 11 local source snapshots, including:
- reSk8Plus source;
- ReSkate source;
- ReSkate-AnimatorStudio source;
- ReSkate root;
- ReSkate-Animator-Studio root and copy;
- ReSkatePlus launcher;
- MIA ReSkatePlus;
- ReSkate main;
- ReSkate-mods-choose-items.

The comparison archive was described as containing 2,456 content-difference patches, 838 whitespace-only comparisons and 39 paths unique to one snapshot. The inventory was feature-focused, not a full mirror of all source files. It identifies candidate donors for the item chooser, Animator Studio, outfit shuffler, and asset dumper, but does not prove every unchanged dependency or call chain.

## How to use the repositories together

Recommended authority order for a question:

1. Exact current source of the user's backporter: what the tool actually writes.
2. Exact ReSkate runtime source/build used by the user's installation: what the game loader actually accepts.
3. Exact ReSkate Studio build/reference project: what Studio writes for the same source assets.
4. frostbite-formats / Primase readers: how on-disk structures are decoded and represented.
5. Donor-probe and output reports: what the current Data folders actually contain.
6. Saved conversation notes: useful context, but lower confidence than reproducible output or source code.

Keep format knowledge, tool behavior and runtime behavior separate. A valid parsed FBMOD, a launcher-discovered item, and a visible in-game cosmetic are three different validation milestones.
