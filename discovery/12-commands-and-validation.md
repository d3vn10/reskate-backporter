# Commands and validation

Run commands from the repository root.

## Build and check

    cargo check
    cargo build --release

## Build index caches

    cargo run --release -- index "G:\Game\Data" "G:\Game\oo2core_9_win64.dll" ".\out\source_game.bin"
    cargo run --release -- index "G:\ReSkatePlus\Data" "G:\ReSkatePlus\oo2core_9_win64.dll" ".\out\reskate_game.bin"

The cache stores manifest locations and identity maps, not every decoded asset payload. Rebuild after the corresponding Data folder changes.

## Discover new and removed item paths

Discovery is a standalone binary. Either input can be a Data folder or its matching `.bin` index cache:

    cargo run --release --bin discover -- `
      "G:\Game\source_game.bin" `
      "G:\ReSkatePlus\reskate_game.bin" `
      ".\out\discovery"

When both inputs are `.bin` caches, the Data folders and Oodle DLL are not opened or required, and the Oodle argument can be omitted. If either input is a Data folder, add the Oodle DLL before the output folder; Oodle is used only to build the uncached side's index. The output contains `new_items.txt`, `removed_items.txt`, `new_items.json`, and `scan_summary.txt`.

## Export an item catalog

`catalog-export` (also `cargo run --bin catalog-export`) writes every item document of one install with all fields of its item instance, its typed AssetPaths and the EBX documents it reaches. The input can be a Data folder or an index cache; payloads are always read, so the Oodle DLL and the Data folder are required (`--data` overrides a cache's stored path).

    cargo run --release -- catalog-export `
      "G:\ReSkatePlus\reskate_game.bin" "G:\ReSkatePlus\oo2core_9_win64.dll" ".\out\catalog-61013" `
      --texture-info

    # Newer build, marking what the older catalog lacks:
    cargo run --release -- catalog-export "G:\Game\source_game.bin" "<oodle>" ".\out\catalog-61201" `
      --baseline ".\out\catalog-61013\catalog.json"

Output: `catalog.json` (full), `catalog.txt` (readable), `catalog.csv` (one row per item), `types.txt` (root type counts under the prefixes; use it to pick `--type`). `--help` lists every option (prefixes, types, name filters, fields, columns, reference buckets, follow depth).

- Working interpretation: items are documents with an instance type containing `ItemData` (default `--type`); build kit parts may use another type, so check `types.txt` and widen with `--type` or `--all-types`.
- Enum fields print the member name from the document's reflection table; imports print the referenced asset name.
- References are exact only (import file GUID, or a string equal to an indexed EBX name). Textures reached only through ShaderBlockDepot material keys (doc 15 part 5) are not listed yet.
- Open: not yet run against real data (written 2026-12-04).

## Newer builds whose EBX do not parse (61201)

- Observed in a test (2026-12-06, 61201): manifests list fine (6762 thumbnail textures, every TOC), but every EBX fails `ebx::read` with "RIFF at 0x0: must hold exactly one REFL or RFL2 chunk". Working interpretation: a changed EBX container layout (new or extra RIFF chunk). Open: dump one document's chunk ids and extend the reader.
- `catalog-export --keep-unparsed /own_` still lists such documents: path, locations, `item_type: "unparsed"`, `fields.parse_error`. Textures need no EBX (texture-export reads texture RES directly), so thumbnails export normally.

## Export textures by name, id or in bulk

`texture-export` (`cargo run --release --bin texture-export`) decodes texture RES (header + pixel chunk) to PNG. It selects texture resources (type `0x6BDE20BA`) straight from the bundle manifests, so it needs no EBX parsing and no index cache, and works on any build whose manifests list.

    # every item thumbnail of a build
    cargo run --release --bin texture-export -- "G:\...\Data" "G:\...\oo2core_9_win64.dll" ".\out\thumbs-61201" --thumbnails
    # only thumbnails that are new since an earlier build (its texture-export.tsv or textures.tsv)
    ... --thumbnails --baseline ".\out\thumbs\texture-export.tsv"
    # one texture by path or by id
    ... --name thumbnail/tool/own_sticker_adidas_00001
    ... --rid 0x1234abcd... | --guid <EBX file GUID> | --chunk <pixel chunk GUID>
    # inventory only (no decoding), to compare builds
    ... --thumbnails --list

- Selectors combine: `--name`, `--names` (text list or any JSON), `--prefix`, `--contains`, `--thumbnails` (= `--prefix thumbnail/`), `--rid` (hex or decimal), `--guid` (texture EBX file GUID; the EBX of the same name in the same bundle is read for its GUID), `--chunk` (pixel chunk GUID; only texture headers in bundles that list the chunk are read). GUIDs are accepted in either byte order (text form or as stored).
- Output is `<out>/<asset name>.png` plus `texture-export.tsv` (name, size, format, status) and `texture-export.txt` (TOCs that could not be listed, names not found). `--list` writes `textures.tsv` (name, rid, file GUID when read, size, format, mips, chunk, toc, bundle) instead. Existing PNGs are skipped unless `--overwrite`, so a run resumes.
- A TOC that cannot be listed is reported and skipped (Working interpretation: newer builds may add superbundles or manifest variants the reader does not handle yet). A pixel format outside the table is reported as `format N not decoded`, and the summary line counts formats seen, so new ids in a newer build show up instead of being guessed.
- Decode path as `cosmetic-export`: formats 18/20, 23/24, 54-57 (BC1), 58/59, 60/61, 66/67 (BC7); the whole chunk from the TOC chunk table when the bundle holds only a tail.
- Observed in a test (2026-12-05, 61013): 5851 thumbnails exported, all format 67; `D:\Pictures\skate wiki\thumbnail` (60929 dump) matched by name and near-identical pixels. 4x4 textures are placeholders, skipped by `--min-dim 8`.
- Open: 61201 not yet run with this version.

## Export cosmetic meshes (GLB), one or many

`cosmetic-export` (`cargo run --release --bin cosmetic-export`) writes each item's LOD 0 MeshSet as a GLB. Bulk form (one pass over the manifests, then one GLB per item):

    cargo run --release --bin cosmetic-export -- "G:\...\Data" "G:\...\oo2core_9_win64.dll" ".\out\models" `
      --names ".\data\cosmetics.json" --static --max-tex 1024

- Items: `--name` (exact), `--names` (text list, or any JSON: strings starting with a `--prefix`, default `items/`), `--prefix`.
- Output: `<out>/<item name>.glb` (`--flat` for file names only), `cosmetic-export.tsv` (item, written/skipped/failed, sections, vertices, base colour texture, note) and `cosmetic-export.txt` (per-item details). Existing GLBs are skipped unless `--overwrite`, so a run resumes.
- Material: per section key, the ShaderBlockDepot entry's texture whose name ends in a colour suffix (`_co`, `_d`, ...; same table as `source_texture_role`) becomes the embedded base colour (PNG). No appearance-preset compositing, so colourway tints are missing (Working interpretation; the kader sneaker's white render points the same way, doc 14). `--no-embed` skips it, `--png` also writes every depot texture to `<item>.textures/`.
- `--static`: no skeleton or skin (bind-pose positions are the stored positions). Without it, sections with blend data are skinned to the render skeleton; sections whose joint ids exceed the skeleton, or without blend data, are written unskinned (earlier versions wrote zero weights, which collapses vertices in three.js).
- Items without a mesh AssetPath (type 2) are listed as `skipped: no mesh`.
- The old form `cosmetic-export <Data> <dll> <item> <out>` still works (= `--name <item> --flat --png`, writes `report.txt`).
- Open: not yet run in bulk on real data (written 2026-12-05); which non-character items (decks, build kit) have type-2 meshes and how they are oriented is unchecked.
- Site use: the GLB tree feeds skate-cosmetics-catalog's `tools/prepare_models.py` (compression) and `tools/apply_models.py` (links by `gamePath`).

## Compare a source cosmetic to a ReSkate donor

    cargo run --release -- compare `
      "G:\Game\Data" `
      "G:\ReSkatePlus\Data" `
      "G:\Game\oo2core_9_win64.dll" `
      ".\out" `
      "items/cust_tops/source_item" `
      "items/cust_tops/reskate_donor"

Either Data-folder argument can be replaced with its .bin index cache.

## Inspect BundleRefTable

    cargo run --release -- inspect-bundlereftable `
      "G:\Game\Data" `
      "G:\ReSkatePlus\Data" `
      "G:\Game\oo2core_9_win64.dll" `
      ".\out\bundle-ref-inspection"

The command writes decoded .res, .meta, and .txt files for source and ReSkate. The raw resource and metadata files are the strongest evidence; text may include candidate section interpretations.

## Inspect external references

    cargo run --release -- inspect-external-refs `
      "G:\ReSkatePlus\Data" `
      "G:\ReSkatePlus\oo2core_9_win64.dll" `
      ".\out\external-refs" `
      "items/_seasons/0.32.0/ownables/0.32.0_itemcollection"

## Trace a GUID

    cargo run --release -- trace-guid `
      "G:\Game\Data" `
      "G:\ReSkatePlus\Data" `
      "G:\Game\oo2core_9_win64.dll" `
      ".\out\guid-trace" `
      "00000000-0000-0000-0000-000000000000" `
      ".\out\source_item.fbproject"

Replace the placeholder GUID and project path with actual inputs.

## Default extraction mode

If the first CLI argument is not a named subcommand, the main executable treats it as the Data folder/cache for default extraction/report mode:

    cargo run --release -- `
      "G:\ReSkatePlus\Data" `
      "G:\ReSkatePlus\oo2core_9_win64.dll" `
      ".\out" `
      "items/cust_tops/example_item" `
      625200 `
      64

The item path, game version, and graph depth can be defaulted by the program; explicit values make tests reproducible.

## FBPROJECT to FBMOD

This binary expects the backporter's RSPROJT1 v2 project layout and an external Oodle DLL:

    cargo run --release --bin fbproject-to-fbmod -- `
      ".\out\dickies_tightcrop_pink.fbproject" `
      ".\out\dickies_tightcrop_pink.backport.fbmod" `
      "G:\ReSkatePlus\oo2core_9_win64.dll"

The converter loads Oodle V9, reads the project, builds the H32 lookup, encodes each decoded payload into CAS with Oodle or raw fallback, writes the FBMOD, reads it back for validation, and writes the output.

## Byte-for-byte FBMOD comparison

    cargo run --release --bin compare-fbmods -- `
      ".\out\dickies_tightcrop_pink.fbmod" `
      ".\out\dickies_tightcrop_pink.backport.fbmod"

Interpretation:
- RESULT: IDENTICAL means all bytes match;
- RESULT: DIFFERENT prints first differing offset/hex context and parsed differences when both files parse.

For chunk differences, inspect both Entry.bundles and ChunkInfo.added_bundles. They are different fields. Payload differences include CAS codec and decoded/stored lengths.

## IntelliJ IDEA run configurations

The repository contains:
- .run/FBPROJECT to FBMOD.run.xml;
- .run/Compare FBMOD files.run.xml.

The converter configuration has example input/output paths and the Oodle path G:/ReSkatePlus/oo2core_9_win64.dll. Update paths for another machine/sample. The comparison configuration compares the selected Studio and converted FBMOD files.

## Recommended parity sequence

1. Generate the FBPROJECT with the main compare command.
2. Open it in ReSkate Studio and compile it.
3. Save Studio's FBMOD without altering the project.
4. Convert the same FBPROJECT with fbproject-to-fbmod.
5. Compare with compare-fbmods.
6. If different, use the parsed report to identify the first differing field class.
7. Change one serialization behavior at a time, rebuild, reconvert, and compare again.
8. Even after exact equality, install and test in-game.

Do not compare a Studio FBMOD built from an older project with a converted FBMOD from a newer project and treat every difference as a serializer bug.
