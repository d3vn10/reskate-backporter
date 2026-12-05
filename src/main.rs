#![allow(unsafe_code, reason = "Loads the Oodle DLL supplied by the user from their own game installation.")]

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    env,
    error::Error,
    fmt::Write as FmtWrite,
    fs,
    path::{Path, PathBuf},
};

use frostbite_formats::{
    bundle::{Kind, ChunkMetaBody},
    ebx::{self, Document, FieldType, ImportReference, Pointer, Value},
    fbmod::{self, Body, Entry, Fbmod, Stored},
    folder::{EbxEntry, Folder, Source},
    toc::Loc,
    depot, guid_text, hex, lookup, meshset, tangent, texture,
    listing::Listed,
    names::GuidNames,
    MESHSET, TEXTURE,
};
use primase_animation::{Fit, Placement, RetargetSkin, UnmappedJoints};
use primase_core::{
    pass::{Pass, PassLog},
    Binding, BindingId, Deformation, Influences, JointId, JointMap, Mesh, Primitive, Semantic,
    Skeleton, Skin, Slot, Stream, TexFormat, Topology, WeightRule, World,
};
use primase_frostbite::geometry as frostbite_geometry;
use primase_foundations::compress::oodle::{Oodle, Version};
use primase_reskate::{
    game::skeleton::{read_skeleton, SkateSkeletonAsset},
    hash::{identity as derived_identity, resource_id as derived_resource_id},
    write::quickdrop::{bundle_hash, GAME_VERSION, PROFILE},
};
use primase_texcodec::{Decoder as TextureDecoder, Encoder as TextureEncoder, TexDecoder, TexEncoder};
use serde::{Deserialize, Serialize};

#[path = "catalog.rs"]
mod catalog;
pub(crate) use catalog::run_catalog_export;

const INDEX_CACHE_MAGIC: &[u8; 8] = b"RSBIDX01";
const INDEX_CACHE_VERSION: u32 = 1;

const DEFAULT_ITEM: &str = "items/cust_tops/own_topshirt_dickies_croptightbaseball_00002";
const MAX_UNREAD_IN_REPORT: usize = 25;
const MAX_LOCATIONS_PER_ASSET: usize = 4;
const MAX_LODS_TO_PRINT: usize = 8;
const MAX_MATERIAL_NAMES: usize = 16;

#[derive(Clone, Serialize, Deserialize)]
struct CachedEntry {
    toc: String,
    bundle: String,
    kind: u8,
    index: u64,
    name: String,
    resource_type: Option<u32>,
    resource_id: Option<u64>,
    size: u32,
    file_loc: u64,
    file_offset: u32,
    stored_size: u32,
}

#[derive(Serialize, Deserialize)]
struct IndexCache {
    version: u32,
    data_root: PathBuf,
    guid_names: Vec<([u8; 16], String)>,
    by_name: Vec<(String, Vec<CachedEntry>)>,
    by_basename: Vec<(String, Vec<CachedEntry>)>,
    by_resource_id: Vec<(u64, Vec<CachedEntry>)>,
    by_chunk_guid: Vec<(String, Vec<CachedEntry>)>,
    indexed_documents: usize,
    unreadable_documents: usize,
    unread: Vec<String>,
}

#[derive(Clone)]
struct LocatedAsset {
    entry: Listed,
}

struct FoundAsset {
    entry: Listed,
    decoded: Vec<u8>,
    document: Document,
}

struct GlobalAssetIndex {
    guid_names: GuidNames,
    by_name: HashMap<String, Vec<LocatedAsset>>,
    by_basename: HashMap<String, Vec<LocatedAsset>>,
    by_resource_id: HashMap<u64, Vec<LocatedAsset>>,
    // Chunk names in bundle manifests are the raw 16 GUID bytes rendered as lowercase hex.
    by_chunk_guid: HashMap<String, Vec<LocatedAsset>>,
    indexed_documents: usize,
    unreadable_documents: usize,
}

#[derive(Clone)]
struct AssetPath {
    asset_type_id: Option<String>,
    asset_name: String,
}

fn blank_mod(title: &str, author: &str, game_version: u32) -> Fbmod {
    let embedded = ["Icon", "Screenshot0", "Screenshot1", "Screenshot2", "Screenshot3"]
        .into_iter()
        .map(|name| Entry {
            name: name.to_owned(),
            stored: None,
            bundles: Vec::new(),
            body: Body::Embedded,
        })
        .collect();

    Fbmod {
        version: fbmod::VERSION,
        profile: PROFILE.to_owned(),
        game_version,
        title: title.to_owned(),
        author: author.to_owned(),
        category: String::new(),
        mod_version: "1.0".to_owned(),
        description: String::new(),
        link: String::new(),
        entries: embedded,
        payloads: Vec::new(),
    }
}

fn write_fbmod(path: &Path, m: &Fbmod) -> Result<(), Box<dyn Error>> {
    let bytes = fbmod::write(m)?;
    let read_back = fbmod::read(&bytes)?;
    if read_back.entries.len() != m.entries.len() || read_back.payloads.len() != m.payloads.len() {
        return Err(format!("FBMOD read-back validation failed for {}", path.display()).into());
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn index_entry(
    entry: Listed,
    by_name: &mut HashMap<String, Vec<LocatedAsset>>,
    by_basename: &mut HashMap<String, Vec<LocatedAsset>>,
    by_resource_id: &mut HashMap<u64, Vec<LocatedAsset>>,
    by_chunk_guid: &mut HashMap<String, Vec<LocatedAsset>>,
) {
    match entry.kind {
        Kind::Ebx => {
            let name_key = entry.name.to_ascii_lowercase();
            let basename_key = entry
                .name
                .rsplit('/')
                .next()
                .unwrap_or(entry.name.as_str())
                .to_ascii_lowercase();
            by_name.entry(name_key).or_default().push(LocatedAsset { entry: entry.clone() });
            by_basename.entry(basename_key).or_default().push(LocatedAsset { entry });
        }
        Kind::Res => {
            if let Some(resource_id) = entry.resource_id {
                by_resource_id.entry(resource_id).or_default().push(LocatedAsset { entry });
            }
        }
        Kind::Chunk => {
            by_chunk_guid
                .entry(entry.name.to_ascii_lowercase())
                .or_default()
                .push(LocatedAsset { entry });
        }
    }
}

/// Builds a global EBX GUID/name index plus manifest-only indexes for RES IDs and chunk GUIDs.
/// The latter indexes do not decode resource or chunk payloads.
fn build_global_index(
    source: &Source<'_>,
    folder: &Folder,
    unread: &mut Vec<String>,
) -> Result<GlobalAssetIndex, Box<dyn Error>> {
    let mut guid_names = GuidNames::new();
    let mut done = BTreeSet::new();
    let mut by_name = HashMap::new();
    let mut by_basename = HashMap::new();
    let mut by_resource_id = HashMap::new();
    let mut by_chunk_guid = HashMap::new();
    let mut indexed_documents = 0usize;
    let mut unreadable_documents = 0usize;

    for (toc_index, toc) in folder.tocs.iter().enumerate() {
        println!("Indexing asset manifests: TOC {}/{} - {toc}", toc_index + 1, folder.tocs.len());

        let listing = match source.listing(toc) {
            Ok(listing) => listing,
            Err(error) => {
                unread.push(format!("{toc}: could not list TOC: {error}"));
                continue;
            }
        };

        for (bundle, reason) in &listing.unread {
            unread.push(format!("{toc} :: {bundle}: {reason}"));
        }

        for bundle in &listing.bundles {
            let added = guid_names.add_bundle(source, bundle, &mut done);
            indexed_documents = indexed_documents.saturating_add(added.documents);
            unreadable_documents = unreadable_documents.saturating_add(added.unreadable);

            for entry in bundle.entries() {
                index_entry(
                    entry,
                    &mut by_name,
                    &mut by_basename,
                    &mut by_resource_id,
                    &mut by_chunk_guid,
                );
            }
        }

        // Some chunks live only in the TOC chunk table, not in a bundle manifest.
        // Index those too so the dependency graph does not mistake them for missing data.
        if let (Ok(toc_data), Some(bundle)) = (folder.toc(toc), listing.bundles.first()) {
            for toc_chunk in &toc_data.chunks {
                match bundle.toc_chunk(source, &toc_chunk.guid) {
                    Ok(Some((file, decoded_size))) => {
                        let name = hex(&toc_chunk.guid).to_ascii_lowercase();
                        let entry = Listed {
                            toc: toc.to_owned(),
                            bundle: "__toc_chunk__".to_owned(),
                            kind: Kind::Chunk,
                            index: usize::MAX,
                            name: name.clone(),
                            resource_type: None,
                            resource_id: None,
                            size: match u32::try_from(decoded_size) {
                                Ok(size) => size,
                                Err(_) => {
                                    unread.push(format!("{toc}: TOC chunk {name} is too large to index"));
                                    continue;
                                }
                            },
                            file,
                        };
                        let rows = by_chunk_guid.entry(name).or_default();
                        if !rows.iter().any(|row| row.entry.index == usize::MAX && row.entry.toc.as_str() == toc.as_str()) {
                            rows.push(LocatedAsset { entry });
                        }
                    }
                    Ok(None) => {}
                    Err(error) => unread.push(format!("{toc}: could not index TOC chunk {}: {error}", hex(&toc_chunk.guid))),
                }
            }
        }
    }

    Ok(GlobalAssetIndex {
        guid_names,
        by_name,
        by_basename,
        by_resource_id,
        by_chunk_guid,
        indexed_documents,
        unreadable_documents,
    })
}

fn cache_entry(entry: &Listed) -> CachedEntry {
    CachedEntry {
        toc: entry.toc.clone(),
        bundle: entry.bundle.clone(),
        kind: match entry.kind { Kind::Ebx => 0, Kind::Res => 1, Kind::Chunk => 2 },
        index: entry.index as u64,
        name: entry.name.clone(),
        resource_type: entry.resource_type,
        resource_id: entry.resource_id,
        size: entry.size,
        file_loc: entry.file.0.encode(),
        file_offset: entry.file.1,
        stored_size: entry.file.2,
    }
}

fn restore_entry(entry: CachedEntry) -> Result<Listed, Box<dyn Error>> {
    let kind = match entry.kind {
        0 => Kind::Ebx,
        1 => Kind::Res,
        2 => Kind::Chunk,
        value => return Err(format!("Unknown cached asset kind {value}.").into()),
    };
    let index = usize::try_from(entry.index)?;
    let loc = Loc::decode(entry.file_loc)
        .ok_or_else(|| format!("Invalid cached CAS location: {:#x}", entry.file_loc))?;
    Ok(Listed {
        toc: entry.toc,
        bundle: entry.bundle,
        kind,
        index,
        name: entry.name,
        resource_type: entry.resource_type,
        resource_id: entry.resource_id,
        size: entry.size,
        file: (loc, entry.file_offset, entry.stored_size),
    })
}

fn save_index_cache(
    path: &Path,
    data_root: &Path,
    index: &GlobalAssetIndex,
    unread: &[String],
) -> Result<(), Box<dyn Error>> {
    let cache = IndexCache {
        version: INDEX_CACHE_VERSION,
        data_root: data_root.to_path_buf(),
        guid_names: index.guid_names.iter().map(|(guid, name)| (*guid, name.to_owned())).collect(),
        by_name: index.by_name.iter().map(|(key, rows)| (key.clone(), rows.iter().map(|row| cache_entry(&row.entry)).collect())).collect(),
        by_basename: index.by_basename.iter().map(|(key, rows)| (key.clone(), rows.iter().map(|row| cache_entry(&row.entry)).collect())).collect(),
        by_resource_id: index.by_resource_id.iter().map(|(key, rows)| (*key, rows.iter().map(|row| cache_entry(&row.entry)).collect())).collect(),
        by_chunk_guid: index.by_chunk_guid.iter().map(|(key, rows)| (key.clone(), rows.iter().map(|row| cache_entry(&row.entry)).collect())).collect(),
        indexed_documents: index.indexed_documents,
        unreadable_documents: index.unreadable_documents,
        unread: unread.to_vec(),
    };
    let payload = serde_json::to_vec(&cache)?;
    let mut bytes = Vec::with_capacity(INDEX_CACHE_MAGIC.len() + 4 + payload.len());
    bytes.extend_from_slice(INDEX_CACHE_MAGIC);
    bytes.extend_from_slice(&INDEX_CACHE_VERSION.to_le_bytes());
    bytes.extend_from_slice(&payload);
    fs::write(path, bytes)?;
    println!("Saved index cache: {} ({:.1} MiB)", path.display(), fs::metadata(path)?.len() as f64 / 1_048_576.0);
    Ok(())
}

fn load_index_cache(path: &Path) -> Result<(PathBuf, GlobalAssetIndex, Vec<String>), Box<dyn Error>> {
    let bytes = fs::read(path)?;
    if bytes.len() < 12 || &bytes[..8] != INDEX_CACHE_MAGIC {
        return Err(format!("{} is not a valid ReSkate Backporter index cache.", path.display()).into());
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into()?);
    if version != INDEX_CACHE_VERSION {
        return Err(format!("Index cache version {version} is not supported (expected {INDEX_CACHE_VERSION}). Rebuild it with the index command.").into());
    }
    let cache: IndexCache = serde_json::from_slice(&bytes[12..])?;
    if cache.version != INDEX_CACHE_VERSION {
        return Err(format!("Index cache payload version {} does not match its header.", cache.version).into());
    }
    let mut guid_names = GuidNames::new();
    for (guid, name) in cache.guid_names {
        guid_names.insert(guid, &name);
    }
    let restore_rows = |rows: Vec<(String, Vec<CachedEntry>)>| -> Result<HashMap<String, Vec<LocatedAsset>>, Box<dyn Error>> {
        rows.into_iter().map(|(key, entries)| {
            let assets = entries.into_iter().map(|entry| Ok(LocatedAsset { entry: restore_entry(entry)? })).collect::<Result<Vec<_>, Box<dyn Error>>>()?;
            Ok((key, assets))
        }).collect()
    };
    let restore_numeric = |rows: Vec<(u64, Vec<CachedEntry>)>| -> Result<HashMap<u64, Vec<LocatedAsset>>, Box<dyn Error>> {
        rows.into_iter().map(|(key, entries)| {
            let assets = entries.into_iter().map(|entry| Ok(LocatedAsset { entry: restore_entry(entry)? })).collect::<Result<Vec<_>, Box<dyn Error>>>()?;
            Ok((key, assets))
        }).collect()
    };
    let index = GlobalAssetIndex {
        guid_names,
        by_name: restore_rows(cache.by_name)?,
        by_basename: restore_rows(cache.by_basename)?,
        by_resource_id: restore_numeric(cache.by_resource_id)?,
        by_chunk_guid: restore_rows(cache.by_chunk_guid)?,
        indexed_documents: cache.indexed_documents,
        unreadable_documents: cache.unreadable_documents,
    };
    Ok((cache.data_root, index, cache.unread))
}

fn is_index_cache(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.to_string_lossy().eq_ignore_ascii_case("bin"))
}

fn resolve_index_input(input: PathBuf) -> Result<(PathBuf, Option<(GlobalAssetIndex, Vec<String>)>), Box<dyn Error>> {
    if is_index_cache(&input) {
        let (data_root, index, unread) = load_index_cache(&input)?;
        println!("Loaded cached asset index: {}", input.display());
        Ok((data_root, Some((index, unread))))
    } else {
        Ok((input, None))
    }
}

fn get_or_build_index(
    cached: Option<(GlobalAssetIndex, Vec<String>)>,
    source: &Source<'_>,
    folder: &Folder,
    label: &str,
) -> Result<(GlobalAssetIndex, Vec<String>), Box<dyn Error>> {
    if let Some(cached) = cached {
        println!("Using cached {label} asset index.");
        Ok(cached)
    } else {
        println!("Indexing {label} installation...");
        let mut unread = Vec::new();
        let index = build_global_index(source, folder, &mut unread)?;
        Ok((index, unread))
    }
}

fn run_index(args: Vec<std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    if args.len() != 3 {
        return Err("Usage: reskate-backporter index <Data folder> <oo2core_9_win64.dll> <output .bin cache>".into());
    }
    let data_root = PathBuf::from(&args[0]);
    let oodle_path = PathBuf::from(&args[1]);
    let cache_path = PathBuf::from(&args[2]);
    let folder = Folder::open(&data_root)?;
    let oodle = unsafe { Oodle::load(&oodle_path, Version::V9)? };
    let source = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };
    let mut unread = Vec::new();
    let index = build_global_index(&source, &folder, &mut unread)?;
    save_index_cache(&cache_path, &data_root, &index, &unread)?;
    println!("Indexed EBX documents: {}", index.indexed_documents);
    println!("Unreadable EBX documents: {}", index.unreadable_documents);
    println!("Unread manifests: {}", unread.len());
    Ok(())
}

fn load_target_candidates(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    target: &str,
) -> Result<Vec<FoundAsset>, Box<dyn Error>> {
    let Some(locations) = index.by_name.get(&target.to_ascii_lowercase()) else {
        return Ok(Vec::new());
    };

    let mut found = Vec::new();
    for location in locations {
        let size = usize::try_from(location.entry.size)?;
        let decoded = source.payload(location.entry.file, size)?;
        let document = ebx::read(&decoded)?;
        found.push(FoundAsset {
            entry: location.entry.clone(),
            decoded,
            document,
        });
    }
    Ok(found)
}

fn value_string(value: &Value) -> Option<String> {
    match value {
        Value::Str(bytes) => Some(String::from_utf8_lossy(bytes).trim_end_matches('\0').to_owned()),
        _ => None,
    }
}

fn value_number(value: &Value) -> Option<String> {
    match value {
        Value::Int(number) => Some(number.to_string()),
        Value::UInt(number) => Some(number.to_string()),
        _ => None,
    }
}

fn extract_asset_paths(document: &Document) -> Vec<AssetPath> {
    let mut paths = Vec::new();
    for (instance_index, instance) in document.instances.iter().enumerate() {
        if document.type_name(instance_index) != Some("DelMarCustomizationItemData") {
            continue;
        }
        let Some(object) = instance.object.as_ref() else { continue };
        let Some(Value::Array(items, _)) = object.field("AssetPaths") else { continue };
        for item in items {
            let Value::Object(item_object) = item else { continue };
            let Some(asset_name) = item_object.field("AssetName").and_then(value_string) else { continue };
            paths.push(AssetPath {
                asset_type_id: item_object.field("AssetTypeId").and_then(value_number),
                asset_name,
            });
        }
    }
    paths
}

fn collect_external_pointer_uses(value: &Value, uses: &mut BTreeMap<usize, usize>) {
    match value {
        Value::Pointer(Pointer::External(index)) => {
            let count = uses.entry(*index).or_default();
            *count = count.saturating_add(1);
        }
        Value::Object(object) => {
            for field in &object.fields {
                collect_external_pointer_uses(&field.value, uses);
            }
        }
        Value::Array(items, _) => {
            for item in items {
                collect_external_pointer_uses(item, uses);
            }
        }
        _ => {}
    }
}

fn external_pointer_uses(document: &Document) -> BTreeMap<usize, usize> {
    let mut uses = BTreeMap::new();
    for instance in &document.instances {
        if let Some(object) = &instance.object {
            for field in &object.fields {
                collect_external_pointer_uses(&field.value, &mut uses);
            }
        }
    }
    uses
}


// Writes the collection's external-import table with each file GUID resolved to its EBX asset path.
// Also records the Items array position(s) that point at each import, so the existing entries can
// be compared directly with a newly appended entry.
fn run_inspect_external_refs(args: Vec<std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    if args.len() != 4 {
        return Err("Usage: reskate-backporter inspect-external-refs <Data folder> <oo2core_9_win64.dll> <output folder> <collection EBX path>".into());
    }
    let (data_root, cached_index) = resolve_index_input(PathBuf::from(&args[0]))?;
    let oodle_path = PathBuf::from(&args[1]);
    let output_dir = PathBuf::from(&args[2]);
    let collection_path = args[3].to_string_lossy().into_owned();
    fs::create_dir_all(&output_dir)?;

    let folder = Folder::open(&data_root)?;
    let oodle = unsafe { Oodle::load(&oodle_path, Version::V9)? };
    let source = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };

    let (index, unread) = get_or_build_index(cached_index, &source, &folder, "source")?;
    let candidates = load_target_candidates(&source, &index, &collection_path)?;
    if candidates.len() != 1 {
        return Err(format!("Expected exactly one EBX named {collection_path}, found {}.", candidates.len()).into());
    }
    let collection = &candidates[0].document;
    let uses = external_pointer_uses(collection);
    let mut report = String::new();

    let _ = writeln!(report, "External references in: {}", candidates[0].entry.name);
    let _ = writeln!(report, "Collection file GUID: {}", guid_text(&collection.file_guid));
    let _ = writeln!(report, "Root type: {}", collection.instances.iter().enumerate()
        .find(|(_, instance)| instance.exported)
        .and_then(|(i, _)| collection.type_name(i))
        .unwrap_or("<unknown>"));
    let _ = writeln!(report, "Import table entries: {}", collection.imports.len());
    let _ = writeln!(report, "Unreadable EBX documents during index: {}", index.unreadable_documents);

    let mut item_pointer_indices = BTreeMap::<usize, Vec<usize>>::new();
    for (instance_index, instance) in collection.instances.iter().enumerate() {
        let Some(object) = instance.object.as_ref() else { continue };
        if let Some(Value::Array(items, _)) = object.field("Items") {
            for (array_index, item) in items.iter().enumerate() {
                if let Value::Pointer(Pointer::External(import_index)) = item {
                    item_pointer_indices.entry(*import_index).or_default().push(array_index);
                }
            }
            let _ = writeln!(report, "\nItems array found in instance {instance_index}: {} entries", items.len());
        }
    }

    let mut cache = HashMap::new();
    for (import_index, import) in collection.imports.iter().enumerate() {
        let file_guid = guid_text(&import.file_guid);
        let class_guid = guid_text(&import.class_guid);
        let asset_path = index.guid_names.get(&import.file_guid)
            .map(str::to_owned)
            .unwrap_or_else(|| "<asset path unresolved>".to_owned());
        let resolved = cached_document_by_guid(&source, &index, &import.file_guid, &mut cache)?;
        let class_type = resolved.as_ref()
            .map(|(_, document)| imported_instance_type_name(document, &import.class_guid))
            .unwrap_or("<target EBX unresolved>");
        let item_positions = item_pointer_indices.get(&import_index)
            .map(|positions| positions.iter().map(usize::to_string).collect::<Vec<_>>().join(", "))
            .unwrap_or_else(|| "<not referenced by Items array>".to_owned());

        let _ = writeln!(report, "\n[{import_index}]");
        let _ = writeln!(report, "Asset: {asset_path}");
        let _ = writeln!(report, "File Guid: {file_guid}");
        let _ = writeln!(report, "Class: {class_guid}");
        let _ = writeln!(report, "Resolved class type: {class_type}");
        let _ = writeln!(report, "External pointer uses: {}", uses.get(&import_index).copied().unwrap_or(0));
        let _ = writeln!(report, "Items array position(s): {item_positions}");
    }

    if !unread.is_empty() {
        let _ = writeln!(report, "\nIndex warnings: {}", unread.len());
        for warning in unread.iter().take(MAX_UNREAD_IN_REPORT) {
            let _ = writeln!(report, "  {warning}");
        }
    }

    let output_path = output_dir.join("external_references.txt");
    fs::write(&output_path, report)?;
    println!("Wrote {}", output_path.display());
    Ok(())
}

fn collect_resource_ids_in_value(value: &Value, ids: &mut BTreeSet<u64>) {
    match value {
        Value::Resource(id) if *id != 0 => {
            ids.insert(*id);
        }
        Value::Object(object) => {
            for field in &object.fields {
                collect_resource_ids_in_value(&field.value, ids);
            }
        }
        Value::Array(items, _) => {
            for item in items {
                collect_resource_ids_in_value(item, ids);
            }
        }
        _ => {}
    }
}

/// Adds resource IDs decoded as values and reads the raw 64-bit IDs at every EFIX resource-reference slot.
fn collect_resource_ids(document: &Document) -> BTreeSet<u64> {
    let mut ids = BTreeSet::new();
    for instance in &document.instances {
        if let Some(object) = &instance.object {
            for field in &object.fields {
                collect_resource_ids_in_value(&field.value, &mut ids);
            }
        }
    }
    for offset in &document.resource_ref_offsets {
        let Ok(start) = usize::try_from(*offset) else { continue };
        let Some(end) = start.checked_add(8) else { continue };
        let Some(bytes) = document.payload.get(start..end) else { continue };
        let Ok(raw) = <[u8; 8]>::try_from(bytes) else { continue };
        let id = u64::from_le_bytes(raw);
        if id != 0 {
            ids.insert(id);
        }
    }
    ids
}

fn remap_resource_ids_in_value(
    value: &mut Value,
    remaps: &BTreeMap<u64, u64>,
) -> usize {
    match value {
        Value::Resource(resource_id) => {
            let Some(replacement) = remaps.get(resource_id).copied() else {
                return 0;
            };
            if *resource_id == replacement {
                return 0;
            }
            *resource_id = replacement;
            1
        }
        Value::Object(object) => object.fields.iter_mut()
            .map(|field| remap_resource_ids_in_value(&mut field.value, remaps))
            .sum(),
        Value::Array(items, _) => items.iter_mut()
            .map(|item| remap_resource_ids_in_value(item, remaps))
            .sum(),
        _ => 0,
    }
}

/// Rewrites both decoded Resource values and the raw EFIX slots that back them.
/// Keeping both representations in sync is necessary because EBX round-tripping
/// preserves data that is not represented by a decoded object field.
fn remap_document_resource_ids(
    document: &mut Document,
    remaps: &BTreeMap<u64, u64>,
) -> Result<(usize, usize), Box<dyn Error>> {
    let mut decoded_references = 0usize;
    for instance in &mut document.instances {
        if let Some(object) = &mut instance.object {
            for field in &mut object.fields {
                decoded_references += remap_resource_ids_in_value(&mut field.value, remaps);
            }
        }
    }

    let mut efix_references = 0usize;
    let mut seen_offsets = BTreeSet::new();
    for offset in &document.resource_ref_offsets {
        if !seen_offsets.insert(*offset) {
            continue;
        }
        let start = usize::try_from(*offset)?;
        let end = start.checked_add(8).ok_or("EBX EFIX resource-reference offset overflow")?;
        let bytes = document.payload.get(start..end).ok_or_else(|| {
            format!("EBX EFIX resource-reference slot at {start:#x} extends past the payload.")
        })?;
        let raw: [u8; 8] = bytes.try_into()?;
        let source_id = u64::from_le_bytes(raw);
        let Some(target_id) = remaps.get(&source_id).copied() else {
            continue;
        };
        if source_id == target_id {
            continue;
        }
        document.payload[start..end].copy_from_slice(&target_id.to_le_bytes());
        efix_references += 1;
    }

    Ok((decoded_references, efix_references))
}

/// DIAGNOSTIC (not a pipeline feature): removes the named parameters (file-name part of the ShaderExpressionParameter
/// asset, comma separated in `DIAG_STRIP_PRESET_PARAMS`) from an appearance preset's `ParamInfo`, to give the preset the
/// parameter set of a donor whose material does not know them (what ReSkate Studio's own preset for an imported mesh has).
fn diag_strip_preset_params(
    asset: &mut ProjectAsset,
    strip: &BTreeSet<String>,
    names: &GuidNames,
) -> Result<usize, Box<dyn Error>> {
    let mut document = ebx::read(&asset.data)?;
    if document.root_type != "AppearanceShaderExpressionPreset" {
        return Ok(0);
    }
    let imports: Vec<Option<String>> = document.imports.iter()
        .map(|import| names.get(&import.file_guid).map(|name| name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase()))
        .collect();
    let object = document.instances.first_mut().and_then(|instance| instance.object.as_mut())
        .ok_or("preset instance is not read")?;
    let Some(Value::Array(items, _)) = object.field_mut("ParamInfo") else { return Ok(0) };
    let before = items.len();
    items.retain(|item| {
        let Value::Object(entry) = item else { return true };
        let Some(Value::Object(value)) = entry.field("Value") else { return true };
        let Some(Value::Pointer(ebx::Pointer::External(index))) = value.field("Parameter") else { return true };
        !imports.get(*index).and_then(Option::as_ref).is_some_and(|name| strip.contains(name))
    });
    let removed = before - items.len();
    if removed > 0 {
        asset.data = ebx::write(&document)?;
    }
    Ok(removed)
}

fn remap_project_ebx_resource_ids(
    asset: &mut ProjectAsset,
    remaps: &BTreeMap<u64, u64>,
) -> Result<(usize, usize), Box<dyn Error>> {
    if asset.kind != 1 || remaps.is_empty() {
        return Ok((0, 0));
    }
    let mut document = ebx::read(&asset.data)?;
    let counts = remap_document_resource_ids(&mut document, remaps)?;
    if counts == (0, 0) {
        return Ok(counts);
    }

    let encoded = ebx::write(&document)?;
    let checked = ebx::read(&encoded)?;
    let remaining = collect_resource_ids(&checked);
    let reused_ids: BTreeSet<u64> = remaps.values().copied().collect();
    for (source_id, target_id) in remaps {
        if source_id != target_id
            && !reused_ids.contains(source_id)
            && remaining.contains(source_id) {
            return Err(format!(
                "EBX {} still references source resource ID {source_id:#018x} after remapping it to ReSkate ID {target_id:#018x}.",
                asset.name,
            ).into());
        }
    }

    asset.data = encoded;
    Ok(counts)
}

fn imported_instance_type_name<'a>(document: &'a Document, class_guid: &[u8; 16]) -> &'a str {
    document
        .instances
        .iter()
        .enumerate()
        .find(|(_, instance)| instance.exported && instance.guid == *class_guid)
        .and_then(|(i, _)| document.type_name(i))
        .unwrap_or("<instance GUID not found>")
}

fn cached_document_by_guid(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    guid: &[u8; 16],
    cache: &mut HashMap<[u8; 16], (LocatedAsset, Document)>,
) -> Result<Option<(LocatedAsset, Document)>, Box<dyn Error>> {
    if let Some((location, document)) = cache.get(guid) {
        return Ok(Some((location.clone(), document.clone())));
    }

    let Some(name) = index.guid_names.get(guid) else {
        return Ok(None);
    };
    let Some(locations) = index.by_name.get(&name.to_ascii_lowercase()) else {
        return Ok(None);
    };

    for location in locations {
        let size = usize::try_from(location.entry.size)?;
        let bytes = match source.payload(location.entry.file, size) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let document = match ebx::read(&bytes) {
            Ok(document) if document.file_guid == *guid => document,
            _ => continue,
        };
        let result = (location.clone(), document.clone());
        cache.insert(*guid, result.clone());
        return Ok(Some(result));
    }
    Ok(None)
}

fn is_zero_guid(guid: &[u8; 16]) -> bool {
    guid.iter().all(|byte| *byte == 0)
}

fn write_chunk_reference(
    out: &mut String,
    index: &GlobalAssetIndex,
    guid: &[u8; 16],
    indent: &str,
) {
    if is_zero_guid(guid) {
        let _ = writeln!(out, "{indent}Chunk: <zero GUID; no external chunk>");
        return;
    }
    let key = hex(guid).to_ascii_lowercase();
    let _ = writeln!(out, "{indent}Chunk GUID: {}", guid_text(guid));
    match index.by_chunk_guid.get(&key) {
        Some(locations) => {
            let _ = writeln!(out, "{indent}Chunk bundle entries: {}", locations.len());
            for location in locations.iter().take(MAX_LOCATIONS_PER_ASSET) {
                let _ = writeln!(
                    out,
                    "{indent}  {} :: {} ({} logical bytes)",
                    location.entry.toc,
                    location.entry.bundle,
                    location.entry.size
                );
            }
            if locations.len() > MAX_LOCATIONS_PER_ASSET {
                let _ = writeln!(out, "{indent}  ... {} more locations", locations.len() - MAX_LOCATIONS_PER_ASSET);
            }
        }
        None => {
            let _ = writeln!(out, "{indent}Chunk bundle entry: <not found in this Data folder>");
        }
    }
}

fn write_resource_reference(
    out: &mut String,
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    resource_id: u64,
    indent: &str,
) {
    let Some(locations) = index.by_resource_id.get(&resource_id) else {
        let _ = writeln!(out, "{indent}RES {resource_id:#018x}: <not found in any bundle manifest>");
        return;
    };

    let _ = writeln!(out, "{indent}RES {resource_id:#018x}: {} bundle location(s)", locations.len());
    for location in locations.iter().take(MAX_LOCATIONS_PER_ASSET) {
        let entry = &location.entry;
        match source.resource(&entry.toc, &entry.bundle, resource_id) {
            Ok(resource) => {
                let _ = writeln!(
                    out,
                    "{indent}  {} type={:#010x} size={} name={}",
                    entry.bundle,
                    resource.rtype,
                    resource.bytes.len(),
                    resource.name
                );
                if resource.rtype == TEXTURE {
                    match texture::read(&resource.bytes) {
                        Ok(header) => {
                            let _ = writeln!(
                                out,
                                "{indent}    Texture: {}x{} format={} mips={} first_mip={} flags={:#06x} chunk_size={}",
                                header.width,
                                header.height,
                                header.format,
                                header.mip_count,
                                header.first_mip,
                                header.flags,
                                header.chunk_size
                            );
                            write_chunk_reference(out, index, &header.chunk, &format!("{indent}    "));
                        }
                        Err(error) => {
                            let _ = writeln!(out, "{indent}    Texture header parse failed: {error}");
                        }
                    }
                } else if resource.rtype == MESHSET {
                    match meshset::read_resource(&resource.bytes, &resource.meta) {
                        Ok(mesh) => {
                            let mesh_type = mesh
                                .header
                                .get(meshset::HEADER_TYPE)
                                .and_then(|value| meshset::MeshType::from_u8(*value));
                            let _ = writeln!(
                                out,
                                "{indent}    MeshSet: name={} kind={:?} LODs={} tail={} bytes",
                                mesh.name,
                                mesh_type,
                                mesh.lods.len(),
                                mesh.tail.len()
                            );
                            for (lod_index, lod) in mesh.lods.iter().enumerate().take(MAX_LODS_TO_PRINT) {
                                let _ = writeln!(
                                    out,
                                    "{indent}    LOD [{lod_index}] name={} sections={} vertices={} index_bytes={} vertex_bytes={}",
                                    lod.name,
                                    lod.sections.len(),
                                    lod.sections.iter().map(|section| u64::from(section.vertices)).sum::<u64>(),
                                    lod.index_bytes,
                                    lod.vertex_bytes
                                );
                                write_chunk_reference(out, index, &lod.chunk, &format!("{indent}      "));
                            }
                            if mesh.lods.len() > MAX_LODS_TO_PRINT {
                                let _ = writeln!(out, "{indent}    ... {} additional LODs", mesh.lods.len() - MAX_LODS_TO_PRINT);
                            }
                            let material_names: BTreeSet<&str> = mesh
                                .lods
                                .iter()
                                .flat_map(|lod| lod.sections.iter().map(|section| section.name.as_str()))
                                .filter(|name| !name.is_empty())
                                .collect();
                            if !material_names.is_empty() {
                                let shown = material_names.iter().take(MAX_MATERIAL_NAMES).copied().collect::<Vec<_>>();
                                let _ = writeln!(out, "{indent}    Materials: {}", shown.join(", "));
                                if material_names.len() > MAX_MATERIAL_NAMES {
                                    let _ = writeln!(out, "{indent}      ... {} more distinct material names", material_names.len() - MAX_MATERIAL_NAMES);
                                }
                            }
                        }
                        Err(error) => {
                            let _ = writeln!(out, "{indent}    MeshSet parse failed: {error}");
                        }
                    }
                }
            }
            Err(error) => {
                let _ = writeln!(out, "{indent}  Could not read resource in {}: {error}", entry.bundle);
            }
        }
    }
    if locations.len() > MAX_LOCATIONS_PER_ASSET {
        let _ = writeln!(out, "{indent}  ... {} more resource locations", locations.len() - MAX_LOCATIONS_PER_ASSET);
    }
}

fn write_resource_summary(
    out: &mut String,
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    document: &Document,
    indent: &str,
) {
    let ids = collect_resource_ids(document);
    let _ = writeln!(
        out,
        "{indent}Resource references: {} EFIX slots, {} distinct nonzero IDs",
        document.resource_ref_offsets.len(),
        ids.len()
    );
    for id in ids {
        write_resource_reference(out, source, index, id, &format!("{indent}  "));
    }
}

fn write_document_tree(
    out: &mut String,
    label: &str,
    location: &LocatedAsset,
    document: &Document,
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    cache: &mut HashMap<[u8; 16], (LocatedAsset, Document)>,
) -> Result<(), Box<dyn Error>> {
    let uses = external_pointer_uses(document);
    let pointer_uses = uses.values().sum::<usize>();
    let _ = writeln!(out, "\n{label}");
    let _ = writeln!(out, "  EBX: {}", location.entry.name);
    let _ = writeln!(out, "  Location: {} :: {}", location.entry.toc, location.entry.bundle);
    let _ = writeln!(out, "  Root type: {}", document.root_type);
    let _ = writeln!(out, "  File GUID: {}", guid_text(&document.file_guid));
    let _ = writeln!(
        out,
        "  Direct imports: {} ({} decoded external-pointer uses)",
        document.imports.len(),
        pointer_uses
    );
    write_resource_summary(out, source, index, document, "  ");

    for (import_index, import) in document.imports.iter().enumerate() {
        let pointer_count = uses.get(&import_index).copied().unwrap_or(0);
        let path = index.guid_names.get(&import.file_guid).unwrap_or("<unresolved file GUID>");
        match cached_document_by_guid(source, index, &import.file_guid, cache)? {
            Some((child_location, child_document)) => {
                let instance_type = imported_instance_type_name(&child_document, &import.class_guid);
                let _ = writeln!(
                    out,
                    "  Import [{import_index:02}] {path} :: instance={instance_type} (root={}, file={}, pointer uses={pointer_count})",
                    child_document.root_type,
                    guid_text(&child_document.file_guid)
                );
                let child_resource_ids = collect_resource_ids(&child_document);
                if !child_resource_ids.is_empty() || !child_document.resource_ref_offsets.is_empty() {
                    let _ = writeln!(
                        out,
                        "    Imported EBX root={} resources={}",
                        child_document.root_type,
                        child_resource_ids.len()
                    );
                    write_resource_summary(out, source, index, &child_document, "    ");
                }
                let _ = child_location;
            }
            None => {
                let _ = writeln!(
                    out,
                    "  Import [{import_index:02}] {path} (file={}, instance={}, pointer uses={pointer_count}; document could not be resolved)",
                    guid_text(&import.file_guid),
                    guid_text(&import.class_guid)
                );
            }
        }
    }
    Ok(())
}

fn compact_value(value: &Value) -> String {
    match value {
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::UInt(value) => value.to_string(),
        Value::Float(value) => format!("{value:.8}"),
        Value::Str(bytes) => format!("{:?}", String::from_utf8_lossy(bytes).trim_end_matches('\0')),
        Value::Guid(guid) => guid_text(guid),
        Value::Resource(id) => format!("resource {id:#018x}"),
        Value::Pointer(pointer) => format!("{pointer:?}"),
        Value::Array(items, _) => format!("<array: {} items>", items.len()),
        Value::Object(_) => "<object>".to_owned(),
        Value::Sha1(bytes) => hex(bytes),
        Value::TypeRef(reference) => format!("type-ref {:#x}", reference.encoded),
        Value::Boxed(reference) => format!("boxed type={} offset={}", reference.encoded_type, reference.data_offset),
        Value::Nothing => "<nothing>".to_owned(),
    }
}

fn write_target_fields(out: &mut String, document: &Document) {
    let _ = writeln!(out, "\nTarget item fields:");
    for (instance_index, instance) in document.instances.iter().enumerate() {
        let Some(object) = instance.object.as_ref() else { continue };
        let Some(type_name) = document.type_name(instance_index) else { continue };
        if type_name != "DelMarBaseItemAsset" && type_name != "DelMarCustomizationItemData" {
            continue;
        }
        let _ = writeln!(out, "  Instance [{instance_index}] {type_name} GUID={}", guid_text(&instance.guid));
        for field in ["Name", "Key", "HashedAssetKey", "BaseColor", "Size"] {
            if let Some(value) = object.field(field) {
                let _ = writeln!(out, "    {field}: {}", compact_value(value));
            }
        }
        if let Some(Value::Array(items, _)) = object.field("AssetPaths") {
            for (path_index, item) in items.iter().enumerate() {
                let Value::Object(item_object) = item else { continue };
                let asset_name = item_object.field("AssetName").and_then(value_string).unwrap_or_else(|| "<unknown>".to_owned());
                let type_id = item_object.field("AssetTypeId").and_then(value_number).unwrap_or_else(|| "?".to_owned());
                let _ = writeln!(out, "    AssetPath [{path_index}] type={type_id} name={asset_name}");
            }
        }
    }
}

fn write_asset_path_trees(
    out: &mut String,
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    paths: &[AssetPath],
    cache: &mut HashMap<[u8; 16], (LocatedAsset, Document)>,
) -> Result<(), Box<dyn Error>> {
    for (path_index, path) in paths.iter().enumerate() {
        let basename = path
            .asset_name
            .rsplit('/')
            .next()
            .unwrap_or(path.asset_name.as_str())
            .to_ascii_lowercase();
        let _ = writeln!(
            out,
            "\nAssetPath [{path_index}] type={} name={}",
            path.asset_type_id.as_deref().unwrap_or("?"),
            path.asset_name
        );
        let Some(locations) = index.by_basename.get(&basename) else {
            let _ = writeln!(out, "  No EBX with this basename exists in the indexed Data folder.");
            continue;
        };

        let mut decoded = 0usize;
        for location in locations.iter().take(MAX_LOCATIONS_PER_ASSET) {
            let size = usize::try_from(location.entry.size)?;
            let bytes = match source.payload(location.entry.file, size) {
                Ok(bytes) => bytes,
                Err(error) => {
                    let _ = writeln!(out, "  Could not read {}: {error}", location.entry.name);
                    continue;
                }
            };
            let document = match ebx::read(&bytes) {
                Ok(document) => document,
                Err(error) => {
                    let _ = writeln!(out, "  Could not parse {}: {error}", location.entry.name);
                    continue;
                }
            };
            decoded += 1;
            cache.insert(document.file_guid, (location.clone(), document.clone()));
            write_document_tree(
                out,
                &format!("AssetPath [{path_index}] resolved candidate"),
                location,
                &document,
                source,
                index,
                cache,
            )?;
        }
        if locations.len() > MAX_LOCATIONS_PER_ASSET {
            let _ = writeln!(out, "  ... {} additional basename matches omitted", locations.len() - MAX_LOCATIONS_PER_ASSET);
        }
        if decoded == 0 {
            let _ = writeln!(out, "  Matching basename(s) were indexed, but none could be decoded.");
        } else if decoded > 1 {
            let _ = writeln!(out, "  WARNING: basename is ambiguous; inspect all listed paths before selecting one.");
        }
    }
    Ok(())
}

fn make_report(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    found: &[FoundAsset],
    unread: &[String],
    target: &str,
) -> Result<String, Box<dyn Error>> {
    let mut out = String::new();
    let _ = writeln!(out, "ReSkate donor dependency scan");
    let _ = writeln!(out, "============================\n");
    let _ = writeln!(out, "Target: {target}");
    let _ = writeln!(out, "Unread bundle manifests: {}", unread.len());
    let _ = writeln!(out, "Global EBX GUIDs indexed: {}", index.guid_names.len());
    let _ = writeln!(out, "EBX payloads read for GUIDs: {}", index.indexed_documents);
    let _ = writeln!(out, "EBX payloads unreadable during indexing: {}", index.unreadable_documents);
    let _ = writeln!(out, "GUID/name conflicts: {}", index.guid_names.conflicts().len());
    let _ = writeln!(out, "RES IDs indexed: {}", index.by_resource_id.len());
    let _ = writeln!(out, "Chunk GUIDs indexed: {}", index.by_chunk_guid.len());
    if !unread.is_empty() {
        let _ = writeln!(out, "Unread manifests (first {}):", MAX_UNREAD_IN_REPORT);
        for row in unread.iter().take(MAX_UNREAD_IN_REPORT) {
            let _ = writeln!(out, "  {row}");
        }
        if unread.len() > MAX_UNREAD_IN_REPORT {
            let _ = writeln!(out, "  ... {} more", unread.len() - MAX_UNREAD_IN_REPORT);
        }
    }

    let _ = writeln!(out, "\nTarget matches: {}", found.len());
    if found.len() != 1 {
        let _ = writeln!(out, "No unique target was selected; dependency expansion was skipped.");
        return Ok(out);
    }

    let asset = &found[0];
    let _ = writeln!(out, "  TOC:       {}", asset.entry.toc);
    let _ = writeln!(out, "  Bundle:    {}", asset.entry.bundle);
    let _ = writeln!(out, "  EBX:       {}", asset.entry.name);
    let _ = writeln!(out, "  Root type: {}", asset.document.root_type);
    let _ = writeln!(out, "  File GUID: {}", guid_text(&asset.document.file_guid));

    write_target_fields(&mut out, &asset.document);

    let mut cache = HashMap::new();
    cache.insert(asset.document.file_guid, (LocatedAsset { entry: asset.entry.clone() }, asset.document.clone()));
    write_document_tree(
        &mut out,
        "Target direct dependency tree",
        &LocatedAsset { entry: asset.entry.clone() },
        &asset.document,
        source,
        index,
        &mut cache,
    )?;

    let asset_paths = extract_asset_paths(&asset.document);
    write_asset_path_trees(&mut out, source, index, &asset_paths, &mut cache)?;

    let _ = writeln!(out, "\nNotes:");
    let _ = writeln!(out, "  - All EBX imports are listed, including entries with zero decoded pointer uses.");
    let _ = writeln!(out, "  - RES resources are resolved by resource ID; MeshSet and Texture headers are decoded when recognized.");
    let _ = writeln!(out, "  - MeshSet LOD and Texture pixel chunk GUIDs are matched against the global chunk manifest index.");
    let _ = writeln!(out, "  - This text report is a compact first-layer view; donor_graph.json contains the bounded recursive graph.");
    let _ = writeln!(out, "  - No cloning or GUID remapping is performed by this diagnostic pass.");
    Ok(out)
}

fn create_donor_probe(
    output: &Path,
    game_version: u32,
    asset: &FoundAsset,
) -> Result<(), Box<dyn Error>> {
    let title = format!("Donor inspection - {}", asset.entry.name);
    let mut m = blank_mod(&title, "Local", game_version);
    let index = m.add_payload(&asset.decoded)?;
    m.entries.push(Entry {
        name: asset.entry.name.clone(),
        stored: Some(Stored {
            index,
            size: u64::try_from(asset.decoded.len())?,
            flags: 0,
            handler: 0,
            user: String::new(),
        }),
        bundles: vec![bundle_hash(&asset.entry.bundle)],
        body: Body::Ebx,
    });

    let bytes = fbmod::write(&m)?;
    let parsed = fbmod::read(&bytes)?;
    let stored_index = parsed
        .entries
        .last()
        .and_then(|entry| entry.stored.as_ref())
        .map(|stored| stored.index)
        .ok_or("probe entry has no payload")?;
    let round_trip = parsed.payload(stored_index, None)?;
    if round_trip != asset.decoded {
        return Err("donor probe payload did not round-trip byte-for-byte".into());
    }
    fs::write(output, bytes)?;
    Ok(())
}


// -----------------------------------------------------------------------------
// Dependency graph
// -----------------------------------------------------------------------------

const DEFAULT_GRAPH_MAX_DEPTH: usize = 64;
const DEFAULT_GRAPH_MAX_NODES: usize = 100_000;

#[derive(Clone, Debug, Serialize)]
struct GraphLocation {
    toc: String,
    bundle: String,
    asset_path: String,
    decoded_size: u32,
}

impl From<&Listed> for GraphLocation {
    fn from(entry: &Listed) -> Self {
        Self {
            toc: entry.toc.clone(),
            bundle: entry.bundle.clone(),
            asset_path: entry.name.clone(),
            decoded_size: entry.size,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct GraphNode {
    id: String,
    kind: String,
    label: String,
    status: String,
    depth: usize,
    path: Option<String>,
    root_type: Option<String>,
    instance_type: Option<String>,
    file_guid: Option<String>,
    instance_guid: Option<String>,
    resource_id: Option<String>,
    resource_type: Option<String>,
    chunk_guid: Option<String>,
    locations: Vec<GraphLocation>,
    properties: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
struct GraphEdge {
    from: String,
    to: String,
    kind: String,
    label: String,
    reference: Option<String>,
    confidence: String,
}

#[derive(Debug, Serialize)]
struct DependencyGraph {
    schema_version: u32,
    target: String,
    root: String,
    max_ebx_depth: usize,
    max_nodes: usize,
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
    diagnostics: Vec<String>,
    node_counts: BTreeMap<String, usize>,
    edge_counts: BTreeMap<String, usize>,
}

struct PendingDocument {
    location: LocatedAsset,
    document: Document,
    depth: usize,
}

struct GraphBuilder<'s, 'd: 's> {
    source: &'s Source<'d>,
    index: &'s GlobalAssetIndex,
    nodes: BTreeMap<String, GraphNode>,
    edges: Vec<GraphEdge>,
    edge_keys: BTreeSet<(String, String, String, String)>,
    queue: VecDeque<PendingDocument>,
    expanded: BTreeSet<[u8; 16]>,
    document_cache: HashMap<[u8; 16], (LocatedAsset, Document)>,
    max_depth: usize,
    max_nodes: usize,
    omitted_nodes: usize,
    diagnostics: Vec<String>,
    /// (toc, bundle) in lower case -> ShaderBlockDepot resource IDs in that bundle; built on first use.
    depots_by_bundle: Option<HashMap<(String, String), Vec<u64>>>,
}

/// The texture asset file GUIDs referenced by the parameter blocks of `keys` in `parsed`.
/// A texture parameter's 33 value bytes are a flag and two GUIDs; the second is the texture EBX's file GUID.
fn depot_texture_refs(parsed: &depot::Depot, keys: &BTreeSet<u64>) -> Result<BTreeSet<[u8; 16]>, Box<dyn Error>> {
    let blocks: BTreeSet<usize> = parsed.entries.iter()
        .filter(|(key, _)| keys.contains(key))
        .map(|(_, block)| *block)
        .collect();
    let mut out = BTreeSet::new();
    for block_index in blocks {
        let block = parsed.blocks.get(block_index)
            .ok_or_else(|| format!("ShaderBlockDepot entry names missing block {block_index}"))?;
        for param in depot::params(&block.data)? {
            if let Some(value) = param.texture_ref(&block.data) {
                let guid: [u8; 16] = value.get(17..33)
                    .ok_or("ShaderBlockDepot texture reference is shorter than 33 bytes")?
                    .try_into()?;
                if !is_zero_guid(&guid) {
                    out.insert(guid);
                }
            }
        }
    }
    Ok(out)
}

fn ebx_node_id(guid: &[u8; 16]) -> String {
    format!("ebx:{}", guid_text(guid))
}

fn resource_node_id(resource_type: u32, resource_id: u64) -> String {
    format!("res:{resource_type:08x}:{resource_id:016x}")
}

fn chunk_node_id(guid: &[u8; 16]) -> String {
    format!("chunk:{}", guid_text(guid))
}

fn graph_locations(locations: &[LocatedAsset]) -> Vec<GraphLocation> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for location in locations {
        let key = (
            location.entry.toc.clone(),
            location.entry.bundle.clone(),
            location.entry.name.clone(),
        );
        if seen.insert(key) {
            out.push(GraphLocation::from(&location.entry));
        }
    }
    out
}

impl GraphBuilder<'_, '_> {
    fn insert_node(&mut self, node: GraphNode) -> bool {
        if self.nodes.contains_key(&node.id) {
            return true;
        }
        if self.nodes.len() >= self.max_nodes {
            self.omitted_nodes = self.omitted_nodes.saturating_add(1);
            return false;
        }
        self.nodes.insert(node.id.clone(), node);
        true
    }

    fn add_edge(
        &mut self,
        from: &str,
        to: &str,
        kind: &str,
        label: impl Into<String>,
        reference: Option<String>,
        confidence: &str,
    ) {
        let label = label.into();
        if !self.nodes.contains_key(from) || !self.nodes.contains_key(to) {
            self.omitted_nodes = self.omitted_nodes.saturating_add(1);
            return;
        }
        let key = (from.to_owned(), to.to_owned(), kind.to_owned(), label.clone());
        if self.edge_keys.insert(key) {
            self.edges.push(GraphEdge {
                from: from.to_owned(),
                to: to.to_owned(),
                kind: kind.to_owned(),
                label,
                reference,
                confidence: confidence.to_owned(),
            });
        }
    }

    fn document_node(
        &mut self,
        location: &LocatedAsset,
        document: &Document,
        depth: usize,
    ) -> String {
        let id = ebx_node_id(&document.file_guid);
        let locations = self
            .index
            .by_name
            .get(&location.entry.name.to_ascii_lowercase())
            .map(|rows| graph_locations(rows))
            .unwrap_or_else(|| vec![GraphLocation::from(&location.entry)]);
        let mut properties = BTreeMap::new();
        let exported: Vec<String> = document
            .instances
            .iter()
            .enumerate()
            .filter(|(_, instance)| instance.exported)
            .map(|(instance_index, instance)| {
                let type_name = document.type_name(instance_index).unwrap_or("<unknown>");
                let value = format!("{type_name}@{}", guid_text(&instance.guid));
                properties.insert(
                    format!("instance[{instance_index}].type"),
                    type_name.to_owned(),
                );
                properties.insert(
                    format!("instance[{instance_index}].guid"),
                    guid_text(&instance.guid),
                );
                if let Some(object) = instance.object.as_ref() {
                    for field_name in ["Name", "Key", "HashedAssetKey"] {
                        if let Some(field_value) = object.field(field_name) {
                            properties.insert(
                                format!("instance[{instance_index}].{field_name}"),
                                compact_value(field_value),
                            );
                        }
                    }
                    if let Some(Value::Array(asset_paths, _)) = object.field("AssetPaths") {
                        properties.insert(
                            format!("instance[{instance_index}].AssetPaths.count"),
                            asset_paths.len().to_string(),
                        );
                    }
                    if let Some(Value::Array(param_info, _)) = object.field("ParamInfo") {
                        properties.insert(
                            format!("instance[{instance_index}].ParamInfo.count"),
                            param_info.len().to_string(),
                        );
                        let keys: Vec<String> = param_info
                            .iter()
                            .filter_map(|parameter| {
                                let Value::Object(parameter) = parameter else { return None };
                                let Value::Object(param_key) = parameter.field("ParamKey")? else { return None };
                                let Value::Guid(guid) = param_key.field("Data")? else { return None };
                                Some(guid_text(guid))
                            })
                            .collect();
                        if !keys.is_empty() {
                            properties.insert(
                                format!("instance[{instance_index}].ParamInfo.keys"),
                                keys.join(";"),
                            );
                        }
                    }
                }
                value
            })
            .collect();
        properties.insert("exported_instance_count".to_owned(), exported.len().to_string());
        properties.insert("exported_instances".to_owned(), exported.join("; "));
        properties.insert("import_count".to_owned(), document.imports.len().to_string());
        properties.insert(
            "resource_reference_slot_count".to_owned(),
            document.resource_ref_offsets.len().to_string(),
        );

        let node = GraphNode {
            id: id.clone(),
            kind: "ebx".to_owned(),
            label: location.entry.name.clone(),
            status: "present".to_owned(),
            depth,
            path: Some(location.entry.name.clone()),
            root_type: Some(document.root_type.clone()),
            instance_type: None,
            file_guid: Some(guid_text(&document.file_guid)),
            instance_guid: None,
            resource_id: None,
            resource_type: None,
            chunk_guid: None,
            locations,
            properties,
        };
        self.insert_node(node);
        id
    }

    fn unresolved_node(&mut self, id: String, kind: &str, label: &str, depth: usize, reason: &str) {
        let mut properties = BTreeMap::new();
        properties.insert("reason".to_owned(), reason.to_owned());
        let _ = self.insert_node(GraphNode {
            id,
            kind: kind.to_owned(),
            label: label.to_owned(),
            status: "unresolved".to_owned(),
            depth,
            path: None,
            root_type: None,
            instance_type: None,
            file_guid: None,
            instance_guid: None,
            resource_id: None,
            resource_type: None,
            chunk_guid: None,
            locations: Vec::new(),
            properties,
        });
    }

    fn queue_document(&mut self, location: LocatedAsset, document: Document, depth: usize) {
        let id = self.document_node(&location, &document, depth);
        if depth > self.max_depth {
            self.diagnostics.push(format!(
                "Depth limit {} reached at {} ({})",
                self.max_depth, location.entry.name, id
            ));
            return;
        }
        if !self.nodes.contains_key(&id) {
            return;
        }
        if !self.expanded.contains(&document.file_guid) {
            self.document_cache
                .entry(document.file_guid)
                .or_insert((location.clone(), document.clone()));
            self.queue.push_back(PendingDocument {
                location,
                document,
                depth,
            });
        }
    }

    fn resolve_document_guid(
        &mut self,
        guid: &[u8; 16],
    ) -> Result<Option<(LocatedAsset, Document)>, Box<dyn Error>> {
        if let Some(found) = self.document_cache.get(guid) {
            return Ok(Some(found.clone()));
        }
        let found = cached_document_by_guid(
            self.source,
            self.index,
            guid,
            &mut self.document_cache,
        )?;
        Ok(found)
    }

    fn add_chunk(&mut self, from: &str, guid: &[u8; 16], edge_kind: &str, label: String, depth: usize) {
        if is_zero_guid(guid) {
            self.diagnostics.push(format!(
                "{} references a zero chunk GUID ({label}); geometry may be embedded in its resource",
                from
            ));
            return;
        }

        let key = hex(guid).to_ascii_lowercase();
        let locations = self.index.by_chunk_guid.get(&key).cloned();
        let id = chunk_node_id(guid);
        let (status, graph_locs, decoded_size) = match locations.as_ref() {
            Some(rows) => (
                "present",
                graph_locations(rows),
                rows.first().map(|row| row.entry.size),
            ),
            None => ("missing_from_data_folder", Vec::new(), None),
        };
        let mut properties = BTreeMap::new();
        if let Some(size) = decoded_size {
            properties.insert("logical_size".to_owned(), size.to_string());
        }
        properties.insert("verification".to_owned(), "bundle_manifest_only".to_owned());
        if !self.insert_node(GraphNode {
            id: id.clone(),
            kind: "chunk".to_owned(),
            label: guid_text(guid),
            status: status.to_owned(),
            depth,
            path: None,
            root_type: None,
            instance_type: None,
            file_guid: None,
            instance_guid: None,
            resource_id: None,
            resource_type: None,
            chunk_guid: Some(guid_text(guid)),
            locations: graph_locs,
            properties,
        }) {
            return;
        }
        self.add_edge(from, &id, edge_kind, label, Some(guid_text(guid)), "direct");
    }

    fn add_resource(
        &mut self,
        from: &str,
        resource_id: u64,
        depth: usize,
    ) {
        let Some(indexed_locations) = self.index.by_resource_id.get(&resource_id).cloned() else {
            let id = format!("missing:res:{resource_id:016x}");
            self.unresolved_node(
                id.clone(),
                "missing_resource",
                &format!("Resource {resource_id:#018x}"),
                depth,
                "Resource ID does not occur in any indexed bundle manifest",
            );
            self.add_edge(from, &id, "ResourceReference", "resource ID", Some(format!("{resource_id:#018x}")), "direct");
            return;
        };

        let Some(resource_type) = indexed_locations.iter().find_map(|location| location.entry.resource_type) else {
            self.diagnostics.push(format!("Resource {resource_id:#018x} has no resource type in its manifest rows"));
            return;
        };
        // Resource IDs are normally unique across the game, but keep the type in the node key and avoid
        // accidentally merging entries if a future build reuses an ID for a different resource type.
        let locations: Vec<LocatedAsset> = indexed_locations
            .into_iter()
            .filter(|location| location.entry.resource_type == Some(resource_type))
            .collect();
        let Some(first) = locations.first() else { return };
        let id = resource_node_id(resource_type, resource_id);
        let mut node = GraphNode {
            id: id.clone(),
            kind: "resource".to_owned(),
            label: first.entry.name.clone(),
            status: "present".to_owned(),
            depth,
            path: Some(first.entry.name.clone()),
            root_type: None,
            instance_type: None,
            file_guid: None,
            instance_guid: None,
            resource_id: Some(format!("{resource_id:#018x}")),
            resource_type: Some(format!("{resource_type:#010x}")),
            chunk_guid: None,
            locations: graph_locations(&locations),
            properties: BTreeMap::new(),
        };
        let already_present = self.nodes.contains_key(&id);
        if !self.insert_node(node.clone()) {
            return;
        }
        self.add_edge(from, &id, "ResourceReference", "EBX resource reference", Some(format!("{resource_id:#018x}")), "direct");
        if already_present {
            return;
        }

        let resource = match self.source.resource(&first.entry.toc, &first.entry.bundle, resource_id) {
            Ok(resource) => resource,
            Err(error) => {
                node.status = "read_error".to_owned();
                node.properties.insert("read_error".to_owned(), error.to_string());
                self.nodes.insert(id, node);
                return;
            }
        };

        node.label = resource.name.clone();
        node.properties.insert("decoded_size".to_owned(), resource.bytes.len().to_string());
        node.properties.insert("manifest_locations".to_owned(), locations.len().to_string());
        let mut material_keys: Option<BTreeSet<u64>> = None;

        if resource.rtype == TEXTURE {
            match texture::read(&resource.bytes) {
                Ok(header) => {
                    node.properties.insert("resource_kind".to_owned(), "Texture".to_owned());
                    node.properties.insert("width".to_owned(), header.width.to_string());
                    node.properties.insert("height".to_owned(), header.height.to_string());
                    node.properties.insert("format".to_owned(), header.format.to_string());
                    node.properties.insert("mip_count".to_owned(), header.mip_count.to_string());
                    node.properties.insert("first_mip".to_owned(), header.first_mip.to_string());
                    node.properties.insert("flags".to_owned(), format!("{:#06x}", header.flags));
                    node.properties.insert("chunk_size".to_owned(), header.chunk_size.to_string());
                    self.add_chunk(&id, &header.chunk, "TexturePixelChunk", "texture pixels".to_owned(), depth + 1);
                }
                Err(error) => {
                    node.status = "read_error".to_owned();
                    node.properties.insert("parse_error".to_owned(), error.to_string());
                }
            }
        } else if resource.rtype == MESHSET {
            match meshset::read_resource(&resource.bytes, &resource.meta) {
                Ok(mesh) => {
                    let mesh_type = mesh
                        .header
                        .get(meshset::HEADER_TYPE)
                        .and_then(|value| meshset::MeshType::from_u8(*value));
                    node.properties.insert("resource_kind".to_owned(), "MeshSet".to_owned());
                    node.properties.insert("mesh_name".to_owned(), mesh.name.clone());
                    node.properties.insert("mesh_type".to_owned(), format!("{mesh_type:?}"));
                    node.properties.insert("lod_count".to_owned(), mesh.lods.len().to_string());
                    node.properties.insert("embedded_tail_size".to_owned(), mesh.tail.len().to_string());
                    let materials: BTreeSet<String> = mesh
                        .lods
                        .iter()
                        .flat_map(|lod| lod.sections.iter().map(|section| section.name.clone()))
                        .filter(|name| !name.is_empty())
                        .collect();
                    if !materials.is_empty() {
                        node.properties.insert("materials".to_owned(), materials.into_iter().collect::<Vec<_>>().join("; "));
                    }
                    // Each section names a shader material key. The game draws it through the
                    // global program/texture-set lookups and a ShaderBlockDepot entry for that key.
                    let keys: BTreeSet<u64> = mesh.lods.iter()
                        .flat_map(|lod| lod.sections.iter().map(|section| section.key))
                        .collect();
                    node.properties.insert(
                        "material_keys".to_owned(),
                        keys.iter().map(|key| format!("{key:#018x}")).collect::<Vec<_>>().join(";"),
                    );
                    material_keys = Some(keys);
                    for (lod_index, lod) in mesh.lods.iter().enumerate() {
                        let lod_label = format!(
                            "LOD {lod_index} ({} verts, {} index bytes, {} vertex bytes)",
                            lod.sections.iter().map(|section| u64::from(section.vertices)).sum::<u64>(),
                            lod.index_bytes,
                            lod.vertex_bytes
                        );
                        self.add_chunk(
                            &id,
                            &lod.chunk,
                            "MeshGeometryChunk",
                            lod_label,
                            depth + 1,
                        );
                    }
                }
                Err(error) => {
                    node.status = "read_error".to_owned();
                    node.properties.insert("parse_error".to_owned(), error.to_string());
                }
            }
        } else {
            node.properties.insert("resource_kind".to_owned(), "unparsed_resource".to_owned());
        }
        self.nodes.insert(id.clone(), node);
        if let Some(keys) = material_keys {
            self.add_material_depots(&id, &locations, &keys, depth + 1);
        }
    }

    fn depot_rids_in_bundle(&mut self, toc: &str, bundle: &str) -> Vec<u64> {
        if self.depots_by_bundle.is_none() {
            let mut map: HashMap<(String, String), Vec<u64>> = HashMap::new();
            for (rid, rows) in &self.index.by_resource_id {
                for row in rows.iter().filter(|row| row.entry.resource_type == Some(depot::RTYPE)) {
                    map.entry((row.entry.toc.to_ascii_lowercase(), row.entry.bundle.to_ascii_lowercase()))
                        .or_default()
                        .push(*rid);
                }
            }
            for rids in map.values_mut() {
                rids.sort_unstable();
                rids.dedup();
            }
            self.depots_by_bundle = Some(map);
        }
        self.depots_by_bundle.as_ref()
            .and_then(|map| map.get(&(toc.to_ascii_lowercase(), bundle.to_ascii_lowercase())))
            .cloned()
            .unwrap_or_default()
    }

    /// Follows a MeshSet's section material keys to the ShaderBlockDepot entries in the MeshSet's own
    /// bundle(s). Only the depots that supply one of the keys become graph nodes.
    fn add_material_depots(
        &mut self,
        mesh_id: &str,
        mesh_locations: &[LocatedAsset],
        keys: &BTreeSet<u64>,
        depth: usize,
    ) {
        let bundles: BTreeSet<(String, String)> = mesh_locations.iter()
            .map(|location| (location.entry.toc.clone(), location.entry.bundle.clone()))
            .collect();
        let mut supplied_keys = BTreeSet::new();
        for (toc, bundle) in &bundles {
            for rid in self.depot_rids_in_bundle(toc, bundle) {
                let resource = match self.source.resource(toc, bundle, rid) {
                    Ok(resource) => resource,
                    Err(error) => {
                        self.diagnostics.push(format!("ShaderBlockDepot {rid:#018x} in {bundle} could not be read: {error}"));
                        continue;
                    }
                };
                let parsed = match depot::read(&resource.bytes, &resource.meta) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        self.diagnostics.push(format!("ShaderBlockDepot {} could not be parsed: {error}", resource.name));
                        continue;
                    }
                };
                let supplied: BTreeSet<u64> = parsed.entries.iter()
                    .map(|(key, _)| *key)
                    .filter(|key| keys.contains(key))
                    .collect();
                if supplied.is_empty() {
                    continue;
                }
                let id = resource_node_id(depot::RTYPE, rid);
                if !self.nodes.contains_key(&id) {
                    let locations: Vec<LocatedAsset> = self.index.by_resource_id.get(&rid)
                        .into_iter()
                        .flatten()
                        .filter(|row| row.entry.resource_type == Some(depot::RTYPE))
                        .cloned()
                        .collect();
                    let mut properties = BTreeMap::new();
                    properties.insert("resource_kind".to_owned(), "ShaderBlockDepot".to_owned());
                    properties.insert("decoded_size".to_owned(), resource.bytes.len().to_string());
                    properties.insert("depot_version".to_owned(), parsed.version.to_string());
                    properties.insert("entry_count".to_owned(), parsed.entries.len().to_string());
                    match depot_texture_refs(&parsed, &supplied) {
                        Ok(textures) => {
                            let names: Vec<String> = textures.iter().map(|guid| {
                                let name = self.index.guid_names.get(guid).unwrap_or("<unknown EBX>");
                                format!("{name} [{}]", guid_text(guid))
                            }).collect();
                            properties.insert("texture_references".to_owned(), names.join("; "));
                        }
                        Err(error) => {
                            properties.insert("texture_reference_error".to_owned(), error.to_string());
                        }
                    }
                    let _ = self.insert_node(GraphNode {
                        id: id.clone(),
                        kind: "resource".to_owned(),
                        label: resource.name.clone(),
                        status: "present".to_owned(),
                        depth,
                        path: Some(resource.name.clone()),
                        root_type: None,
                        instance_type: None,
                        file_guid: None,
                        instance_guid: None,
                        resource_id: Some(format!("{rid:#018x}")),
                        resource_type: Some(format!("{:#010x}", depot::RTYPE)),
                        chunk_guid: None,
                        locations: graph_locations(&locations),
                        properties,
                    });
                }
                let key_text: Vec<String> = supplied.iter().map(|key| format!("{key:#018x}")).collect();
                self.add_edge(
                    mesh_id,
                    &id,
                    "MaterialDepot",
                    format!("{} material key(s)", supplied.len()),
                    Some(key_text.join(";")),
                    "direct",
                );
                supplied_keys.extend(supplied);
            }
        }
        let missing: Vec<String> = keys.difference(&supplied_keys).map(|key| format!("{key:#018x}")).collect();
        if !missing.is_empty() {
            if let Some(node) = self.nodes.get_mut(mesh_id) {
                node.properties.insert("material_keys_without_depot".to_owned(), missing.join(";"));
            }
            self.diagnostics.push(format!(
                "MeshSet {mesh_id} has material key(s) {} with no ShaderBlockDepot entry in its own bundle(s)",
                missing.join(", "),
            ));
        }
    }

    fn add_import_edges(&mut self, pending: &PendingDocument, source_id: &str) -> Result<(), Box<dyn Error>> {
        let uses = external_pointer_uses(&pending.document);
        for (import_index, import) in pending.document.imports.iter().enumerate() {
            let child_depth = pending.depth.saturating_add(1);
            let pointer_uses = uses.get(&import_index).copied().unwrap_or(0);
            let class_type = match self.resolve_document_guid(&import.file_guid)? {
                Some((child_location, child_document)) => {
                    let instance_type = imported_instance_type_name(&child_document, &import.class_guid).to_owned();
                    let target_id = self.document_node(&child_location, &child_document, child_depth);
                    self.add_edge(
                        source_id,
                        &target_id,
                        "EBXImport",
                        format!("import [{import_index}] ({pointer_uses} decoded pointer uses)"),
                        Some(format!("class_guid={}; instance_type={instance_type}", guid_text(&import.class_guid))),
                        if pointer_uses > 0 { "direct" } else { "unverified_or_unreferenced" },
                    );
                    self.queue_document(child_location, child_document, child_depth);
                    instance_type
                }
                None => {
                    let target_id = format!("missing:ebx:{}", guid_text(&import.file_guid));
                    let path = self
                        .index
                        .guid_names
                        .get(&import.file_guid)
                        .unwrap_or("<unknown EBX>")
                        .to_owned();
                    self.unresolved_node(
                        target_id.clone(),
                        "missing_ebx",
                        &path,
                        child_depth,
                        "Import file GUID could not be resolved to a readable EBX document",
                    );
                    self.add_edge(
                        source_id,
                        &target_id,
                        "EBXImport",
                        format!("import [{import_index}] ({pointer_uses} decoded pointer uses)"),
                        Some(format!("file_guid={}; class_guid={}", guid_text(&import.file_guid), guid_text(&import.class_guid))),
                        if pointer_uses > 0 { "direct" } else { "unverified_or_unreferenced" },
                    );
                    "<unresolved>".to_owned()
                }
            };
            let _ = class_type;
        }
        Ok(())
    }

    fn expected_asset_type(asset_type_id: Option<&str>) -> Option<&'static str> {
        match asset_type_id {
            Some("1") => Some("DingoMorphPreset"),
            Some("3") => Some("AppearanceShaderExpressionPreset"),
            _ => None,
        }
    }

    fn add_asset_path_edges(&mut self, pending: &PendingDocument, source_id: &str) -> Result<(), Box<dyn Error>> {
        let paths = extract_asset_paths(&pending.document);
        for (path_index, path) in paths.iter().enumerate() {
            let child_depth = pending.depth.saturating_add(1);
            let exact_path = path.asset_name.replace('\\', "/").to_ascii_lowercase();
            let expected_type = Self::expected_asset_type(path.asset_type_id.as_deref());

            // AssetTypeId 2 names a geometry asset, which resolves to a MeshSet RES rather
            // than an EBX. The game commonly omits the "_mesh" suffix from AssetName.
            if path.asset_type_id.as_deref() == Some("2") {
                let mut probes = vec![exact_path.clone()];
                if !exact_path.ends_with("_mesh") {
                    probes.push(format!("{exact_path}_mesh"));
                }
                let has_path = exact_path.contains('/');
                let mut candidates: BTreeMap<u64, LocatedAsset> = BTreeMap::new();
                let mut exact_match = false;
                for locations in self.index.by_resource_id.values() {
                    for location in locations {
                        if location.entry.resource_type != Some(MESHSET) { continue; }
                        let name = location.entry.name.to_ascii_lowercase();
                        if probes.iter().any(|probe| name == probe.as_str()) {
                            exact_match = true;
                            if let Some(rid) = location.entry.resource_id {
                                candidates.entry(rid).or_insert_with(|| location.clone());
                            }
                        }
                    }
                }
                if candidates.is_empty() && !has_path {
                    let basenames: Vec<String> = probes.iter().map(|probe|
                        probe.rsplit('/').next().unwrap_or(probe).to_owned()
                    ).collect();
                    for locations in self.index.by_resource_id.values() {
                        for location in locations {
                            if location.entry.resource_type != Some(MESHSET) { continue; }
                            let basename = location.entry.name.rsplit('/').next().unwrap_or(&location.entry.name)
                                .to_ascii_lowercase();
                            if basenames.iter().any(|probe| basename == probe.as_str()) {
                                if let Some(rid) = location.entry.resource_id {
                                    candidates.entry(rid).or_insert_with(|| location.clone());
                                }
                            }
                        }
                    }
                }

                if candidates.len() == 1 {
                    let (rid, mesh_location) = candidates.into_iter().next().unwrap();
                    self.add_resource(source_id, rid, child_depth);
                    let target_id = resource_node_id(MESHSET, rid);
                    self.add_edge(
                        source_id,
                        &target_id,
                        "AssetPath",
                        format!("AssetPaths[{path_index}] type=2"),
                        Some(path.asset_name.clone()),
                        if exact_match { "exact_meshset_path" } else { "unique_meshset_filename" },
                    );

                    // The game reaches a mesh through two EBX documents of the same name family, which no EBX
                    // references back to the MeshSet: the SkinnedMeshAsset named like the MeshSet (it holds
                    // `MeshSetResource`) and the ObjectBlueprint named like it without `_mesh` (its
                    // MeshProxyEntityData points at the asset). The bundle-reference table registers the
                    // blueprint's name. Observed in ReSkate's busenitzpro bundle and the source's kader bundle;
                    // a carried MeshSet without them is never found and equipping the item crashes. Exact names only.
                    let mesh_name = mesh_location.entry.name.to_ascii_lowercase();
                    let mut family = vec![("MeshAsset", mesh_name.clone())];
                    if let Some(stem) = mesh_name.strip_suffix("_mesh") {
                        family.push(("MeshBlueprint", stem.to_owned()));
                        // The MeshVariationDatabase listing the mesh's materials (a Studio-built mod adds one per
                        // mesh, named `..._variation_N`; in the source it is the bundle's own database).
                        family.push((
                            "MeshVariationDb",
                            format!("{stem}_cas_main_bundlereftable/meshvariationdb_win32"),
                        ));
                    }
                    for (role, name) in family {
                        let Some(locations) = self.index.by_name.get(&name).cloned() else { continue };
                        for location in locations {
                            if location.entry.kind != Kind::Ebx { continue; }
                            let Ok(size) = usize::try_from(location.entry.size) else { continue };
                            let Ok(bytes) = self.source.payload(location.entry.file, size) else { continue };
                            let Ok(document) = ebx::read(&bytes) else { continue };
                            if !matches!(
                                document.root_type.as_str(),
                                "SkinnedMeshAsset" | "ObjectBlueprint" | "MeshVariationDatabase"
                            ) { continue; }
                            self.document_cache.insert(document.file_guid, (location.clone(), document.clone()));
                            let family_id = self.document_node(&location, &document, child_depth + 1);
                            self.add_edge(
                                &target_id,
                                &family_id,
                                role,
                                format!("{role} of the MeshSet"),
                                Some(name.clone()),
                                "mesh_family_exact_name",
                            );
                            self.queue_document(location, document, child_depth + 1);
                            break;
                        }
                    }
                } else {
                    let missing_id = format!("missing:assetpath:{}:{path_index}", source_id);
                    let reason = if candidates.is_empty() {
                        "AssetPaths.AssetName did not resolve to a MeshSet resource"
                    } else {
                        "AssetPaths.AssetName matches multiple distinct MeshSet resource IDs"
                    };
                    self.unresolved_node(
                        missing_id.clone(),
                        "unresolved_asset_path",
                        &path.asset_name,
                        child_depth,
                        reason,
                    );
                    if let Some(node) = self.nodes.get_mut(&missing_id) {
                        node.properties.insert("asset_type_id".to_owned(), "2".to_owned());
                    }
                    self.add_edge(
                        source_id,
                        &missing_id,
                        "AssetPath",
                        format!("AssetPaths[{path_index}] type=2"),
                        Some(path.asset_name.clone()),
                        "meshset_path_unresolved",
                    );
                }
                continue;
            }

            // AssetPaths commonly stores only the preset's filename, while the EBX manifest
            // indexes its full virtual path. Permit that short form only when the expected
            // root type narrows it to one unique EBX. Never select an arbitrary basename match.
            let (locations, resolution) = if let Some(locations) = self.index.by_name.get(&exact_path) {
                (locations.clone(), "exact_path")
            } else if !path.asset_name.contains('/') && !path.asset_name.contains('\\') {
                let candidates = self.index.by_basename
                    .get(&exact_path)
                    .cloned()
                    .unwrap_or_default();
                (candidates, "filename_and_type")
            } else {
                (Vec::new(), "not_found")
            };

            if locations.is_empty() {
                let missing_id = format!("missing:assetpath:{}:{path_index}", source_id);
                let reason = if resolution == "not_found" {
                    "AssetPaths.AssetName did not match an exact EBX path or a unique filename/type reference"
                } else {
                    "No EBX with this filename exists in the index"
                };
                self.unresolved_node(
                    missing_id.clone(),
                    "unresolved_asset_path",
                    &path.asset_name,
                    child_depth,
                    reason,
                );
                if let Some(node) = self.nodes.get_mut(&missing_id) {
                    node.properties.insert(
                        "asset_type_id".to_owned(),
                        path.asset_type_id.clone().unwrap_or_default(),
                    );
                }
                self.add_edge(
                    source_id,
                    &missing_id,
                    "AssetPath",
                    format!("AssetPaths[{path_index}] type={}", path.asset_type_id.as_deref().unwrap_or("?")),
                    Some(path.asset_name.clone()),
                    "asset_path_not_found",
                );
                continue;
            }

            let mut candidates: Vec<(LocatedAsset, Document)> = Vec::new();
            let mut read_failures = 0usize;
            for location in &locations {
                let size = usize::try_from(location.entry.size)?;
                let bytes = match self.source.payload(location.entry.file, size) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        read_failures = read_failures.saturating_add(1);
                        continue;
                    }
                };
                let document = match ebx::read(&bytes) {
                    Ok(document) => document,
                    Err(_) => {
                        read_failures = read_failures.saturating_add(1);
                        continue;
                    }
                };
                if expected_type.is_none_or(|expected| document.root_type.as_str() == expected) {
                    self.document_cache.insert(
                        document.file_guid,
                        (location.clone(), document.clone()),
                    );
                    candidates.push((location.clone(), document));
                }
            }

            let unique_guids: BTreeSet<[u8; 16]> = candidates
                .iter()
                .map(|(_, document)| document.file_guid)
                .collect();

            // A short filename is useful only if type filtering leaves exactly one EBX.
            // Multiple bundle copies of that same EBX are fine; multiple distinct EBXs are not.
            if candidates.is_empty() || (resolution == "filename_and_type" && unique_guids.len() != 1) {
                let missing_id = format!("missing:assetpath:{}:{path_index}", source_id);
                let reason = if candidates.is_empty() {
                    if expected_type.is_some() {
                        format!("No readable filename match had expected root type {expected_type:?}; {read_failures} entries unreadable")
                    } else {
                        format!("No readable EBX matched the filename; {read_failures} entries unreadable")
                    }
                } else {
                    format!(
                        "Filename is ambiguous after root-type filtering: {} distinct EBX documents matched",
                        unique_guids.len()
                    )
                };
                self.unresolved_node(
                    missing_id.clone(),
                    "unresolved_asset_path",
                    &path.asset_name,
                    child_depth,
                    &reason,
                );
                if let Some(node) = self.nodes.get_mut(&missing_id) {
                    node.properties.insert(
                        "asset_type_id".to_owned(),
                        path.asset_type_id.clone().unwrap_or_default(),
                    );
                }
                self.add_edge(
                    source_id,
                    &missing_id,
                    "AssetPath",
                    format!("AssetPaths[{path_index}] type={}", path.asset_type_id.as_deref().unwrap_or("?")),
                    Some(path.asset_name.clone()),
                    "filename_ambiguous_or_unreadable",
                );
                continue;
            }

            let confidence = if resolution == "exact_path" {
                "exact_path_and_type"
            } else {
                "unique_filename_and_expected_type"
            };
            for (location, document) in candidates {
                let target_id = self.document_node(&location, &document, child_depth);
                self.add_edge(
                    source_id,
                    &target_id,
                    "AssetPath",
                    format!("AssetPaths[{path_index}] type={}", path.asset_type_id.as_deref().unwrap_or("?")),
                    Some(path.asset_name.clone()),
                    confidence,
                );
                self.queue_document(location, document, child_depth);
            }
        }
        Ok(())
    }

    fn expand_document(&mut self, pending: PendingDocument) -> Result<(), Box<dyn Error>> {
        let file_guid = pending.document.file_guid;
        if !self.expanded.insert(file_guid) {
            return Ok(());
        }
        let source_id = self.document_node(&pending.location, &pending.document, pending.depth);

        // Imports are retained even when no structured external pointer uses them. Some data can be stored in
        // boxed/raw records that a generic field walk cannot fully interpret.
        self.add_import_edges(&pending, &source_id)?;
        self.add_asset_path_edges(&pending, &source_id)?;

        for resource_id in collect_resource_ids(&pending.document) {
            self.add_resource(&source_id, resource_id, pending.depth.saturating_add(1));
        }
        Ok(())
    }

    fn build(
        mut self,
        root_location: LocatedAsset,
        root_document: Document,
        target: &str,
    ) -> Result<DependencyGraph, Box<dyn Error>> {
        let root_id = self.document_node(&root_location, &root_document, 0);
        self.queue_document(root_location, root_document, 0);

        while let Some(pending) = self.queue.pop_front() {
            self.expand_document(pending)?;
        }

        if self.omitted_nodes > 0 {
            self.diagnostics.push(format!(
                "Node limit {} reached; {} additional node(s) were omitted",
                self.max_nodes, self.omitted_nodes
            ));
        }

        let mut node_counts = BTreeMap::new();
        for node in self.nodes.values() {
            *node_counts.entry(node.kind.clone()).or_insert(0) += 1;
        }
        let mut edge_counts = BTreeMap::new();
        for edge in &self.edges {
            *edge_counts.entry(edge.kind.clone()).or_insert(0) += 1;
        }

        Ok(DependencyGraph {
            schema_version: 1,
            target: target.to_owned(),
            root: root_id,
            max_ebx_depth: self.max_depth,
            max_nodes: self.max_nodes,
            nodes: self.nodes.into_values().collect(),
            edges: self.edges,
            diagnostics: self.diagnostics,
            node_counts,
            edge_counts,
        })
    }
}

fn build_dependency_graph(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    root: &FoundAsset,
    target: &str,
    max_depth: usize,
    max_nodes: usize,
) -> Result<DependencyGraph, Box<dyn Error>> {
    let builder = GraphBuilder {
        source,
        index,
        nodes: BTreeMap::new(),
        edges: Vec::new(),
        edge_keys: BTreeSet::new(),
        queue: VecDeque::new(),
        expanded: BTreeSet::new(),
        document_cache: HashMap::new(),
        max_depth,
        max_nodes,
        omitted_nodes: 0,
        diagnostics: Vec::new(),
        depots_by_bundle: None,
    };
    builder.build(
        LocatedAsset { entry: root.entry.clone() },
        root.document.clone(),
        target,
    )
}

fn graph_to_dot(graph: &DependencyGraph) -> String {
    fn quote(value: &str) -> String {
        value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
    }
    let mut out = String::from("digraph ReSkateDependencies {\n  rankdir=LR;\n  graph [overlap=false];\n  node [shape=box, fontsize=9];\n");
    for node in &graph.nodes {
        let label = match node.kind.as_str() {
            "ebx" => format!("EBX\n{}\n{}", node.label, node.root_type.as_deref().unwrap_or("?")),
            "resource" => format!("RES\n{}\n{}", node.label, node.resource_id.as_deref().unwrap_or("?")),
            "chunk" => format!("CHUNK\n{}", node.label),
            _ => format!("{}\n{}\n{}", node.kind, node.label, node.status),
        };
        let _ = writeln!(out, "  \"{}\" [label=\"{}\"];", quote(&node.id), quote(&label));
    }
    for edge in &graph.edges {
        let _ = writeln!(
            out,
            "  \"{}\" -> \"{}\" [label=\"{}\"];",
            quote(&edge.from),
            quote(&edge.to),
            quote(&format!("{}: {}", edge.kind, edge.label))
        );
    }
    out.push_str("}\n");
    out
}

fn graph_summary(graph: &DependencyGraph) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "ReSkate dependency graph");
    let _ = writeln!(out, "========================");
    let _ = writeln!(out, "Target: {}", graph.target);
    let _ = writeln!(out, "Root: {}", graph.root);
    let _ = writeln!(out, "Max EBX recursion depth: {}", graph.max_ebx_depth);
    let _ = writeln!(out, "Nodes: {}", graph.nodes.len());
    for (kind, count) in &graph.node_counts {
        let _ = writeln!(out, "  {kind}: {count}");
    }
    let _ = writeln!(out, "Edges: {}", graph.edges.len());
    for (kind, count) in &graph.edge_counts {
        let _ = writeln!(out, "  {kind}: {count}");
    }
    let unresolved: Vec<&GraphNode> = graph.nodes.iter().filter(|node| node.status != "present").collect();
    let _ = writeln!(out, "Unresolved/non-present nodes: {}", unresolved.len());
    for node in unresolved {
        let reason = node.properties.get("reason").map(String::as_str).unwrap_or(node.status.as_str());
        let _ = writeln!(out, "  {} [{}]: {} ({reason})", node.id, node.kind, node.label);
    }
    if !graph.diagnostics.is_empty() {
        let _ = writeln!(out, "Diagnostics: {}", graph.diagnostics.len());
        for diagnostic in &graph.diagnostics {
            let _ = writeln!(out, "  - {diagnostic}");
        }
    }
    out
}

fn write_graph_outputs(
    output_dir: &Path,
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    root: &FoundAsset,
    target: &str,
    max_depth: usize,
    max_nodes: usize,
) -> Result<DependencyGraph, Box<dyn Error>> {
    let graph = build_dependency_graph(source, index, root, target, max_depth, max_nodes)?;
    let json_path = output_dir.join("donor_graph.json");
    let dot_path = output_dir.join("donor_graph.dot");
    let summary_path = output_dir.join("donor_graph_summary.txt");

    fs::write(&json_path, serde_json::to_vec_pretty(&graph)?)?;
    fs::write(&dot_path, graph_to_dot(&graph))?;
    fs::write(&summary_path, graph_summary(&graph))?;
    Ok(graph)
}


#[derive(Serialize)]
struct NewItemRecord {
    path: String,
    source_locations: Vec<String>,
}

#[derive(Serialize)]
struct RemovedItemRecord {
    path: String,
    older_build_locations: Vec<String>,
}

#[derive(Serialize)]
struct DiscoveryReport {
    source_data: String,
    reskate_data: String,
    source_ebx_items: usize,
    reskate_ebx_items: usize,
    new_item_count: usize,
    new_items: Vec<NewItemRecord>,
    removed_item_count: usize,
    removed_items: Vec<RemovedItemRecord>,
}

pub(crate) fn run_discovery(args: Vec<std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    if args.len() != 3 && args.len() != 4 {
        return Err(
            "Usage: discover <source Data folder|.bin> <ReSkate Data folder|.bin> [oo2core_9_win64.dll] <output folder>"
                .into(),
        );
    }

    let (source_root, source_cached) = resolve_index_input(PathBuf::from(&args[0]))?;
    let (reskate_root, reskate_cached) = resolve_index_input(PathBuf::from(&args[1]))?;
    let (oodle_path, output_dir) = if args.len() == 4 {
        (Some(PathBuf::from(&args[2])), PathBuf::from(&args[3]))
    } else {
        (None, PathBuf::from(&args[2]))
    };
    if (source_cached.is_none() || reskate_cached.is_none()) && oodle_path.is_none() {
        return Err("An Oodle DLL path is required when either input is a Data folder.".into());
    }
    fs::create_dir_all(&output_dir)?;

    // Cached indexes already contain the manifest metadata needed by discovery.
    // Only open Data folders and load Oodle for inputs that still need indexing.
    let source_folder = if source_cached.is_none() {
        Some(Folder::open(&source_root)?)
    } else {
        None
    };
    let reskate_folder = if reskate_cached.is_none() {
        Some(Folder::open(&reskate_root)?)
    } else {
        None
    };
    let oodle = if source_folder.is_some() || reskate_folder.is_some() {
        Some(unsafe { Oodle::load(oodle_path.as_ref().expect("Oodle path validated above"), Version::V9)? })
    } else {
        None
    };

    let (source_index, source_unread) = match source_cached {
        Some(cached) => {
            println!("Using cached source asset index.");
            cached
        }
        None => {
            let folder = source_folder.as_ref().expect("uncached source has an open Data folder");
            let source = Source { folder, base: Some(folder), oodle: oodle.as_ref() };
            println!("Indexing source installation...");
            let mut unread = Vec::new();
            let index = build_global_index(&source, folder, &mut unread)?;
            (index, unread)
        }
    };
    let (reskate_index, reskate_unread) = match reskate_cached {
        Some(cached) => {
            println!("Using cached ReSkate asset index.");
            cached
        }
        None => {
            let folder = reskate_folder.as_ref().expect("uncached ReSkate input has an open Data folder");
            let reskate = Source { folder, base: Some(folder), oodle: oodle.as_ref() };
            println!("Indexing ReSkate installation...");
            let mut unread = Vec::new();
            let index = build_global_index(&reskate, folder, &mut unread)?;
            (index, unread)
        }
    };

    // Only compare complete EBX asset paths. Basenames, GUID similarity, and content
    // are intentionally not used to discover candidates.
    let source_items: BTreeSet<String> = source_index
        .by_name
        .keys()
        .filter(|name| name.starts_with("items/"))
        .cloned()
        .collect();
    let reskate_items: BTreeSet<String> = reskate_index
        .by_name
        .keys()
        .filter(|name| name.starts_with("items/"))
        .cloned()
        .collect();

    let mut new_items = Vec::new();
    for path in source_items.difference(&reskate_items) {
        let locations = source_index
            .by_name
            .get(path)
            .into_iter()
            .flatten()
            .map(|location| {
                format!(
                    "{} :: {}",
                    location.entry.toc, location.entry.bundle
                )
            })
            .collect();
        new_items.push(NewItemRecord {
            path: path.clone(),
            source_locations: locations,
        });
    }

    let mut removed_items = Vec::new();
    for path in reskate_items.difference(&source_items) {
        let locations = reskate_index
            .by_name
            .get(path)
            .into_iter()
            .flatten()
            .map(|location| {
                format!(
                    "{} :: {}",
                    location.entry.toc, location.entry.bundle
                )
            })
            .collect();
        removed_items.push(RemovedItemRecord {
            path: path.clone(),
            older_build_locations: locations,
        });
    }

    let report = DiscoveryReport {
        source_data: source_root.display().to_string(),
        reskate_data: reskate_root.display().to_string(),
        source_ebx_items: source_items.len(),
        reskate_ebx_items: reskate_items.len(),
        new_item_count: new_items.len(),
        new_items,
        removed_item_count: removed_items.len(),
        removed_items,
    };

    let text_path = output_dir.join("new_items.txt");
    let removed_text_path = output_dir.join("removed_items.txt");
    let json_path = output_dir.join("new_items.json");
    let summary_path = output_dir.join("scan_summary.txt");

    let mut paths = String::new();
    for item in &report.new_items {
        let _ = writeln!(paths, "{}", item.path);
    }
    fs::write(&text_path, paths)?;

    let mut removed_paths = String::new();
    for item in &report.removed_items {
        let _ = writeln!(removed_paths, "{}", item.path);
    }
    fs::write(&removed_text_path, removed_paths)?;
    fs::write(&json_path, serde_json::to_vec_pretty(&report)?)?;

    let summary = format!(
        "ReSkate Backporter item discovery\n\
         =================================\n\
         Source EBX items:  {}\n\
         ReSkate EBX items: {}\n\
         New item paths:   {}\n\
         Removed item paths: {}\n\
         Net item change:  {:+}\n\
         \n\
         Source unreadable manifest/document entries: {}\n\
         ReSkate unreadable manifest/document entries: {}\n\
         \n\
         New item paths:     {}\n\
         Removed item paths: {}\n",
        report.source_ebx_items,
        report.reskate_ebx_items,
        report.new_item_count,
        report.removed_item_count,
        report.source_ebx_items as isize - report.reskate_ebx_items as isize,
        source_unread.len(),
        reskate_unread.len(),
        text_path.display(),
        removed_text_path.display(),
    );
    fs::write(&summary_path, &summary)?;

    println!("\n{summary}");
    println!("JSON details: {}", json_path.display());
    Ok(())
}


#[derive(Clone, Debug, Serialize)]
struct AssetComparison {
    source_node_id: String,
    kind: String,
    source_asset: String,
    status: String,
    reskate_matches: Vec<String>,
    donor_meshset_candidates: Vec<String>,
    notes: Vec<String>,
}

#[derive(Debug, Serialize)]
struct CompareReport {
    source_item: String,
    reskate_donor_item: String,
    source_dependency_nodes: usize,
    donor_dependency_nodes: usize,
    source_diagnostics: Vec<String>,
    donor_diagnostics: Vec<String>,
    comparisons: Vec<AssetComparison>,
}

fn meshset_signature(node: &GraphNode) -> Option<String> {
    if node.properties.get("resource_kind").map(String::as_str) != Some("MeshSet") {
        return None;
    }
    Some(format!(
        "{}|{}|{}",
        node.properties.get("mesh_type").map(String::as_str).unwrap_or("?"),
        node.properties.get("lod_count").map(String::as_str).unwrap_or("?"),
        node.properties.get("materials").map(String::as_str).unwrap_or("")
    ))
}

fn format_graph_locations(locations: &[LocatedAsset]) -> Vec<String> {
    // Manifest entries are storage locations, not distinct logical assets.
    // Report one representative location rather than repeating the same asset
    // for every bundle that happens to contain it.
    locations.first().map(|location| {
        vec![format!("{} [{} :: {}]", location.entry.name, location.entry.toc, location.entry.bundle)]
    }).unwrap_or_default()
}

fn compare_source_graph(
    source_graph: &DependencyGraph,
    reskate_index: &GlobalAssetIndex,
    reskate_source: &Source<'_>,
    donor_graph: &DependencyGraph,
) -> Vec<AssetComparison> {
    let donor_meshsets: Vec<&GraphNode> = donor_graph.nodes.iter()
        .filter(|node| meshset_signature(node).is_some())
        .collect();

    let mut comparisons = Vec::new();
    for node in &source_graph.nodes {
        let mut comparison = AssetComparison {
            source_node_id: node.id.clone(),
            kind: node.kind.clone(),
            source_asset: node.path.clone().unwrap_or_else(|| node.label.clone()),
            status: node.status.clone(),
            reskate_matches: Vec::new(),
            donor_meshset_candidates: Vec::new(),
            notes: Vec::new(),
        };

        match node.kind.as_str() {
            "ebx" => {
                if let Some(path) = node.path.as_deref() {
                    let exact = reskate_index.by_name.get(&path.to_ascii_lowercase());
                    let basename = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
                    let candidates = exact.cloned().or_else(|| reskate_index.by_basename.get(&basename).cloned());

                    if let Some(locations) = candidates {
                        let mut matching: BTreeMap<[u8; 16], (LocatedAsset, String)> = BTreeMap::new();
                        let mut other_root_types = BTreeSet::new();
                        let mut unreadable = 0usize;
                        for location in &locations {
                            let Ok(size) = usize::try_from(location.entry.size) else {
                                unreadable += 1;
                                continue;
                            };
                            let Ok(bytes) = reskate_source.payload(location.entry.file, size) else {
                                unreadable += 1;
                                continue;
                            };
                            match ebx::read(&bytes) {
                                Ok(document) if document.root_type == node.root_type.as_deref().unwrap_or("") => {
                                    matching.entry(document.file_guid).or_insert((location.clone(), document.root_type));
                                }
                                Ok(document) => {
                                    other_root_types.insert(document.root_type);
                                }
                                Err(_) => unreadable += 1,
                            }
                        }

                        if matching.len() == 1 {
                            let (location, root_type) = matching.values().next().unwrap();
                            comparison.reskate_matches = vec![format!(
                                "{} [root_type={}, file_guid={}]",
                                location.entry.name,
                                root_type,
                                guid_text(matching.keys().next().unwrap())
                            )];
                            comparison.status = if exact.is_some() {
                                "exact_path_and_root_type_match_needs_field_comparison".to_owned()
                            } else {
                                "same_filename_and_root_type_match_needs_field_comparison".to_owned()
                            };
                            comparison.notes.push("Found the referenced base EBX in ReSkate. Only the logical asset is listed; duplicate bundle placements are collapsed.".to_owned());
                        } else if matching.len() > 1 {
                            comparison.status = "ambiguous_reskate_ebx_filename_and_type".to_owned();
                            comparison.notes.push(format!(
                                "{} distinct ReSkate EBX documents matched this name and root type; refusing to choose one.",
                                matching.len()
                            ));
                        } else if !other_root_types.is_empty() {
                            comparison.status = "reskate_ebx_name_found_with_different_root_type".to_owned();
                            comparison.notes.push(format!(
                                "ReSkate has this EBX name, but its root type(s) differ: {}",
                                other_root_types.into_iter().collect::<Vec<_>>().join(", ")
                            ));
                        } else {
                            comparison.status = "exact_or_filename_match_unreadable".to_owned();
                        }
                        if unreadable > 0 {
                            comparison.notes.push(format!("{unreadable} matching ReSkate EBX location(s) could not be decoded."));
                        }
                    } else {
                        comparison.status = "missing_from_reskate_exact_path_and_filename".to_owned();
                        comparison.notes.push("No EBX with this exact path or filename exists in the ReSkate index.".to_owned());
                    }
                } else {
                    comparison.status = "ebx_without_resolved_path".to_owned();
                }
            }
            "resource" if is_depot_node(node) => {
                comparison.status = "shader_block_depot_handled_by_material_key_step".to_owned();
                comparison.notes.push(
                    "ShaderBlockDepot reached through MeshSet material keys. If the MeshSet is reused from ReSkate, ReSkate's own depot serves it; if the MeshSet is carried, only the entries for its keys are packaged (see material_keys_report.txt).".to_owned(),
                );
            }
            "resource" => {
                let source_type = node.resource_type.as_deref().unwrap_or("");
                let candidate_ids: BTreeSet<u64> = reskate_index.by_resource_id.iter()
                    .filter(|(_, rows)| rows.iter().any(|location| {
                        location.entry.name.eq_ignore_ascii_case(&node.label)
                            && location.entry.resource_type
                                .is_some_and(|kind| format!("{kind:#010x}") == source_type)
                    }))
                    .map(|(resource_id, _)| *resource_id)
                    .collect();

                if candidate_ids.len() == 1 {
                    let candidate_id = *candidate_ids.iter().next().unwrap();
                    let candidates = reskate_index.by_resource_id.get(&candidate_id).cloned().unwrap_or_default();
                    comparison.reskate_matches = format_graph_locations(&candidates);
                    comparison.status = "same_resource_name_and_type_reused".to_owned();
                    comparison.notes.push(format!(
                        "The resource is resolved by name and type, then source EBX references are rewritten to ReSkate resource ID {candidate_id:#018x}; source resource data is omitted, along with chunks used only by that resource."
                    ));
                } else if candidate_ids.is_empty() {
                    comparison.status = "no_reskate_resource_name_and_type_match".to_owned();
                    comparison.notes.push("No ReSkate resource with this exact asset name and resource type exists; the source resource must be carried over.".to_owned());
                } else {
                    comparison.status = "ambiguous_reskate_resource_name_and_type".to_owned();
                    comparison.notes.push(format!(
                        "{} distinct ReSkate resource IDs share this asset name and type; automatic reuse will refuse to choose.",
                        candidate_ids.len()
                    ));
                }

                if let Some(signature) = meshset_signature(node) {
                    for donor in &donor_meshsets {
                        if meshset_signature(donor).as_deref() == Some(signature.as_str()) {
                            comparison.donor_meshset_candidates.push(format!(
                                "{} [{}] LODs={} materials={}",
                                donor.label,
                                donor.id,
                                donor.properties.get("lod_count").map(String::as_str).unwrap_or("?"),
                                donor.properties.get("materials").map(String::as_str).unwrap_or("<none>")
                            ));
                        }
                    }
                    if !comparison.donor_meshset_candidates.is_empty() {
                        comparison.notes.push("Donor MeshSet has matching type, LOD count, and material-name signature. This is a structural lead only; geometry and material behavior are not proven equivalent.".to_owned());
                    }
                }
            }
            "chunk" => {
                if let Some(guid) = node.chunk_guid.as_deref() {
                    let key = guid.replace('-', "").to_ascii_lowercase();
                    if let Some(locations) = reskate_index.by_chunk_guid.get(&key) {
                        comparison.reskate_matches = format_graph_locations(locations);
                        comparison.status = "same_chunk_guid_present".to_owned();
                        comparison.notes.push("The exact chunk GUID exists in ReSkate; payload verification is still pending.".to_owned());
                    } else {
                        comparison.status = "missing_exact_chunk_guid_from_reskate".to_owned();
                        comparison.notes.push("The exact chunk GUID is absent. No alternate chunk is inferred from size or appearance.".to_owned());
                    }
                }
            }
            "unresolved_asset_path" => {
                let asset_type_id = node.properties.get("asset_type_id").map(String::as_str).filter(|value| !value.is_empty());
                let expected_type = GraphBuilder::expected_asset_type(asset_type_id);
                let normalized = node.label.replace('\\', "/").to_ascii_lowercase();
                let exact = reskate_index.by_name.get(&normalized);
                let candidates = if let Some(exact) = exact {
                    exact.clone()
                } else if !node.label.contains('/') && !node.label.contains('\\') {
                    reskate_index.by_basename.get(&normalized).cloned().unwrap_or_default()
                } else {
                    Vec::new()
                };

                let mut all_matches: BTreeMap<[u8; 16], (LocatedAsset, Document)> = BTreeMap::new();
                for location in &candidates {
                    let Ok(size) = usize::try_from(location.entry.size) else { continue };
                    let Ok(bytes) = reskate_source.payload(location.entry.file, size) else { continue };
                    let Ok(document) = ebx::read(&bytes) else { continue };
                    all_matches.entry(document.file_guid).or_insert((location.clone(), document));
                }
                let typed_matches: Vec<([u8; 16], (LocatedAsset, Document))> = all_matches
                    .iter()
                    .filter(|(_, (_, document))| expected_type.is_none_or(|expected| document.root_type == expected))
                    .map(|(guid, value)| (*guid, value.clone()))
                    .collect();

                let (selected, type_verified) = if typed_matches.len() == 1 {
                    (Some(typed_matches[0].1.clone()), true)
                } else if typed_matches.is_empty() && all_matches.len() == 1 {
                    // Keep a unique exact filename/path result visible even if the current
                    // AssetTypeId mapping does not recognize its root type. Do not silently
                    // discard a real base asset; explicitly mark the type mismatch for review.
                    (all_matches.values().next().cloned(), false)
                } else {
                    (None, false)
                };

                if let Some((location, document)) = selected {
                    comparison.reskate_matches = vec![format!(
                        "{} [root_type={}, file_guid={}]",
                        location.entry.name,
                        document.root_type,
                        guid_text(&document.file_guid)
                    )];
                    comparison.status = if !type_verified {
                        "asset_path_found_in_reskate_root_type_unverified".to_owned()
                    } else if exact.is_some() {
                        "asset_path_found_in_reskate_exact_path".to_owned()
                    } else {
                        "asset_path_found_in_reskate_unique_filename_and_type".to_owned()
                    };
                    if type_verified {
                        comparison.notes.push("Resolved the source AssetPath directly against ReSkate. This is the referenced base EBX, not a list of cosmetics that may use it.".to_owned());
                    } else {
                        comparison.notes.push(format!(
                            "A unique ReSkate EBX matched the path/filename, but its root type ({}) did not match the expected type ({}). Kept it visible for review instead of silently dropping the dependency.",
                            document.root_type,
                            expected_type.unwrap_or("<unspecified>")
                        ));
                    }
                } else if all_matches.len() > 1 {
                    comparison.status = "asset_path_ambiguous_in_reskate".to_owned();
                    comparison.notes.push(format!(
                        "{} distinct ReSkate EBX documents matched this AssetPath; refusing to select one.",
                        all_matches.len()
                    ));
                } else {
                    comparison.status = "asset_path_missing_from_reskate".to_owned();
                    comparison.notes.push("The unresolved source AssetPath was also not found in ReSkate by exact path or filename.".to_owned());
                }
            }
            _ => {
                if node.status != "present" {
                    comparison.notes.push(node.properties.get("reason").cloned().unwrap_or_else(|| "Source dependency could not be resolved.".to_owned()));
                }
            }
        }

        comparisons.push(comparison);
    }
    comparisons
}



#[derive(Clone)]
struct ProjectAsset {
    kind: u32,
    added: bool,
    name: String,
    user_data: String,
    res_type: u32,
    res_rid: u64,
    res_meta: Vec<u8>,
    id: [u8; 16],
    bundles: Vec<String>,
    superbundles: Vec<String>,
    links: Vec<String>,
    range_start: u32,
    range_end: u32,
    logical_offset: u32,
    logical_size: u64,
    h32: u32,
    first_mip: i32,
    data: Vec<u8>,
}

fn project_asset_name_hash(name: &str) -> u32 {
    // ReSkate Studio's Fnv1.HashString implementation.
    name.as_bytes()
        .iter()
        .fold(5381u32, |hash, byte| hash.wrapping_mul(33) ^ u32::from(*byte))
}

fn project_u32(out: &mut Vec<u8>, value: u32) { out.extend_from_slice(&value.to_le_bytes()); }
fn project_u64(out: &mut Vec<u8>, value: u64) { out.extend_from_slice(&value.to_le_bytes()); }
fn project_i32(out: &mut Vec<u8>, value: i32) { out.extend_from_slice(&value.to_le_bytes()); }

fn project_string(out: &mut Vec<u8>, value: &str) -> Result<(), Box<dyn Error>> {
    project_u32(out, u32::try_from(value.len())?);
    out.extend_from_slice(value.as_bytes());
    Ok(())
}


fn project_read_u32(data: &[u8], at: &mut usize) -> Result<u32, Box<dyn Error>> {
    let value = u32::from_le_bytes(data.get(*at..*at + 4).ok_or("Truncated FBPROJECT u32")?.try_into()?);
    *at += 4;
    Ok(value)
}

fn project_read_u64(data: &[u8], at: &mut usize) -> Result<u64, Box<dyn Error>> {
    let value = u64::from_le_bytes(data.get(*at..*at + 8).ok_or("Truncated FBPROJECT u64")?.try_into()?);
    *at += 8;
    Ok(value)
}

fn project_skip(data: &[u8], at: &mut usize, size: usize) -> Result<(), Box<dyn Error>> {
    if size > data.len().saturating_sub(*at) { return Err("FBPROJECT field extends past end of file".into()); }
    *at += size;
    Ok(())
}

fn project_read_string(data: &[u8], at: &mut usize) -> Result<String, Box<dyn Error>> {
    let length = usize::try_from(project_read_u32(data, at)?)?;
    let end = (*at).checked_add(length).ok_or("FBPROJECT string length overflow")?;
    let bytes = data.get(*at..end).ok_or("Truncated FBPROJECT string")?;
    *at += length;
    Ok(std::str::from_utf8(bytes)?.to_owned())
}

fn validate_fbproject(data: &[u8], expected_assets: usize) -> Result<(), Box<dyn Error>> {
    if data.get(..8) != Some(&b"RSPROJT1"[..]) { return Err("Invalid FBPROJECT magic".into()); }
    let mut at = 8;
    if project_read_u32(data, &mut at)? != 2 { return Err("Unsupported FBPROJECT version".into()); }
    if project_read_string(data, &mut at)? != "Skate" { return Err("FBPROJECT profile is not Skate".into()); }
    let _head = project_read_u32(data, &mut at)?;
    for _ in 0..6 { let _ = project_read_string(data, &mut at)?; }
    project_skip(data, &mut at, 40)?;
    let count = usize::try_from(project_read_u32(data, &mut at)?)?;
    if count != expected_assets { return Err("FBPROJECT resource count did not round-trip".into()); }

    for _ in 0..count {
        let kind = project_read_u32(data, &mut at)?;
        let base_kind = kind & 0xff;
        if !(1..=3).contains(&base_kind) { return Err("FBPROJECT contains an unknown resource kind".into()); }
        let _name = project_read_string(data, &mut at)?;
        let _user_data = project_read_string(data, &mut at)?;
        let _res_type = project_read_u32(data, &mut at)?;
        let _res_id = project_read_u64(data, &mut at)?;
        let meta_size = usize::try_from(project_read_u64(data, &mut at)?)?;
        if base_kind != 2 && meta_size != 0 { return Err("Non-RES FBPROJECT asset has resource metadata".into()); }
        project_skip(data, &mut at, meta_size)?;
        let primary_id = data.get(at..at + 16).ok_or("Truncated FBPROJECT primary GUID")?;
        at += 16;
        let chunk_id = data.get(at..at + 16).ok_or("Truncated FBPROJECT chunk GUID")?;
        at += 16;
        match base_kind {
            1 if primary_id.iter().all(|byte| *byte == 0) || chunk_id.iter().any(|byte| *byte != 0) =>
                return Err("FBPROJECT EBX asset has invalid GUID fields".into()),
            2 if primary_id.iter().any(|byte| *byte != 0) || chunk_id.iter().any(|byte| *byte != 0) =>
                return Err("FBPROJECT RES asset has unexpected GUID fields".into()),
            3 if chunk_id.iter().all(|byte| *byte == 0)
                || (primary_id.iter().any(|byte| *byte != 0) && primary_id != chunk_id) =>
                return Err("FBPROJECT chunk asset must contain its GUID in the chunk GUID field".into()),
            _ => {}
        }
        project_skip(data, &mut at, 4 * 3 + 8 + 4)?;
        for _ in 0..3 {
            let entries = usize::try_from(project_read_u32(data, &mut at)?)?;
            if entries > 1_000_000 { return Err("FBPROJECT list count is unreasonable".into()); }
            for _ in 0..entries { let _ = project_read_string(data, &mut at)?; }
        }
        project_skip(data, &mut at, 1)?;
        let payload_size = usize::try_from(project_read_u64(data, &mut at)?)?;
        project_skip(data, &mut at, payload_size)?;
    }
    if at != data.len() { return Err(format!("FBPROJECT has {} trailing bytes", data.len() - at).into()); }
    Ok(())
}

fn write_fbproject(path: &Path, title: &str, assets: &[ProjectAsset]) -> Result<(), Box<dyn Error>> {
    let mut out = Vec::new();
    out.extend_from_slice(b"RSPROJT1");
    project_u32(&mut out, 2);
    project_string(&mut out, "Skate")?;
    project_u32(&mut out, 625200);
    for value in [title, "ReSkate Backporter", "Cosmetics", "1.0",
        "Backported cosmetic and its resolved dependencies.", ""] {
        project_string(&mut out, value)?;
    }
    out.resize(out.len() + 40, 0);
    project_u32(&mut out, u32::try_from(assets.len())?);

    for asset in assets {
        project_u32(&mut out, asset.kind | if asset.added { 0x100 } else { 0 });
        project_string(&mut out, &asset.name)?;
        project_string(&mut out, &asset.user_data)?;
        project_u32(&mut out, if asset.kind == 2 { asset.res_type } else { 0 });
        project_u64(&mut out, if asset.kind == 2 { asset.res_rid } else { 0 });
        project_u64(&mut out, if asset.kind == 2 { asset.res_meta.len() as u64 } else { 0 });
        if asset.kind == 2 { out.extend_from_slice(&asset.res_meta); }
        // FBPROJECT has separate EBX and chunk GUID slots: EBX identity
        // is first, chunk identity is second. RES records leave both zeroed.
        if asset.kind == 1 { out.extend_from_slice(&asset.id); } else { out.extend_from_slice(&[0; 16]); }
        if asset.kind == 3 { out.extend_from_slice(&asset.id); } else { out.extend_from_slice(&[0; 16]); }
        project_u32(&mut out, if asset.kind == 3 { asset.range_start } else { 0 });
        project_u32(&mut out, if asset.kind == 3 { asset.range_end } else { 0 });
        project_u32(&mut out, if asset.kind == 3 { asset.logical_offset } else { 0 });
        project_u32(&mut out, if asset.kind == 3 { u32::try_from(asset.logical_size)? } else { 0 });
        project_u32(&mut out, if asset.kind == 3 { asset.h32 } else { 0 });
        project_i32(&mut out, if asset.kind == 3 { asset.first_mip } else { -1 });
        for list in [&asset.bundles, &asset.superbundles, &asset.links] {
            project_u32(&mut out, u32::try_from(list.len())?);
            for value in list { project_string(&mut out, value)?; }
        }
        out.push(0);
        project_u64(&mut out, asset.data.len() as u64);
        out.extend_from_slice(&asset.data);
    }

    validate_fbproject(&out, assets.len())?;
    fs::write(path, out)?;
    Ok(())
}

fn outgoing_links(graph: &DependencyGraph, node_id: &str) -> Vec<String> {
    let mut links = BTreeSet::new();
    for edge in graph.edges.iter().filter(|edge| edge.from == node_id) {
        if let Some(target) = graph.nodes.iter().find(|node| node.id == edge.to) {
            links.insert(target.path.clone().unwrap_or_else(|| target.label.clone()));
        }
    }
    links.into_iter().collect()
}

fn graph_asset_to_project(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    graph: &DependencyGraph,
    node: &GraphNode,
    item_path: &str,
    donor_item: &str,
    routing: &BundleRouting,
    donor_superbundle: &str,
    resource_remaps: &BTreeMap<u64, u64>,
) -> Result<Option<ProjectAsset>, Box<dyn Error>> {
    let links = outgoing_links(graph, &node.id);
    let donor_bundle = routing.bundle_for(&node.id);
    match node.kind.as_str() {
        "ebx" => {
            let Some(path) = node.path.as_deref() else { return Ok(None) };
            let locations = source_index.by_name.get(&path.to_ascii_lowercase())
                .ok_or_else(|| format!("Source EBX disappeared from index: {path}"))?;
            let mut selected = None;
            for location in locations {
                let data = source.payload(location.entry.file, usize::try_from(location.entry.size)?)?;
                let document = ebx::read(&data)?;
                if node.file_guid.as_deref() == Some(guid_text(&document.file_guid).as_str()) {
                    selected = Some((location, data, document));
                    break;
                }
            }
            let (_location, data, document) = selected
                .ok_or_else(|| format!("Could not load source EBX {path} with the GUID recorded in its dependency graph"))?;

            // Keep the existing ReSkate bundle association when this path is
            // already present. Only genuinely new EBXs are placed beside the donor.
            // Dependencies already present anywhere in ReSkate can be reused.
            // They do not need to be re-added to the selected donor's superbundle.
            let existing_locations: Vec<_> = reskate_index.by_name
                .get(&path.to_ascii_lowercase())
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            if !path.eq_ignore_ascii_case(item_path) {
                for existing in &existing_locations {
                    let existing_data = reskate.payload(
                        existing.entry.file,
                        usize::try_from(existing.entry.size)?,
                    )?;
                    if existing_data == data {
                        return Ok(None);
                    }
                }
                // The same document (same file GUID) exists in ReSkate but its bytes differ from the source's.
                // Overriding a game document with a different build's version can break every cosmetic that
                // uses it (a newer type layout, for example), so ReSkate's copy is kept and the difference
                // is reported for review.
                for existing in &existing_locations {
                    let existing_data = reskate.payload(
                        existing.entry.file,
                        usize::try_from(existing.entry.size)?,
                    )?;
                    if ebx::read_file_guid(&existing_data).ok() == Some(document.file_guid) {
                        let note = format!(
                            "{path}: ReSkate's copy differs from the source's ({}); ReSkate's copy was kept",
                            describe_ebx_difference(&document, &existing_data),
                        );
                        println!("Kept ReSkate document: {note}");
                        KEPT_DIFFERENT.with(|list| list.borrow_mut().push(note));
                        return Ok(None);
                    }
                }
            }

            let references_texture = graph.edges.iter()
                .filter(|edge| edge.from == node.id)
                .filter_map(|edge| graph.nodes.iter().find(|target| target.id == edge.to))
                .any(|target| {
                    target.kind == "resource"
                        && target.resource_type.as_deref()
                            .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
                            == Some(TEXTURE)
                });
            let user_data = if path.eq_ignore_ascii_case(item_path) {
                format!("reskate-cosmetic-addition:v1|donor={donor_item}")
            } else if document.root_type == "AppearanceShaderExpressionPreset"
                || path.to_ascii_lowercase().ends_with("_ap") || references_texture {
                "reskate-cosmetic-addition:v1".to_owned()
            } else {
                String::new()
            };

            let mut bundles: Vec<String> = existing_locations.iter()
                .map(|location| location.entry.bundle.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if bundles.is_empty() {
                // A genuinely new EBX is placed beside the selected ReSkate donor.
                bundles.push(donor_bundle.to_owned());
            }
            Ok(Some(ProjectAsset {
                kind: 1,
                added: existing_locations.is_empty(),
                name: path.to_owned(),
                user_data,
                res_type: 0,
                res_rid: 0,
                res_meta: Vec::new(),
                id: document.file_guid,
                bundles,
                superbundles: Vec::new(),
                links,
                range_start: 0,
                range_end: 0,
                logical_offset: 0,
                logical_size: 0,
                h32: 0,
                first_mip: -1,
                data,
            }))
        }
        "resource" => {
            let rid_text = node.resource_id.as_deref().unwrap_or("").trim_start_matches("0x");
            let rid = u64::from_str_radix(rid_text, 16)?;
            let type_text = node.resource_type.as_deref().unwrap_or("").trim_start_matches("0x");
            let resource_type = u32::from_str_radix(type_text, 16)?;
            let locations = source_index.by_resource_id.get(&rid)
                .ok_or_else(|| format!("Source resource ID {rid:#x} disappeared from index"))?;
            let location = locations.iter().find(|row| row.entry.resource_type == Some(resource_type))
                .ok_or_else(|| format!("Source resource {rid:#x} has no matching type {resource_type:#x}"))?;
            if resource_remaps.contains_key(&rid) {
                // The source EBX references were redirected to the uniquely
                // resolved ReSkate resource by asset name and type.
                return Ok(None);
            }
            if resource_type == depot::RTYPE {
                // Packaged by attach_material_depots, only for carried MeshSets.
                return Ok(None);
            }
            let mut resource = source.resource(&location.entry.toc, &location.entry.bundle, rid)?;
            // DIAGNOSTIC (not a pipeline feature): DIAG_DONOR_MESH=<ReSkate MeshSet name> rewrites a carried MeshSet's
            // section material keys to that donor mesh's keys (same LOD and section layout required), to tell a
            // problem with the source mesh's shader state from every other cause of a wrong-looking cosmetic.
            if resource_type == MESHSET {
                if let Ok(donor_name) = env::var("DIAG_DONOR_MESH") {
                    let donor = reskate_index.by_resource_id.values().flatten()
                        .find(|row| row.entry.resource_type == Some(MESHSET)
                            && row.entry.name.eq_ignore_ascii_case(&donor_name))
                        .ok_or("DIAG_DONOR_MESH: donor MeshSet not found in ReSkate")?;
                    let donor_rid = donor.entry.resource_id.ok_or("DIAG_DONOR_MESH: donor has no resource id")?;
                    let donor_res = reskate.resource(&donor.entry.toc, &donor.entry.bundle, donor_rid)?;
                    let donor_mesh = meshset::read_resource(&donor_res.bytes, &donor_res.meta)?;
                    let mut mesh = meshset::read_resource(&resource.bytes, &resource.meta)?;
                    if mesh.lods.len() != donor_mesh.lods.len() {
                        return Err("DIAG_DONOR_MESH: LOD counts differ".into());
                    }
                    for (lod, donor_lod) in mesh.lods.iter_mut().zip(&donor_mesh.lods) {
                        if lod.sections.len() != donor_lod.sections.len() {
                            return Err("DIAG_DONOR_MESH: section counts differ".into());
                        }
                        for (section, donor_section) in lod.sections.iter_mut().zip(&donor_lod.sections) {
                            section.key = donor_section.key;
                        }
                    }
                    let (bytes, meta) = meshset::write(&mesh)?;
                    resource.bytes = bytes;
                    resource.meta = meta;
                    println!("DIAGNOSTIC: MeshSet {} now uses the material keys of {donor_name}", resource.name);
                }
            }
            if resource_type == TEXTURE {
                // The first two header words are offsets into the chunk as the source build compressed it, for
                // streaming single mips. The mod's chunk is recompressed when it is built, so they no longer point at
                // a block boundary; ReSkate Studio writes 0 for both in every texture it adds (Observed in a Studio
                // project), and so do we.
                let mut header = texture::read(&resource.bytes)?;
                if header.mip_block_offsets != [0, 0] {
                    header.mip_block_offsets = [0, 0];
                    resource.bytes = texture::write(&header)?;
                }
            }
            let user_data = if resource_type == TEXTURE {
                "reskate-cosmetic-texture:v1".to_owned()
            } else {
                String::new()
            };
            Ok(Some(ProjectAsset {
                kind: 2,
                added: true,
                name: resource.name,
                user_data,
                res_type: resource.rtype,
                res_rid: rid,
                res_meta: resource.meta.to_vec(),
                id: [0; 16],
                bundles: vec![donor_bundle.to_owned()],
                superbundles: Vec::new(),
                links,
                range_start: 0,
                range_end: 0,
                logical_offset: 0,
                logical_size: 0,
                h32: 0,
                first_mip: -1,
                data: resource.bytes,
            }))
        }
        "chunk" => {
            let resource_parents: Vec<&GraphNode> = graph.edges.iter()
                .filter(|edge| edge.to == node.id)
                .filter_map(|edge| graph.nodes.iter().find(|parent| parent.id == edge.from))
                .filter(|parent| parent.kind == "resource")
                .collect();
            if !resource_parents.is_empty() && resource_parents.iter().all(|parent| {
                parent.resource_id.as_deref()
                    .and_then(|value| u64::from_str_radix(value.trim_start_matches("0x"), 16).ok())
                    .is_some_and(|resource_id| resource_remaps.contains_key(&resource_id))
            }) {
                // Every source resource that owns this chunk was replaced by a
                // ReSkate resource. Its original chunk is no longer a dependency.
                return Ok(None);
            }
            let guid = node.chunk_guid.as_deref().ok_or("Chunk graph node has no GUID")?;
            let raw_key = node.locations.first().map(|location| location.asset_path.to_ascii_lowercase())
                .ok_or_else(|| format!("Chunk {guid} has no source location"))?;
            let locations = source_index.by_chunk_guid.get(&raw_key)
                .ok_or_else(|| format!("Source chunk {guid} disappeared from index"))?;
            // Prefer the real bundle-manifest entry. The synthetic __toc_chunk__
            // entry only exists to make TOC-only chunks discoverable; when a chunk
            // also has a normal bundle entry, using the synthetic entry loses its
            // manifest logical offset, logical size, and first-mip metadata.
            let is_texture_chunk = graph.edges.iter()
                .filter(|edge| edge.to == node.id)
                .filter_map(|edge| graph.nodes.iter().find(|parent| parent.id == edge.from))
                .any(|parent| {
                    parent.kind == "resource"
                        && parent.resource_type.as_deref()
                            .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
                            == Some(TEXTURE)
                });
            // A streamed texture's bundle manifest may hold only a tail of its chunk (logical
            // offset > 0, first mip > 0). Studio's compile-mod refuses such a texture
            // ("Texture resident mip range is truncated") and the costume writers add whole
            // chunks, so a texture chunk is taken whole from the TOC chunk table when that
            // holds more than the manifest row.
            let manifest_row = locations.iter().find(|row| row.entry.index != usize::MAX);
            let whole_row = locations.iter().find(|row| row.entry.index == usize::MAX);
            let location = match (is_texture_chunk, manifest_row, whole_row) {
                (true, Some(manifest), Some(whole)) if whole.entry.size > manifest.entry.size => whole,
                _ => manifest_row.or(whole_row)
                    .ok_or_else(|| format!("Source chunk {guid} has no location"))?,
            };
            let data = source.payload(location.entry.file, usize::try_from(location.entry.size)?)?;
            // Chunk GUIDs are global. An identical chunk in any ReSkate TOC
            // already satisfies this dependency; do not duplicate it into the donor bundle.
            let existing_locations: Vec<_> = reskate_index.by_chunk_guid
                .get(&raw_key)
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            for existing in &existing_locations {
                let existing_data = reskate.payload(
                    existing.entry.file,
                    usize::try_from(existing.entry.size)?,
                )?;
                if existing_data == data {
                    return Ok(None);
                }
            }
            let is_mesh_chunk = graph.edges.iter().any(|edge| edge.to == node.id && edge.kind == "MeshGeometryChunk");
            let user_data = if is_mesh_chunk {
                "reskate-cosmetic-mesh-chunk:v1".to_owned()
            } else if is_texture_chunk {
                "reskate-cosmetic-texture:v1".to_owned()
            } else {
                String::new()
            };
            let (logical_offset, logical_size, first_mip) = if location.entry.index == usize::MAX {
                (0, u64::try_from(data.len())?, -1)
            } else {
                let bundle = source.bundle(&location.entry.toc, &location.entry.bundle)?;
                let manifest_chunk = bundle.manifest.chunks.get(location.entry.index)
                    .ok_or("Chunk manifest index is invalid")?;
                let chunk_meta = bundle.manifest.chunk_meta().unwrap_or_default();
                let first_mip = chunk_meta.get(location.entry.index).and_then(|meta| match &meta.meta {
                    ChunkMetaBody::FirstMip(mip) => Some(*mip),
                    _ => None,
                }).unwrap_or(-1);
                (manifest_chunk.loff, u64::from(manifest_chunk.lsize), first_mip)
            };
            // Studio resolves a new chunk's H32 against the EBX/RES asset
            // that owns it, then carries that asset's bundle associations
            // onto the chunk. Keep the resource path hash in the project.
            let h32 = resource_parents.iter()
                .find_map(|parent| parent.path.as_deref())
                .map(project_asset_name_hash)
                .unwrap_or(0);

            let id_bytes = raw_key.as_bytes();
            if id_bytes.len() != 32 { return Err(format!("Chunk GUID has invalid manifest form: {raw_key}").into()); }
            let mut id = [0u8; 16];
            for (i, byte) in id.iter_mut().enumerate() {
                *byte = u8::from_str_radix(std::str::from_utf8(&id_bytes[i * 2..i * 2 + 2])?, 16)?;
            }
            let mut bundles: Vec<String> = existing_locations.iter()
                .filter(|row| row.entry.bundle != "__toc_chunk__")
                .map(|row| row.entry.bundle.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            // A thumbnail (item-group) chunk carries no common bundle, as in Studio's own builds; presets' and
            // meshes' chunks join the bundle of the group they belong to.
            if bundles.is_empty() && routing.role_of(&node.id) != BundleRole::Item {
                bundles.push(donor_bundle.to_owned());
            }
            // Even when a chunk GUID exists elsewhere, make it available to
            // the selected donor's superbundle for this newly registered item.
            let mut superbundles: BTreeSet<String> = existing_locations.iter()
                .filter(|row| row.entry.bundle != "__toc_chunk__")
                .map(|row| row.entry.toc.to_ascii_lowercase().trim_end_matches(".toc").to_owned())
                .collect();
            superbundles.insert(donor_superbundle.to_owned());
            Ok(Some(ProjectAsset {
                kind: 3,
                added: existing_locations.is_empty(),
                name: guid.to_owned(),
                user_data,
                res_type: 0,
                res_rid: 0,
                res_meta: Vec::new(),
                id,
                bundles,
                superbundles: superbundles.into_iter().collect(),
                links,
                range_start: 0,
                range_end: 0,
                logical_offset,
                logical_size,
                h32,
                first_mip,
                data,
            }))
        }
        _ => Ok(None),
    }
}


#[derive(Clone)]
struct BundleRefRow {
    hash: u64,
    bundle: u32,
    token: u32,
}

struct BundleRefTableView {
    pool: usize,
    bundles: usize,
    payload: usize,
    bundle_bytes: Vec<u8>,
    bundle_names: Vec<String>,
    rows: Vec<BundleRefRow>,
    presets: BTreeMap<String, u32>,
}

fn table_u32(data: &[u8], at: usize) -> Result<u32, Box<dyn Error>> {
    let bytes: [u8; 4] = data.get(at..at + 4).ok_or("Truncated bundle-reference table")?.try_into()?;
    Ok(u32::from_le_bytes(bytes))
}

fn table_u64(data: &[u8], at: usize) -> Result<u64, Box<dyn Error>> {
    let bytes: [u8; 8] = data.get(at..at + 8).ok_or("Truncated bundle-reference table")?.try_into()?;
    Ok(u64::from_le_bytes(bytes))
}

fn table_put_u32(data: &mut [u8], at: usize, value: u32) -> Result<(), Box<dyn Error>> {
    data.get_mut(at..at + 4).ok_or("Bundle-reference write is out of bounds")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn table_put_u64(data: &mut [u8], at: usize, value: u64) -> Result<(), Box<dyn Error>> {
    data.get_mut(at..at + 8).ok_or("Bundle-reference write is out of bounds")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn bundle_ref_text(
    data: &[u8],
    pool: usize,
    bundles: usize,
    token: u32,
    depth: usize,
) -> Result<String, Box<dyn Error>> {
    if token == u32::MAX { return Err("Bundle-reference row has an empty path token".into()); }
    if depth > 128 { return Err("Bundle-reference path token is cyclic or too deep".into()); }
    let offset = usize::try_from(token & 0x7f_ffff)?;
    let at = pool.checked_add(offset).ok_or("Bundle-reference path offset overflow")?;
    let length = usize::try_from(token >> 24)?;
    if length == 0 || at > bundles || bundles - at < 8 {
        return Err("Bundle-reference path descriptor is out of bounds".into());
    }
    let parent = table_u32(data, at)?;
    let fragment = if token & 0x80_0000 != 0 {
        at + 4
    } else {
        pool.checked_add(usize::try_from(table_u32(data, at + 4)?)?)
            .ok_or("Bundle-reference path fragment offset overflow")?
    };
    if fragment < pool || fragment > bundles || bundles - fragment < length {
        return Err("Bundle-reference path fragment is out of bounds".into());
    }
    let mut result = if parent == u32::MAX {
        String::new()
    } else {
        bundle_ref_text(data, pool, bundles, parent, depth + 1)?
    };
    let fragment = std::str::from_utf8(&data[fragment..fragment + length])?;
    if !fragment.bytes().all(|byte| (32..=126).contains(&byte)) {
        return Err("Bundle-reference path contains non-printable bytes".into());
    }
    result.push_str(fragment);
    Ok(result)
}

fn parse_bundle_ref_table(data: &[u8], meta: &[u8]) -> Result<BundleRefTableView, Box<dyn Error>> {
    if data.len() < 0x100 || data.len() > 8 * 1024 * 1024 || meta.len() != 16 {
        return Err("Not a supported bundle-reference table resource.".into());
    }
    let payload = data.len() - 20;
    if usize::try_from(table_u32(meta, 0)?)? != payload
        || table_u32(meta, 4)? != 20
        || table_u64(meta, 8)? != 0 {
        return Err("Bundle-reference table resource metadata does not match its payload.".into());
    }
    for index in 0..5 {
        if table_u32(data, payload + index * 4)? != u32::try_from(index * 8)? {
            return Err("Bundle-reference table relocation trailer is not supported.".into());
        }
    }
    let pool = usize::try_from(table_u64(data, 16)?)?;
    let lookups = usize::try_from(table_u64(data, 8)?)?;
    let bundles = usize::try_from(table_u64(data, 24)?)?;
    let count = table_u32(data, 72)?;
    let bundle_count = table_u32(data, 76)?;
    let expected_lookups = bundles.checked_add(usize::try_from(bundle_count)?.saturating_mul(8));
    let expected_payload = lookups.checked_add(usize::try_from(count)?.saturating_mul(16));
    let relocation_version = table_u32(data, 92)?;
    let invalid = pool != 128 || bundles <= pool || lookups <= bundles
        || relocation_version != 1 || count > 200_000 || bundle_count < 2 || bundle_count > 100_000
        || expected_lookups != Some(lookups) || expected_payload != Some(payload);
    if invalid {
        return Err(format!(
            "Bundle-reference table layout or counts differ from the supported format: data_len={}, payload={payload}, pool={pool}, bundles={bundles}, lookups={lookups}, preset_count={count}, bundle_count={bundle_count}, expected_lookups={expected_lookups:?}, expected_payload={expected_payload:?}, relocation_version={relocation_version}.",
            data.len()
        ).into());
    }

    let mut bundle_names = Vec::with_capacity(usize::try_from(bundle_count)?);
    for index in 0..usize::try_from(bundle_count)? {
        let at = bundles + index * 8;
        let token = table_u32(data, at)?;
        let reserved = table_u32(data, at + 4)?;

        // Skate's BundleRefTable starts its bundle array with a null entry.
        // Both DWORDs are 0xFFFFFFFF, and lookup rows never reference index 0.
        // Keep the empty slot so all subsequent bundle indices remain aligned.
        if index == 0 && token == u32::MAX && reserved == u32::MAX {
            bundle_names.push(String::new());
            continue;
        }
        if token == u32::MAX {
            return Err(format!(
                "Bundle-reference table has an unexpected empty bundle token at index {index}."
            ).into());
        }

        let name = bundle_ref_text(data, pool, bundles, token, 0)?;
        if name.is_empty() {
            return Err(format!("Bundle-reference table contains an empty bundle name at index {index}.").into());
        }
        bundle_names.push(name);
    }

    let mut rows = Vec::with_capacity(usize::try_from(count)?);
    let mut presets = BTreeMap::new();
    let mut previous_hash = None;
    for index in 0..usize::try_from(count)? {
        let at = lookups + index * 16;
        let row = BundleRefRow {
            hash: table_u64(data, at)?,
            bundle: table_u32(data, at + 8)?,
            token: table_u32(data, at + 12)?,
        };
        if previous_hash.is_some_and(|previous| previous >= row.hash) || row.bundle >= bundle_count {
            return Err("Bundle-reference lookup rows are unsorted or refer to an invalid bundle.".into());
        }
        previous_hash = Some(row.hash);
        let path = bundle_ref_text(data, pool, bundles, row.token, 0)?;
        presets.entry(path).or_insert(row.bundle);
        rows.push(row);
    }

    Ok(BundleRefTableView {
        pool,
        bundles,
        payload,
        bundle_bytes: data[bundles..lookups].to_vec(),
        bundle_names,
        rows,
        presets,
    })
}

fn bundle_ref_hash(value: &str) -> u64 {
    value.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        let byte = if byte.is_ascii_uppercase() { byte + 32 } else { byte };
        hash.wrapping_mul(0x100000001b3) ^ u64::from(byte)
    })
}

fn normalize_bundle_name(value: &str) -> String {
    value.replace('\\', "/").trim_matches('/').to_ascii_lowercase()
}

fn append_bundle_ref_path(
    pool: &mut Vec<u8>,
    base_pool: usize,
    base_bundles: usize,
    path: &str,
) -> Result<u32, Box<dyn Error>> {
    let length = path.len();
    if length == 0 || length > 255 {
        return Err(format!("Bundle-reference path cannot be represented: {path}").into());
    }
    let offset = base_bundles + pool.len() - base_pool;
    if offset > 0x7f_ffff {
        return Err("Bundle-reference path pool is full.".into());
    }
    let token = u32::try_from(offset)? | 0x80_0000 | (u32::try_from(length)? << 24);
    let growth = (4 + length + 15) & !15;
    let descriptor_at = pool.len();
    pool.resize(descriptor_at + growth, 0);
    table_put_u32(pool, descriptor_at, u32::MAX)?;
    pool[descriptor_at + 4..descriptor_at + 4 + length].copy_from_slice(path.as_bytes());
    Ok(token)
}

fn merge_bundle_ref_table(
    base_data: &[u8],
    base_meta: &[u8],
    source_data: &[u8],
    source_meta: &[u8],
    required_presets: &[(String, String, bool)],
    allow_reassign_existing: bool,
) -> Result<(Vec<u8>, Vec<u8>, usize), Box<dyn Error>> {
    let base = parse_bundle_ref_table(base_data, base_meta)?;
    let source = parse_bundle_ref_table(source_data, source_meta)?;

    // Project entries and their new chunks are placed in the selected ReSkate
    // donor's bundle/superbundle. Register the copied source presets against that
    // same known bundle rather than carrying source-game bundle names into ReSkate.
    let mut target_bundle_indices = BTreeMap::new();
    for (index, name) in base.bundle_names.iter().enumerate() {
        if name.is_empty() { continue; }
        let key = normalize_bundle_name(name);
        if let Some(previous) = target_bundle_indices.insert(key.clone(), index as u32) {
            return Err(format!(
                "Bundle-reference table has ambiguous bundle name {name} at indices {previous} and {index}."
            ).into());
        }
    }

    let mut bundle_names = base.bundle_names.clone();
    let mut bundle_bytes = base.bundle_bytes.clone();
    let mut bundle_count = u32::try_from(bundle_names.len())?;
    let mut rows = base.rows.clone();
    let mut hashes: BTreeSet<u64> = rows.iter().map(|row| row.hash).collect();
    let mut pool = Vec::new();
    let mut changed = 0usize;
    let mut unique_required = BTreeSet::new();
    let mut expected_assignments = BTreeMap::new();

    // Every registration goes to a bundle ReSkate's table already names: Studio never adds bundle names. Only the
    // table-copy path (no ReSkate table) may create one.
    // The table names an on-demand bundle by its content path: the bundle
    // `win32/<path>_cas_main_bundlereftable` is `<path>` there (observed in ReSkate's table and in
    // Studio-built mods).
    fn table_bundle_name(bundle: &str) -> String {
        let name = bundle.replace(char::from(92u8), "/");
        let name = name.strip_prefix("win32/").unwrap_or(&name);
        name.strip_suffix("_cas_main_bundlereftable").unwrap_or(name).to_owned()
    }
    let mut target_for = |name: &str, bundle_names: &mut Vec<String>, bundle_bytes: &mut Vec<u8>, pool: &mut Vec<u8>, bundle_count: &mut u32| -> Result<u32, Box<dyn Error>> {
        let key = normalize_bundle_name(name);
        if key.is_empty() {
            return Err("A bundle-reference registration names an empty bundle.".into());
        }
        if let Some(index) = target_bundle_indices.get(&key) {
            return Ok(*index);
        }
        let short = normalize_bundle_name(&table_bundle_name(name));
        if let Some(index) = target_bundle_indices.get(&short) {
            return Ok(*index);
        }
        if !allow_reassign_existing {
            return Err(format!(
                "Bundle {name} is not in ReSkate's bundle-reference table; Studio registers cosmetics only in bundles the table already names."
            ).into());
        }
        let token = append_bundle_ref_path(pool, base.pool, base.bundles, name)?;
        bundle_bytes.extend_from_slice(&token.to_le_bytes());
        bundle_bytes.extend_from_slice(&0u32.to_le_bytes());
        let index = *bundle_count;
        *bundle_count = bundle_count.checked_add(1).ok_or("Bundle-reference bundle count overflow")?;
        bundle_names.push(name.to_owned());
        target_bundle_indices.insert(key, index);
        Ok(index)
    };

    for (path, target_bundle_name, require_source) in required_presets {
        if !unique_required.insert(path.clone()) { continue; }
        let target_bundle = target_for(target_bundle_name, &mut bundle_names, &mut bundle_bytes, &mut pool, &mut bundle_count)?;

        // The source table proves that this is a registered appearance preset. A mesh path is registered by the
        // item's AssetName alone, so the source table need not hold it.
        if *require_source {
            let source_index = *source.presets.get(path)
                .ok_or_else(|| format!("Source BundleRefTableResource has no registration for appearance preset {path}"))?;
            let source_bundle_name = source.bundle_names.get(source_index as usize)
                .ok_or_else(|| format!("Source preset {path} refers to invalid bundle index {source_index}."))?;
            if source_bundle_name.is_empty() {
                return Err(format!("Source preset {path} is assigned to the null bundle.").into());
            }
        }
        if let Some(existing_bundle) = base.presets.get(path).copied() {
            if !allow_reassign_existing {
                // A preset already registered in ReSkate remains assigned to its
                // installed bundle. The selected donor bundle is only the fallback
                // for genuinely new registrations in this backport.
                expected_assignments.insert(path.clone(), existing_bundle);
                continue;
            }
            if existing_bundle == target_bundle {
                expected_assignments.insert(path.clone(), target_bundle);
                continue;
            }

            // This branch is used only when ReSkate has no table and the source
            // table is being adopted as the new base. Move the incoming cosmetic's
            // full-path and leaf-hash rows together, without changing other rows.
            let mut updated = 0usize;
            for row in &mut rows {
                if bundle_ref_text(base_data, base.pool, base.bundles, row.token, 0)?.eq(path) {
                    row.bundle = target_bundle;
                    updated += 1;
                }
            }
            if updated == 0 {
                return Err(format!("BundleRefTable lists {path} but no lookup row could be remapped.").into());
            }
            expected_assignments.insert(path.clone(), target_bundle);
            changed += 1;
            continue;
        }

        expected_assignments.insert(path.clone(), target_bundle);
        let full_hash = bundle_ref_hash(path);
        if hashes.contains(&full_hash) {
            return Err(format!("BundleRefTable hash collision for appearance preset {path}.").into());
        }
        let leaf = path.rsplit('/').next().unwrap_or(path);
        let leaf_hash = bundle_ref_hash(leaf);
        let add_leaf = full_hash != leaf_hash && !hashes.contains(&leaf_hash);
        let token = append_bundle_ref_path(&mut pool, base.pool, base.bundles, path)?;
        rows.push(BundleRefRow { hash: full_hash, bundle: target_bundle, token });
        hashes.insert(full_hash);
        if add_leaf {
            rows.push(BundleRefRow { hash: leaf_hash, bundle: target_bundle, token });
            hashes.insert(leaf_hash);
        }
        changed += 1;
    }

    if changed == 0 && bundle_count == u32::try_from(base.bundle_names.len())? {
        return Ok((base_data.to_vec(), base_meta.to_vec(), 0));
    }
    rows.sort_by_key(|row| row.hash);
    let new_bundles = base.bundles + pool.len();
    let new_lookups = new_bundles + bundle_bytes.len();
    let new_payload = new_lookups + rows.len() * 16;
    let mut output = vec![0u8; new_payload + 20];
    output[..base.bundles].copy_from_slice(&base_data[..base.bundles]);
    output[base.bundles..new_bundles].copy_from_slice(&pool);
    output[new_bundles..new_lookups].copy_from_slice(&bundle_bytes);
    for (index, row) in rows.iter().enumerate() {
        let at = new_lookups + index * 16;
        table_put_u64(&mut output, at, row.hash)?;
        table_put_u32(&mut output, at + 8, row.bundle)?;
        table_put_u32(&mut output, at + 12, row.token)?;
    }
    output[new_payload..].copy_from_slice(&base_data[base.payload..]);
    table_put_u64(&mut output, 8, u64::try_from(new_lookups)?)?;
    table_put_u64(&mut output, 24, u64::try_from(new_bundles)?)?;
    table_put_u32(&mut output, 72, u32::try_from(rows.len())?)?;
    table_put_u32(&mut output, 76, bundle_count)?;
    if output.len() > 8 * 1024 * 1024 || rows.len() > 200_000 || bundle_count > 100_000 {
        return Err("BundleRefTable exceeds the supported size or count limits.".into());
    }
    let mut output_meta = base_meta.to_vec();
    table_put_u32(&mut output_meta, 0, u32::try_from(new_payload)?)?;
    let verified = parse_bundle_ref_table(&output, &output_meta)?;
    for (path, expected) in &expected_assignments {
        if verified.presets.get(path) != Some(expected) {
            return Err(format!("BundleRefTable has an incorrect bundle assignment for preset {path}.").into());
        }
    }
    // With a ReSkate table, every registration unrelated to this backport must
    // retain its original assignment. On the table-copy path, the selected
    // cosmetic's source registrations are the only allowed reassignment.
    for (path, original_bundle) in &base.presets {
        if allow_reassign_existing && expected_assignments.contains_key(path) {
            continue;
        }
        if verified.presets.get(path) != Some(original_bundle) {
            return Err(format!("BundleRefTable changed existing registration {path}.").into());
        }
    }
    Ok((output, output_meta, changed))
}
fn find_bundle_ref_table_resource_optional(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
) -> Result<Option<(LocatedAsset, Vec<u8>, [u8; 16])>, Box<dyn Error>> {
    const TABLE_NAME: &str = "characters/customization/configs/cas_main_bundlereftable";
    const TABLE_TYPE: u32 = 0x428e_c9d4;
    let mut candidates = BTreeMap::new();
    for locations in index.by_resource_id.values() {
        for location in locations {
            if location.entry.resource_type == Some(TABLE_TYPE)
                && location.entry.name.eq_ignore_ascii_case(TABLE_NAME) {
                candidates.entry(location.entry.resource_id.unwrap_or_default())
                    .or_insert_with(|| location.clone());
            }
        }
    }
    match candidates.len() {
        0 => Ok(None),
        1 => {
            let (rid, location) = candidates.into_iter().next().unwrap();
            let resource = source.resource(&location.entry.toc, &location.entry.bundle, rid)?;
            Ok(Some((location, resource.bytes, resource.meta)))
        }
        count => Err(format!(
            "Expected at most one {TABLE_NAME} BundleRefTableResource, found {count} distinct resource IDs."
        ).into()),
    }
}

fn find_bundle_ref_table_resource(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
) -> Result<(LocatedAsset, Vec<u8>, [u8; 16]), Box<dyn Error>> {
    find_bundle_ref_table_resource_optional(source, index)?
        .ok_or_else(|| "BundleRefTableResource is missing from this installation.".into())
}


fn write_bundle_ref_table_inspection(
    label: &str,
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    output_dir: &Path,
) -> Result<(), Box<dyn Error>> {
    let (location, data, meta) = find_bundle_ref_table_resource(source, index)?;
    let stem = format!("{label}_cas_main_bundlereftable");
    fs::write(output_dir.join(format!("{stem}.res")), &data)?;
    fs::write(output_dir.join(format!("{stem}.meta")), &meta)?;

    let mut report = String::new();
    let _ = writeln!(report, "BundleRefTable inspection: {label}");
    let _ = writeln!(report, "================================");
    let _ = writeln!(report, "Resource name: {}", location.entry.name);
    let _ = writeln!(report, "Resource ID: {:#018x}", location.entry.resource_id.unwrap_or_default());
    let _ = writeln!(report, "Resource type: {:#010x}", location.entry.resource_type.unwrap_or_default());
    let _ = writeln!(report, "TOC: {}", location.entry.toc);
    let _ = writeln!(report, "Bundle: {}", location.entry.bundle);
    let _ = writeln!(report, "Data bytes: {}", data.len());
    let _ = writeln!(report, "Meta bytes: {}", meta.len());
    let _ = writeln!(report, "\nMetadata (16 bytes):");
    for (offset, chunk) in meta.chunks(4).enumerate() {
        let _ = writeln!(report, "  +{:#04x}: {}", offset * 4, chunk.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "));
    }

    let _ = writeln!(report, "\nHeader DWORD/QWORD values (raw, little-endian):");
    for offset in (0..128usize).step_by(4) {
        if offset + 4 > data.len() { break; }
        let value = table_u32(&data, offset)?;
        if offset % 8 == 0 && offset + 8 <= data.len() {
            let wide = table_u64(&data, offset)?;
            let _ = writeln!(report, "  +{offset:#04x}: u32={value:#010x}  u64={wide:#018x}");
        } else {
            let _ = writeln!(report, "  +{offset:#04x}: u32={value:#010x}");
        }
    }

    let payload = data.len().saturating_sub(20);
    let pool = usize::try_from(table_u64(&data, 16).unwrap_or(u64::MAX)).ok();
    let lookups = usize::try_from(table_u64(&data, 8).unwrap_or(u64::MAX)).ok();
    let bundles = usize::try_from(table_u64(&data, 24).unwrap_or(u64::MAX)).ok();
    let count = table_u32(&data, 72).unwrap_or(u32::MAX);
    let bundle_count = table_u32(&data, 76).unwrap_or(u32::MAX);
    let _ = writeln!(report, "\nCandidate section values:");
    let _ = writeln!(report, "  payload_end={payload:#x}");
    let _ = writeln!(report, "  pool={}", pool.map_or_else(|| "<invalid>".to_owned(), |v| format!("{v:#x}")));
    let _ = writeln!(report, "  bundles={}", bundles.map_or_else(|| "<invalid>".to_owned(), |v| format!("{v:#x}")));
    let _ = writeln!(report, "  lookups={}", lookups.map_or_else(|| "<invalid>".to_owned(), |v| format!("{v:#x}")));
    let _ = writeln!(report, "  bundle_count={bundle_count}");
    let _ = writeln!(report, "  lookup_count={count}");

    if let (Some(start), Some(end)) = (bundles, lookups) {
        if start <= end && end <= payload {
            let _ = writeln!(report, "\nRaw bundle section entries (8-byte rows):");
            for (index, at) in (start..end).step_by(8).enumerate() {
                if at + 8 > end { break; }
                let first = table_u32(&data, at)?;
                let second = table_u32(&data, at + 4)?;
                let raw = &data[at..at + 8];
                let decoded = pool.and_then(|pool_start| bundle_ref_text(&data, pool_start, start, first, 0).ok());
                let _ = writeln!(report, "  [{index:05}] @{at:#08x} raw={} dword0={first:#010x} dword1={second:#010x} token0_path={}",
                    raw.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
                    decoded.as_deref().unwrap_or("<not decoded>"));
            }
        } else {
            let _ = writeln!(report, "\nBundle section bounds invalid; raw section not iterated.");
        }
    }

    if let (Some(start), Some(end), Some(pool_start)) = (lookups, bundles, pool) {
        if start <= payload && count <= 200_000 && start.checked_add(count as usize * 16) == Some(payload) {
            let _ = writeln!(report, "\nLookup rows (16-byte rows):");
            for index in 0..count as usize {
                let at = start + index * 16;
                let hash = table_u64(&data, at)?;
                let bundle = table_u32(&data, at + 8)?;
                let token = table_u32(&data, at + 12)?;
                let decoded = bundle_ref_text(&data, pool_start, end, token, 0)
                    .unwrap_or_else(|error| format!("<decode error: {error}>"));
                let _ = writeln!(report, "  [{index:05}] @{at:#08x} hash={hash:#018x} bundle={bundle} token={token:#010x} path={decoded}");
            }
        } else {
            let _ = writeln!(report, "\nLookup row bounds/count do not match the candidate layout; lookup rows not iterated.");
        }
    }

    let _ = writeln!(report, "\nRelocation trailer (last 20 bytes):");
    if data.len() >= 20 {
        for index in 0..5 {
            let at = data.len() - 20 + index * 4;
            let _ = writeln!(report, "  +{at:#x}: {:#010x}", table_u32(&data, at)?);
        }
    }
    fs::write(output_dir.join(format!("{stem}.txt")), report)?;
    println!("Wrote {stem}.res, {stem}.meta, and {stem}.txt");
    Ok(())
}


fn guid_byte_orders(text: &str) -> Result<([u8; 16], [u8; 16]), Box<dyn Error>> {
    let compact = text.replace('-', "");
    if compact.len() != 32 { return Err("GUID must contain 32 hexadecimal digits.".into()); }
    let mut canonical = [0u8; 16];
    for (index, byte) in canonical.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&compact[index * 2..index * 2 + 2], 16)?;
    }
    let mut reversed_fields = canonical;
    reversed_fields[..4].reverse();
    reversed_fields[4..6].reverse();
    reversed_fields[6..8].reverse();
    Ok((canonical, reversed_fields))
}

fn find_byte_sequence(data: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > data.len() { return Vec::new(); }
    data.windows(needle.len()).enumerate()
        .filter_map(|(offset, window)| (window == needle).then_some(offset))
        .collect()
}

fn trace_guid_in_installation(
    label: &str,
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    guid: &[u8; 16],
    report: &mut String,
) -> Result<(), Box<dyn Error>> {
    let text_guid = guid_text(guid);
    let _ = writeln!(report, "\n[{label} installation]");
    let mut found = false;

    let mut guid_candidates = vec![*guid];
    let mut alternate = *guid;
    alternate[..4].reverse();
    alternate[4..6].reverse();
    alternate[6..8].reverse();
    if alternate != *guid { guid_candidates.push(alternate); }

    for candidate in &guid_candidates {
        if let Some(path) = index.guid_names.get(candidate) {
            let _ = writeln!(report, "EBX file GUID resolves to asset: {path} (bytes {})", hex(candidate));
            found = true;
        }

        let chunk_key = hex(candidate).to_ascii_lowercase();
        if let Some(locations) = index.by_chunk_guid.get(&chunk_key) {
            let _ = writeln!(report, "Chunk GUID found in {} manifest/TOC location(s), bytes {}:", locations.len(), chunk_key);
            for location in locations {
                let _ = writeln!(report, "  TOC={} Bundle={} Name={} EntryIndex={}",
                    location.entry.toc, location.entry.bundle, location.entry.name, location.entry.index);
            }
            found = true;
        }
    }

    let hash_candidates = [
        ("LE[0..4]", u32::from_le_bytes(guid[0..4].try_into()?)),
        ("LE[4..8]", u32::from_le_bytes(guid[4..8].try_into()?)),
        ("LE[8..12]", u32::from_le_bytes(guid[8..12].try_into()?)),
        ("LE[12..16]", u32::from_le_bytes(guid[12..16].try_into()?)),
        ("BE[0..4]", u32::from_be_bytes(guid[0..4].try_into()?)),
        ("BE[4..8]", u32::from_be_bytes(guid[4..8].try_into()?)),
        ("BE[8..12]", u32::from_be_bytes(guid[8..12].try_into()?)),
        ("BE[12..16]", u32::from_be_bytes(guid[12..16].try_into()?)),
    ];
    let _ = writeln!(report, "32-bit interpretations: {}", hash_candidates.iter()
        .map(|(label, value)| format!("{label}={value:#010x}"))
        .collect::<Vec<_>>().join(", "));

    let bundles: BTreeSet<String> = index.by_name.values().flatten()
        .chain(index.by_resource_id.values().flatten())
        .chain(index.by_chunk_guid.values().flatten())
        .map(|location| location.entry.bundle.clone())
        .collect();
    let matching_bundles: Vec<_> = bundles.iter()
        .filter_map(|bundle| {
            let hash = bundle_hash(bundle);
            hash_candidates.iter()
                .find(|(_, candidate)| *candidate == hash)
                .map(|(label, _)| (bundle, hash, *label))
        }).collect();
    if matching_bundles.is_empty() {
        let _ = writeln!(report, "No indexed bundle name hashes to any 64-bit half of this GUID.");
    } else {
        for (bundle, hash, label) in matching_bundles {
            let _ = writeln!(report, "BUNDLE HASH MATCH: {bundle} -> {hash:#010x} ({label})");
            found = true;
        }
    }

    if !found {
        let _ = writeln!(report, "No match in EBX file GUID names, chunk GUID index, or bundle-name hashes.");
    }
    let _ = writeln!(report, "Target GUID: {text_guid}");
    let _ = writeln!(report, "Indexed EBX documents: {}", index.indexed_documents);
    let _ = writeln!(report, "Unreadable EBX documents: {}", index.unreadable_documents);
    let _ = source;
    Ok(())
}

fn run_trace_guid(args: Vec<std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    if args.len() != 6 {
        return Err("Usage: reskate-backporter trace-guid <source Data folder> <ReSkate Data folder> <oo2core_9_win64.dll> <output folder> <GUID> <generated .fbproject>".into());
    }
    let (source_root, source_cached) = resolve_index_input(PathBuf::from(&args[0]))?;
    let (reskate_root, reskate_cached) = resolve_index_input(PathBuf::from(&args[1]))?;
    let oodle_path = PathBuf::from(&args[2]);
    let output_dir = PathBuf::from(&args[3]);
    let guid_input = args[4].to_string_lossy().into_owned();
    let project_path = PathBuf::from(&args[5]);
    fs::create_dir_all(&output_dir)?;

    let (canonical, alternate) = guid_byte_orders(&guid_input)?;
    let mut report = String::new();
    let _ = writeln!(report, "GUID trace: {guid_input}");
    let _ = writeln!(report, "Canonical bytes: {}", hex(&canonical));
    let _ = writeln!(report, "FB GUID field byte order: {}", hex(&alternate));

    let source_folder = Folder::open(&source_root)?;
    let reskate_folder = Folder::open(&reskate_root)?;
    let oodle = unsafe { Oodle::load(&oodle_path, Version::V9)? };
    let source = Source { folder: &source_folder, base: Some(&source_folder), oodle: Some(&oodle) };
    let reskate = Source { folder: &reskate_folder, base: Some(&reskate_folder), oodle: Some(&oodle) };

    let (source_index, _source_unread) = get_or_build_index(source_cached, &source, &source_folder, "source")?;
    let (reskate_index, _reskate_unread) = get_or_build_index(reskate_cached, &reskate, &reskate_folder, "ReSkate")?;

    trace_guid_in_installation("Source", &source, &source_index, &canonical, &mut report)?;
    trace_guid_in_installation("ReSkate", &reskate, &reskate_index, &canonical, &mut report)?;

    let project_data = fs::read(&project_path)?;
    let mut project_matches = find_byte_sequence(&project_data, &canonical);
    project_matches.extend(find_byte_sequence(&project_data, &alternate));
    project_matches.sort_unstable();
    project_matches.dedup();
    let _ = writeln!(report, "\n[Generated FBPROJECT]");
    let _ = writeln!(report, "Path: {}", project_path.display());
    let _ = writeln!(report, "Bytes: {}", project_data.len());
    if project_matches.is_empty() {
        let _ = writeln!(report, "GUID byte sequence does not occur in the project file.");
    } else {
        for offset in project_matches {
            let start = offset.saturating_sub(48);
            let end = (offset + 16 + 48).min(project_data.len());
            let _ = writeln!(report, "GUID bytes at file offset {offset:#x}; context [{start:#x}..{end:#x}]: {}",
                project_data[start..end].iter().map(|byte| format!("{byte:02x}")).collect::<Vec<_>>().join(" "));
        }
    }

    for filename in ["source_graph.json", "donor_graph.json", "source_graph.dot", "donor_graph.dot"] {
        let path = output_dir.join(filename);
        if !path.exists() { continue; }
        let contents = fs::read_to_string(&path)?;
        if contents.to_ascii_lowercase().contains(&guid_input.replace('-', "").to_ascii_lowercase())
            || contents.to_ascii_lowercase().contains(&guid_input.to_ascii_lowercase()) {
            let _ = writeln!(report, "\n[{}] contains target GUID text", path.display());
            for (line_number, line) in contents.lines().enumerate().filter(|(_, line)| {
                let lower = line.to_ascii_lowercase();
                lower.contains(&guid_input.to_ascii_lowercase())
                    || lower.contains(&guid_input.replace('-', "").to_ascii_lowercase())
            }) {
                let _ = writeln!(report, "  line {}: {}", line_number + 1, line);
            }
        }
    }

    let output_path = output_dir.join("guid_trace.txt");
    fs::write(&output_path, report)?;
    println!("Wrote {}", output_path.display());
    Ok(())
}

fn run_bundle_ref_inspection(args: Vec<std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    if args.len() != 4 {
        return Err("Usage: reskate-backporter inspect-bundlereftable <source Data folder> <ReSkate Data folder> <oo2core_9_win64.dll> <output folder>".into());
    }
    let (source_root, source_cached) = resolve_index_input(PathBuf::from(&args[0]))?;
    let (reskate_root, reskate_cached) = resolve_index_input(PathBuf::from(&args[1]))?;
    let oodle_path = PathBuf::from(&args[2]);
    let output_dir = PathBuf::from(&args[3]);
    fs::create_dir_all(&output_dir)?;

    let source_folder = Folder::open(&source_root)?;
    let reskate_folder = Folder::open(&reskate_root)?;
    let oodle = unsafe { Oodle::load(&oodle_path, Version::V9)? };
    let source = Source { folder: &source_folder, base: Some(&source_folder), oodle: Some(&oodle) };
    let reskate = Source { folder: &reskate_folder, base: Some(&reskate_folder), oodle: Some(&oodle) };

    let (source_index, _source_unread) = get_or_build_index(source_cached, &source, &source_folder, "source")?;
    let (reskate_index, _reskate_unread) = get_or_build_index(reskate_cached, &reskate, &reskate_folder, "ReSkate")?;

    write_bundle_ref_table_inspection("source", &source, &source_index, &output_dir)?;
    write_bundle_ref_table_inspection("reskate", &reskate, &reskate_index, &output_dir)?;
    println!("Inspection complete: {}", output_dir.display());
    Ok(())
}

fn build_bundle_ref_table_project_asset(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    graph: &DependencyGraph,
    routing: &BundleRouting,
) -> Result<Option<ProjectAsset>, Box<dyn Error>> {
    // The item's AssetPaths name appearance presets (AssetTypeId 3), morph presets (1) and geometry (2). All use
    // the shared cas_main_bundlereftable lookup. Like Studio, register each against the donor's existing bundle
    // for its group: presets in the donor's preset bundle, morph presets and meshes in its mesh bundle.
    let mut registrations: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for node in &graph.nodes {
        let bundle = match node.root_type.as_deref() {
            Some("AppearanceShaderExpressionPreset") => &routing.preset,
            Some("DingoMorphPreset") => &routing.mesh,
            _ => continue,
        };
        if let Some(path) = node.path.clone() {
            registrations.insert(path, (bundle.clone(), true));
        }
    }
    for edge in graph.edges.iter().filter(|edge| edge.from == graph.root && edge.kind == "AssetPath") {
        let Some(target) = graph.nodes.iter().find(|node| node.id == edge.to) else { continue };
        let is_mesh = target.resource_type.as_deref()
            .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
            == Some(MESHSET);
        if is_mesh {
            // The item's AssetName is only the file name; the table registers the MeshSet's full path without its
            // `_mesh` suffix (ReSkate's own row for the busenitzpro sneaker is
            // `.../busenitzpro/2025/adidas_sneaker_busenitzpro`, Observed in its cas_main_bundlereftable).
            if let Some(path) = target.path.clone() {
                let path = path.replace(char::from(92u8), "/").to_ascii_lowercase();
                let path = path.strip_suffix("_mesh").map(str::to_owned).unwrap_or(path);
                registrations.insert(path, (routing.mesh.clone(), false));
            }
        }
    }
    let presets: Vec<(String, String, bool)> = registrations.into_iter()
        .map(|(path, (bundle, require_source))| (path, bundle, require_source))
        .collect();
    if presets.is_empty() { return Ok(None); }
    let donor_bundle = routing.item.as_str();

    let (source_location, source_data, source_meta) =
        find_bundle_ref_table_resource(source, source_index)?;
    if let Some((reskate_location, reskate_data, reskate_meta)) =
        find_bundle_ref_table_resource_optional(reskate, reskate_index)? {
        let (merged_data, merged_meta, _added) = merge_bundle_ref_table(
            &reskate_data, &reskate_meta, &source_data, &source_meta,
            &presets, false,
        )?;
        let rid = reskate_location.entry.resource_id
            .ok_or("ReSkate bundle-reference table has no resource ID")?;
        let bundles: Vec<String> = reskate_index.by_resource_id.get(&rid).into_iter().flatten()
            .map(|location| location.entry.bundle.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        return Ok(Some(ProjectAsset {
            kind: 2,
            added: false,
            name: reskate_location.entry.name,
            user_data: "reskate-cosmetic-registration:v1".to_owned(),
            res_type: reskate_location.entry.resource_type
                .ok_or("ReSkate bundle-reference table has no resource type")?,
            res_rid: rid,
            res_meta: merged_meta,
            id: [0; 16],
            bundles,
            superbundles: Vec::new(),
            links: presets.iter().map(|(path, _, _)| path.clone()).collect(),
            range_start: 0,
            range_end: 0,
            logical_offset: 0,
            logical_size: 0,
            h32: 0,
            first_mip: -1,
            data: merged_data,
        }));
    }

    // Some ReSkate builds have no BundleRefTableResource at all. In that case
    // copy the source table as a new resource; never substitute a different
    // ReSkate table merely because it is the only candidate in the index.
    // With no ReSkate table, the source table becomes the base table. Reassign
    // only the incoming item's preset registrations to the selected donor
    // bundle, retaining every other source registration as stored.
    let (merged_data, merged_meta, _added) = merge_bundle_ref_table(
        &source_data, &source_meta, &source_data, &source_meta,
        &presets, true,
    )?;
    let rid = source_location.entry.resource_id
        .ok_or("Source bundle-reference table has no resource ID")?;
    if let Some(existing) = reskate_index.by_resource_id.get(&rid) {
        return Err(format!(
            "ReSkate has no named BundleRefTableResource, but source table resource ID {rid:#018x} is already used by {} asset row(s); refusing to overwrite an unrelated resource.",
            existing.len()
        ).into());
    }
    // The copied table is installed with this backport's donor-scoped
    // registrations. Its source-game bundle name is not necessarily present
    // in ReSkate and must not leak into the FBPROJECT bundle hash list.
    let bundles = vec![donor_bundle.to_owned()];
    Ok(Some(ProjectAsset {
        kind: 2,
        added: true,
        name: source_location.entry.name,
        user_data: "reskate-cosmetic-registration:v1".to_owned(),
        res_type: source_location.entry.resource_type
            .ok_or("Source bundle-reference table has no resource type")?,
        res_rid: rid,
        res_meta: merged_meta,
        id: [0; 16],
        bundles,
        superbundles: Vec::new(),
        links: presets.iter().map(|(path, _, _)| path.clone()).collect(),
        range_start: 0,
        range_end: 0,
        logical_offset: 0,
        logical_size: 0,
        h32: 0,
        first_mip: -1,
        data: merged_data,
    }))
}

fn resolve_reskate_resource_remaps(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    graph: &DependencyGraph,
) -> Result<BTreeMap<u64, u64>, Box<dyn Error>> {
    let mut remaps = BTreeMap::new();

    for node in graph.nodes.iter().filter(|node| node.kind == "resource" && node.status == "present") {
        // ShaderBlockDepots are not referenced by EBX resource IDs; the material-key step
        // packages only the entries a carried MeshSet needs.
        if is_depot_node(node) {
            continue;
        }
        let source_id = node.resource_id.as_deref()
            .ok_or_else(|| format!("Resource node {} has no resource ID.", node.id))?
            .trim_start_matches("0x");
        let source_id = u64::from_str_radix(source_id, 16)?;
        let source_type = node.resource_type.as_deref()
            .ok_or_else(|| format!("Resource node {} has no resource type.", node.id))?
            .trim_start_matches("0x");
        let source_type = u32::from_str_radix(source_type, 16)?;
        let source_rows = source_index.by_resource_id.get(&source_id)
            .ok_or_else(|| format!("Source resource {source_id:#018x} disappeared from its index."))?;
        let source_location = source_rows.iter()
            .find(|row| row.entry.resource_type == Some(source_type))
            .ok_or_else(|| format!("Source resource {source_id:#018x} has no manifest row for type {source_type:#010x}."))?;
        let source_resource = source.resource(
            &source_location.entry.toc,
            &source_location.entry.bundle,
            source_id,
        )?;
        if source_resource.rtype != source_type {
            return Err(format!(
                "Source resource {source_id:#018x} reports type {:#010x}, expected {source_type:#010x}.",
                source_resource.rtype,
            ).into());
        }

        // Resolve by the installed asset's identity, not by the source build's
        // resource ID. IDs are build-specific; the resource name and type are
        // the stable lookup key for deciding whether ReSkate already owns it.
        let mut candidate_ids = BTreeSet::new();
        for (candidate_id, rows) in &reskate_index.by_resource_id {
            let Some(candidate_location) = rows.iter().find(|row| {
                row.entry.resource_type == Some(source_type)
                    && row.entry.name.eq_ignore_ascii_case(&source_resource.name)
            }) else {
                continue;
            };
            let candidate = reskate.resource(
                &candidate_location.entry.toc,
                &candidate_location.entry.bundle,
                *candidate_id,
            )?;
            if candidate.rtype == source_type
                && candidate.name.eq_ignore_ascii_case(&source_resource.name) {
                candidate_ids.insert(*candidate_id);
            }
        }

        match candidate_ids.len() {
            0 => {}
            1 => {
                let target_id = *candidate_ids.iter().next().unwrap();
                if let Some(previous) = remaps.get(&source_id) {
                    if *previous != target_id {
                        return Err(format!(
                            "Source resource ID {source_id:#018x} resolved to conflicting ReSkate IDs {previous:#018x} and {target_id:#018x}.",
                        ).into());
                    }
                } else {
                    remaps.insert(source_id, target_id);
                }
                println!(
                    "Resource reuse: {} ({source_id:#018x} -> ReSkate {target_id:#018x})",
                    source_resource.name,
                );
            }
            count => {
                return Err(format!(
                    "Resource {} ({:#010x}) matches {count} distinct ReSkate resource IDs by name and type; refusing to choose.",
                    source_resource.name,
                    source_type,
                ).into());
            }
        }
    }

    Ok(remaps)
}

/// Where a source graph node's assets live in the cosmetic's bundle layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BundleRole {
    /// Item, thumbnails, collection: the donor item's own bundle (`cas_main_sharedbundle`).
    Item,
    /// Appearance presets and what only they reach: the donor's preset bundle (`<donor>_ap_cas_main_bundlereftable`).
    Preset,
    /// MeshSet, morph preset, geometry, depots: the donor's mesh bundle (`<donor mesh or dmpreset>_cas_main_bundlereftable`).
    Mesh,
}

/// Studio adds a cosmetic's presets and meshes to the donor's own on-demand bundles, not to the item bundle, and
/// registers their paths against those bundles in `cas_main_bundlereftable` without creating new bundle names
/// (observed on a Studio-built mod, Extilo-Cropped_Hoodie_Collection: 42 added rows, all in two existing donor bundles,
/// bundle list identical to ReSkate's).
struct BundleRouting {
    item: String,
    preset: String,
    mesh: String,
    roles: HashMap<String, BundleRole>,
    force: Option<BundleRole>,
}

impl BundleRouting {
    fn role_of(&self, node_id: &str) -> BundleRole {
        self.force.or_else(|| self.roles.get(node_id).copied()).unwrap_or(BundleRole::Item)
    }

    fn bundle_for_role(&self, role: BundleRole) -> &str {
        match role {
            BundleRole::Item => &self.item,
            BundleRole::Preset => &self.preset,
            BundleRole::Mesh => &self.mesh,
        }
    }

    fn bundle_for(&self, node_id: &str) -> &str {
        self.bundle_for_role(self.role_of(node_id))
    }

    /// The same routing with every node placed in `role` (used for depot-only textures).
    fn forced(&self, role: BundleRole) -> BundleRouting {
        BundleRouting {
            item: self.item.clone(),
            preset: self.preset.clone(),
            mesh: self.mesh.clone(),
            roles: HashMap::new(),
            force: Some(role),
        }
    }
}

/// The group each node of `graph` belongs to: what the item's `AssetPaths` presets reach is `Preset`, what its
/// morph presets and MeshSets reach is `Mesh`; everything else (thumbnails, collection) is `Item`. A node reached by
/// both groups is `Mesh`.
fn compute_bundle_roles(graph: &DependencyGraph) -> HashMap<String, BundleRole> {
    let nodes: HashMap<&str, &GraphNode> = graph.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in &graph.edges {
        children.entry(edge.from.as_str()).or_default().push(edge.to.as_str());
    }
    let mut roles: HashMap<String, BundleRole> = HashMap::new();
    for (wanted, is_mesh_group) in [(BundleRole::Mesh, true), (BundleRole::Preset, false)] {
        let mut queue: VecDeque<&str> = VecDeque::new();
        for edge in graph.edges.iter().filter(|edge| edge.from == graph.root && edge.kind == "AssetPath") {
            let Some(node) = nodes.get(edge.to.as_str()) else { continue };
            let mesh_group = node.root_type.as_deref() == Some("DingoMorphPreset")
                || node.resource_type.as_deref()
                    .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
                    == Some(MESHSET);
            let preset_group = node.root_type.as_deref() == Some("AppearanceShaderExpressionPreset");
            if (is_mesh_group && mesh_group) || (!is_mesh_group && preset_group) {
                queue.push_back(edge.to.as_str());
            }
        }
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        while let Some(id) = queue.pop_front() {
            if !visited.insert(id) {
                continue;
            }
            if !is_mesh_group && roles.contains_key(id) {
                // A node the mesh group already claimed stays in the mesh group.
                continue;
            }
            roles.insert(id.to_owned(), wanted);
            for child in children.get(id).into_iter().flatten() {
                queue.push_back(child);
            }
        }
    }
    roles
}

/// The bundle of the first node of `graph` reached from its root by an `AssetPath` edge for which `wanted` holds.
fn donor_group_bundle(graph: &DependencyGraph, wanted: impl Fn(&GraphNode) -> bool) -> Option<String> {
    for edge in graph.edges.iter().filter(|edge| edge.from == graph.root && edge.kind == "AssetPath") {
        let node = graph.nodes.iter().find(|node| node.id == edge.to)?;
        if wanted(node) {
            if let Some(location) = node.locations.first() {
                return Some(location.bundle.clone());
            }
        }
    }
    None
}

thread_local! {
    /// Documents ReSkate already holds under the same name and file GUID whose bytes differ from the source's.
    static KEPT_DIFFERENT: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A short reason two versions of one EBX document differ: type layout, values, or only bytes.
fn describe_ebx_difference(source: &Document, reskate_bytes: &[u8]) -> String {
    let Ok(other) = ebx::read(reskate_bytes) else { return "ReSkate's copy does not parse".to_owned() };
    let layout = |document: &Document| {
        let mut types: Vec<_> = document.types.iter().map(|t| (t.name.clone(), t.guid, t.signature)).collect();
        types.sort();
        types
    };
    if layout(source) != layout(&other) {
        let theirs = layout(&other);
        let changed: Vec<String> = layout(source).into_iter()
            .filter(|t| !theirs.contains(t))
            .map(|t| t.0)
            .collect();
        return format!("type layout differs: {}", changed.join(", "));
    }
    let same_values = source.instances.len() == other.instances.len()
        && source.instances.iter().zip(&other.instances)
            .all(|(a, b)| a.guid == b.guid && a.object == b.object);
    if same_values { "same values, different bytes".to_owned() } else { "values differ".to_owned() }
}

fn is_depot_node(node: &GraphNode) -> bool {
    node.resource_type.as_deref()
        .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
        == Some(depot::RTYPE)
}

struct TypedResource {
    entry: Listed,
    meta: [u8; 16],
    bytes: Vec<u8>,
}

/// Every resource of `types` in an installation, each (type, ID) read once. Each TOC holding one is listed once.
fn read_typed_resources(
    src: &Source<'_>,
    index: &GlobalAssetIndex,
    types: &[u32],
) -> Result<Vec<TypedResource>, Box<dyn Error>> {
    let tocs: BTreeSet<String> = index.by_resource_id.values()
        .flatten()
        .filter(|row| row.entry.resource_type.is_some_and(|kind| types.contains(&kind)))
        .map(|row| row.entry.toc.clone())
        .collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for toc in tocs {
        let listing = src.listing(&toc)?;
        for bundle in &listing.bundles {
            for (i, asset) in bundle.manifest.res.iter().enumerate() {
                if !types.contains(&asset.rtype) || !seen.insert((asset.rtype, asset.rid)) {
                    continue;
                }
                let entry = bundle.resource(i)
                    .ok_or_else(|| format!("{} resource {i} has no file in its bundle", bundle.name))?;
                let bytes = src.payload(entry.file, usize::try_from(entry.size)?)?;
                out.push(TypedResource { entry, meta: asset.rmeta, bytes });
            }
        }
    }
    Ok(out)
}

/// The entries of `keys` from `d`, with only the blocks they use, in `d`'s order.
fn subset_depot(d: &depot::Depot, keys: &BTreeSet<u64>) -> Result<depot::Depot, Box<dyn Error>> {
    let mut blocks = Vec::new();
    let mut remap = BTreeMap::new();
    let mut entries = Vec::new();
    for (key, block) in &d.entries {
        if !keys.contains(key) {
            continue;
        }
        let new_block = match remap.get(block) {
            Some(index) => *index,
            None => {
                blocks.push(d.blocks.get(*block)
                    .ok_or_else(|| format!("ShaderBlockDepot entry names missing block {block}"))?
                    .clone());
                remap.insert(*block, blocks.len() - 1);
                blocks.len() - 1
            }
        };
        entries.push((*key, new_block));
    }
    Ok(depot::Depot { head: d.head, version: d.version, entries, blocks })
}

fn entries_sorted(d: &depot::Depot) -> bool {
    d.entries.windows(2).all(|pair| pair[0].0 < pair[1].0)
}

/// Checks every material key of every carried MeshSet against ReSkate and packages the
/// ShaderBlockDepot entries ReSkate lacks.
///
/// A key needs a program-lookup row and a streamable-texture-set row (global tables a cosmetic
/// cannot extend) and a ShaderBlockDepot entry (stored per cosmetic bundle, so it can be carried).
/// Missing global rows, a missing depot entry, an unknown depot version or a depot texture the
/// project and ReSkate both lack stop project generation. Writes `report_path` in every case.
/// Moves a project texture (its EBX, its Texture resource and the resource's pixel chunk) into `bundle`.
fn rehome_texture_to_bundle(assets: &mut [ProjectAsset], name: &str, bundle: &str) {
    let mut chunk_ids: Vec<String> = Vec::new();
    for asset in assets.iter_mut() {
        if !asset.name.eq_ignore_ascii_case(name) { continue; }
        if asset.kind == 1 || (asset.kind == 2 && asset.res_type == TEXTURE) {
            asset.bundles = vec![bundle.to_owned()];
        }
        if asset.kind == 2 && asset.res_type == TEXTURE {
            let mut meta = [0u8; 16];
            if asset.res_meta.len() == 16 { meta.copy_from_slice(&asset.res_meta); }
            if let Ok(header) = texture::read(&asset.data) {
                let mut c = header.chunk;
                c[0..4].reverse();
                c[4..6].reverse();
                c[6..8].reverse();
                chunk_ids.push(c.iter().map(|b| format!("{b:02x}")).collect());
            }
            let _ = meta;
        }
    }
    for asset in assets.iter_mut() {
        if asset.kind == 3 && chunk_ids.contains(&asset.name.replace('-', "").to_ascii_lowercase()) {
            asset.bundles = vec![bundle.to_owned()];
        }
    }
}

fn attach_material_depots(
    assets: &mut Vec<ProjectAsset>,
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    graph: &DependencyGraph,
    item_path: &str,
    donor_item: &str,
    routing: &BundleRouting,
    donor_superbundle: &str,
    report_path: &Path,
) -> Result<(), Box<dyn Error>> {
    let mut report = String::new();
    let _ = writeln!(report, "Material key check");
    let _ = writeln!(report, "==================");
    let carried: Vec<usize> = assets.iter().enumerate()
        .filter(|(_, asset)| asset.kind == 2 && asset.res_type == MESHSET)
        .map(|(index, _)| index)
        .collect();
    if carried.is_empty() {
        let _ = writeln!(report, "No MeshSet is carried: the cosmetic uses ReSkate's own MeshSets, whose material keys and ShaderBlockDepot entries ReSkate already holds.");
        fs::write(report_path, report)?;
        return Ok(());
    }

    println!("Reading ReSkate shader lookups and ShaderBlockDepots for the material-key check...");
    let tables = read_typed_resources(
        reskate, reskate_index, &[lookup::PROGRAM_LOOKUP, lookup::TEXTURE_LOOKUP, depot::RTYPE],
    )?;
    let mut programs = BTreeSet::new();
    let mut texture_sets = BTreeSet::new();
    let mut reskate_depot_keys = BTreeSet::new();
    let mut reskate_depot_versions = BTreeSet::new();
    let mut reskate_depots_by_name: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut reskate_depots: HashMap<u64, (String, depot::Depot)> = HashMap::new();
    let (mut sorted_depots, mut unsorted_depots) = (0usize, 0usize);
    for table in &tables {
        let (Some(kind), Some(rid)) = (table.entry.resource_type, table.entry.resource_id) else { continue };
        match kind {
            lookup::PROGRAM_LOOKUP => {
                programs.extend(lookup::read_programs(&table.bytes, &table.meta)
                    .map_err(|error| format!("ReSkate program lookup {}: {error}", table.entry.name))?
                    .rows.into_keys());
            }
            lookup::TEXTURE_LOOKUP => {
                texture_sets.extend(lookup::read_texture_sets(&table.bytes)
                    .map_err(|error| format!("ReSkate texture-set lookup {}: {error}", table.entry.name))?
                    .into_iter().map(|(key, _)| key));
            }
            _ => {
                let parsed = depot::read(&table.bytes, &table.meta)
                    .map_err(|error| format!("ReSkate ShaderBlockDepot {}: {error}", table.entry.name))?;
                if entries_sorted(&parsed) { sorted_depots += 1 } else { unsorted_depots += 1 }
                reskate_depot_keys.extend(parsed.entries.iter().map(|(key, _)| *key));
                reskate_depot_versions.insert(parsed.version);
                reskate_depots_by_name.entry(table.entry.name.to_ascii_lowercase()).or_default().push(rid);
                reskate_depots.insert(rid, (table.entry.name.clone(), parsed));
            }
        }
    }
    let _ = writeln!(
        report,
        "ReSkate: {} program-lookup keys, {} texture-set keys, {} ShaderBlockDepots ({} keys; versions {:?}; entries sorted by key in {sorted_depots}, not sorted in {unsorted_depots}).",
        programs.len(), texture_sets.len(), reskate_depots.len(), reskate_depot_keys.len(), reskate_depot_versions,
    );

    let mut project_ebx: BTreeMap<[u8; 16], String> = assets.iter()
        .filter(|asset| asset.kind == 1)
        .map(|asset| (asset.id, asset.name.clone()))
        .collect();
    let mut source_depots: HashMap<u64, (String, depot::Depot)> = HashMap::new();
    let mut blocked = Vec::new();
    // source depot ID -> keys to carry from it, and the bundles of the MeshSets that need them
    let mut needed: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    let mut needed_bundles: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();

    for &asset_index in &carried {
        let asset = &assets[asset_index];
        let mesh = read_project_meshset(asset)?;
        let mut keys: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
        for lod in &mesh.lods {
            for section in &lod.sections {
                keys.entry(section.key).or_default().insert(section.name.clone());
            }
        }
        let mesh_node = graph.nodes.iter().find(|node| {
            node.kind == "resource"
                && node.resource_type.as_deref() == Some(format!("{MESHSET:#010x}").as_str())
                && node.path.as_deref().is_some_and(|path| path.eq_ignore_ascii_case(&asset.name))
        });
        let depot_rids: Vec<u64> = mesh_node.map(|mesh_node| {
            graph.edges.iter()
                .filter(|edge| edge.from == mesh_node.id && edge.kind == "MaterialDepot")
                .filter_map(|edge| graph.nodes.iter().find(|node| node.id == edge.to))
                .filter_map(|node| node.resource_id.as_deref())
                .filter_map(|rid| u64::from_str_radix(rid.trim_start_matches("0x"), 16).ok())
                .collect()
        }).unwrap_or_default();
        for rid in &depot_rids {
            if source_depots.contains_key(rid) {
                continue;
            }
            let location = source_index.by_resource_id.get(rid)
                .and_then(|rows| rows.iter().find(|row| row.entry.resource_type == Some(depot::RTYPE)))
                .ok_or_else(|| format!("Source ShaderBlockDepot {rid:#018x} disappeared from its index."))?;
            let resource = source.resource(&location.entry.toc, &location.entry.bundle, *rid)?;
            let parsed = depot::read(&resource.bytes, &resource.meta)
                .map_err(|error| format!("Source ShaderBlockDepot {}: {error}", resource.name))?;
            source_depots.insert(*rid, (resource.name, parsed));
        }

        let _ = writeln!(report, "\nCarried MeshSet {} ({} material keys)", asset.name, keys.len());
        for (key, materials) in &keys {
            let program = programs.contains(key);
            let texture_set = texture_sets.contains(key);
            let in_reskate_depot = reskate_depot_keys.contains(key);
            let source_depot = depot_rids.iter().copied().find(|rid| {
                source_depots.get(rid).is_some_and(|(_, parsed)| parsed.entries.iter().any(|(k, _)| k == key))
            });
            let depot_text = if in_reskate_depot {
                "ReSkate depot".to_owned()
            } else if let Some(rid) = source_depot {
                format!("carried from {}", source_depots[&rid].0)
            } else {
                "MISSING".to_owned()
            };
            let _ = writeln!(
                report,
                "  key {key:#018x}  program row: {}  texture-set row: {}  depot entry: {depot_text}  materials {:?}",
                if program { "ReSkate" } else { "MISSING" },
                if texture_set { "ReSkate" } else { "MISSING" },
                materials,
            );
            if !program || !texture_set {
                blocked.push(format!(
                    "{} key {key:#018x} has no {} in ReSkate's global shader tables; a cosmetic cannot add it",
                    asset.name,
                    match (program, texture_set) {
                        (false, false) => "program-lookup or texture-set row",
                        (false, true) => "program-lookup row",
                        _ => "texture-set row",
                    },
                ));
            }
            if !in_reskate_depot {
                match source_depot {
                    Some(rid) => {
                        needed.entry(rid).or_default().insert(*key);
                        needed_bundles.entry(rid).or_default().extend(asset.bundles.iter().cloned());
                    }
                    None => blocked.push(format!(
                        "{} key {key:#018x} has no ShaderBlockDepot entry in ReSkate or in the source MeshSet's bundle(s)",
                        asset.name,
                    )),
                }
            }
        }
    }

    let mut new_assets = Vec::new();
    for (rid, keys) in &needed {
        let (name, source_depot) = &source_depots[rid];
        if !reskate_depot_versions.is_empty() && !reskate_depot_versions.contains(&source_depot.version) {
            blocked.push(format!(
                "Source ShaderBlockDepot {name} has version {}, which no ReSkate depot uses ({reskate_depot_versions:?})",
                source_depot.version,
            ));
            continue;
        }
        for guid in depot_texture_refs(source_depot, keys)? {
            if let Some(texture_name) = project_ebx.get(&guid).cloned() {
                // A texture the shader block names must be loaded with the block: in ReSkate's own mesh bundles
                // (observed in busenitzpro's) the region mask and logo sheets sit beside the depot. The preset
                // reaches them too and its graph claimed them for the preset bundle first, so move them
                // (EBX, resource and pixel chunk) to the mesh bundle. Without them the material draws untextured.
                rehome_texture_to_bundle(assets, &texture_name, &routing.mesh);
                continue;
            }
            if reskate_index.guid_names.get(&guid).is_some() {
                continue;
            }
            // A mesh's own base textures are often named only by its depot, so the EBX graph
            // never reaches them. Carry each one with its own dependency closure.
            let Some((location, document)) = cached_document_by_guid(
                source, source_index, &guid, &mut HashMap::new(),
            )? else {
                blocked.push(format!(
                    "ShaderBlockDepot {name} references texture EBX {}, which neither the source, the project nor ReSkate holds",
                    guid_text(&guid),
                ));
                continue;
            };
            let decoded = source.payload(location.entry.file, usize::try_from(location.entry.size)?)?;
            let texture_name = location.entry.name.clone();
            let found = FoundAsset { entry: location.entry, decoded, document };
            let texture_graph = build_dependency_graph(
                source, source_index, &found, &texture_name,
                DEFAULT_GRAPH_MAX_DEPTH, DEFAULT_GRAPH_MAX_NODES,
            )?;
            let before = assets.len();
            // A depot belongs to the MeshSet's bundle, and so do the textures only it names.
            let added_count = graph_project_assets(
                source, source_index, reskate, reskate_index, &texture_graph,
                item_path, donor_item, &routing.forced(BundleRole::Mesh), donor_superbundle, assets,
            )?;
            for asset in &assets[before..] {
                if asset.kind == 1 {
                    project_ebx.insert(asset.id, asset.name.clone());
                }
            }
            if !project_ebx.contains_key(&guid) {
                blocked.push(format!("ShaderBlockDepot texture {texture_name} could not be added to the project"));
                continue;
            }
            let _ = writeln!(
                report,
                "\nDepot-only texture {texture_name} [{}]: carried with its closure ({added_count} project asset(s): {})",
                guid_text(&guid),
                assets[before..].iter().map(|asset| asset.name.as_str()).collect::<Vec<_>>().join(", "),
            );
        }
        let subset = subset_depot(source_depot, keys)?;
        // ReSkate resolves a cosmetic's parameter blocks through the depot of the bundle the mesh lives in, so the
        // carried keys go into the depot that bundle already holds (an older copy of this bundle under the same
        // name, or the donor mesh bundle's own depot); only when neither exists does a new depot get packaged.
        let donor_depot_rid: Option<u64> = {
            let target_bundle = normalize_bundle_name(&routing.mesh);
            let rids: BTreeSet<u64> = reskate_depots.keys()
                .filter(|rid| reskate_index.by_resource_id.get(*rid).into_iter().flatten().any(|row| {
                    row.entry.resource_type == Some(depot::RTYPE)
                        && normalize_bundle_name(&row.entry.bundle) == target_bundle
                }))
                .copied()
                .collect();
            if rids.len() == 1 { rids.into_iter().next() } else { None }
        };
        let merge_into: Option<(u64, &str)> = match reskate_depots_by_name.get(&name.to_ascii_lowercase()).map(Vec::as_slice) {
            Some([reskate_rid]) => Some((*reskate_rid, "merged into ReSkate's depot of the same name")),
            Some(rids) => {
                blocked.push(format!(
                    "ShaderBlockDepot {name} matches {} distinct ReSkate depots by name; refusing to choose",
                    rids.len(),
                ));
                continue;
            }
            None => donor_depot_rid.map(|rid| (rid, "merged into the donor mesh bundle's own depot")),
        };
        let (depot_value, target_name, target_rid, added, bundles, mode) = match merge_into {
            Some((reskate_rid, mode)) => {
                let reskate_rid = &reskate_rid;
                let (reskate_name, base) = &reskate_depots[reskate_rid];
                if base.version != subset.version {
                    blocked.push(format!(
                        "ShaderBlockDepot {name}: source version {} differs from ReSkate's copy (version {})",
                        subset.version, base.version,
                    ));
                    continue;
                }
                let was_sorted = entries_sorted(base);
                let mut merged = base.clone();
                for (key, block) in &subset.entries {
                    if merged.entries.iter().any(|(existing, _)| existing == key) { continue; }
                    let block = &subset.blocks[*block];
                    let block_index = match merged.blocks.iter().position(|existing| existing == block) {
                        Some(index) => index,
                        None => {
                            merged.blocks.push(block.clone());
                            merged.blocks.len() - 1
                        }
                    };
                    merged.entries.push((*key, block_index));
                }
                if was_sorted {
                    merged.entries.sort_by_key(|(key, _)| *key);
                }
                let bundles: BTreeSet<String> = reskate_index.by_resource_id.get(reskate_rid)
                    .into_iter().flatten()
                    .filter(|row| row.entry.resource_type == Some(depot::RTYPE))
                    .map(|row| row.entry.bundle.clone())
                    .collect();
                (merged, reskate_name.clone(), *reskate_rid, false, bundles, mode)
            }
            None => {
                let taken = reskate_index.by_resource_id.contains_key(rid)
                    || assets.iter().any(|asset| asset.kind == 2 && asset.res_rid == *rid);
                let target_rid = if taken { derived_resource_id(name) } else { *rid };
                let bundles = needed_bundles.get(rid).cloned().unwrap_or_default();
                (subset, name.clone(), target_rid, true, bundles, "new depot holding only the carried keys")
            }
        };
        let (bytes, meta) = depot::write(&depot_value)?;
        if depot::read(&bytes, &meta)? != depot_value {
            return Err(format!("ShaderBlockDepot {target_name} did not read back as written.").into());
        }
        if assets.iter().any(|asset| asset.kind == 2 && asset.name.eq_ignore_ascii_case(&target_name)) {
            return Err(format!("ShaderBlockDepot {target_name} is already a project asset.").into());
        }
        let _ = writeln!(
            report,
            "\nShaderBlockDepot {target_name} ({target_rid:#018x}): {mode}; {} key(s) added, {} entries, version {}, bundles {:?}",
            keys.len(), depot_value.entries.len(), depot_value.version, bundles,
        );
        new_assets.push(ProjectAsset {
            kind: 2,
            added,
            name: target_name,
            user_data: "reskate-cosmetic-material:v1".to_owned(),
            res_type: depot::RTYPE,
            res_rid: target_rid,
            res_meta: meta.to_vec(),
            id: [0; 16],
            bundles: bundles.into_iter().collect(),
            superbundles: Vec::new(),
            links: Vec::new(),
            range_start: 0,
            range_end: 0,
            logical_offset: 0,
            logical_size: 0,
            h32: 0,
            first_mip: -1,
            data: bytes,
        });
    }

    if !blocked.is_empty() {
        let _ = writeln!(report, "\nBLOCKED ({}):", blocked.len());
        for reason in &blocked {
            let _ = writeln!(report, "  - {reason}");
        }
        fs::write(report_path, &report)?;
        return Err(format!(
            "The carried MeshSet cannot be drawn by ReSkate as authored: {} material-key problem(s). First: {}. See {}.",
            blocked.len(), blocked[0], report_path.display(),
        ).into());
    }
    let _ = writeln!(report, "\nAll material keys of the carried MeshSet(s) resolve in ReSkate or in the packaged depot(s).");
    fs::write(report_path, report)?;
    assets.extend(new_assets);
    Ok(())
}

/// Converts every node of a complete dependency graph into project assets, appending to `assets`.
/// An asset already in `assets` under the same kind and name must be identical, or this refuses.
fn graph_project_assets(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    graph: &DependencyGraph,
    item_path: &str,
    donor_item: &str,
    routing: &BundleRouting,
    donor_superbundle: &str,
    assets: &mut Vec<ProjectAsset>,
) -> Result<usize, Box<dyn Error>> {
    let incomplete: Vec<String> = graph.nodes.iter()
        .filter(|node| node.kind == "unresolved_asset_path" || node.status != "present")
        .map(|node| format!("{} [{}]", node.label, node.status))
        .collect();
    if !incomplete.is_empty() {
        return Err(format!(
            "Cannot create a complete project because {} source dependency node(s) are unresolved or unreadable. First: {}",
            incomplete.len(), incomplete[0]
        ).into());
    }
    if graph.diagnostics.iter().any(|message| message.contains("limit") || message.contains("omitted")) {
        return Err("Cannot create a complete project because the dependency graph reached a traversal limit.".into());
    }

    let resource_remaps = resolve_reskate_resource_remaps(
        source, source_index, reskate, reskate_index, graph,
    )?;
    let mut added = 0usize;
    let mut remapped_decoded_references = 0usize;
    let mut remapped_efix_references = 0usize;
    for node in &graph.nodes {
        if let Some(mut asset) = graph_asset_to_project(
            source, source_index, reskate, reskate_index, graph, node,
            item_path, donor_item, routing, donor_superbundle, &resource_remaps,
        )? {
            if asset.kind == 1 {
                if let Ok(list) = env::var("DIAG_STRIP_PRESET_PARAMS") {
                    let strip: BTreeSet<String> = list.split(',').map(|n| n.trim().to_ascii_lowercase()).collect();
                    let removed = diag_strip_preset_params(&mut asset, &strip, &source_index.guid_names)?;
                    if removed > 0 {
                        println!("DIAGNOSTIC: removed {removed} parameter(s) from preset {}", asset.name);
                    }
                }
                let (decoded, efix) = remap_project_ebx_resource_ids(&mut asset, &resource_remaps)?;
                remapped_decoded_references += decoded;
                remapped_efix_references += efix;
            }
            if let Some(existing) = assets.iter().find(|existing| {
                existing.kind == asset.kind && existing.name.eq_ignore_ascii_case(&asset.name)
            }) {
                if existing.id != asset.id
                    || existing.res_rid != asset.res_rid
                    || existing.res_type != asset.res_type
                    || existing.data != asset.data
                    || existing.res_meta != asset.res_meta {
                    return Err(format!(
                        "Multiple distinct source assets resolve to the same project name {}; refusing to drop one.",
                        asset.name
                    ).into());
                }
            } else {
                assets.push(asset);
                added += 1;
            }
        }
    }

    if !resource_remaps.is_empty() {
        println!(
            "Reused {} matching ReSkate resource(s) by name and type; rewrote {} decoded EBX reference(s) and {} raw EFIX slot(s).",
            resource_remaps.len(),
            remapped_decoded_references,
            remapped_efix_references,
        );
    }
    Ok(added)
}

fn build_project_assets(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    graph: &DependencyGraph,
    collection_location: &LocatedAsset,
    collection: &Document,
    item_path: &str,
    donor_item: &str,
    routing: &BundleRouting,
    donor_superbundle: &str,
) -> Result<Vec<ProjectAsset>, Box<dyn Error>> {
    let mut assets = Vec::new();
    graph_project_assets(
        source, source_index, reskate, reskate_index, graph,
        item_path, donor_item, routing, donor_superbundle, &mut assets,
    )?;

    if let Some(bundle_table) = build_bundle_ref_table_project_asset(
        source, source_index, reskate, reskate_index, graph, routing,
    )? {
        if let Some(existing) = assets.iter_mut().find(|asset| {
            asset.kind == 2 && asset.name.eq_ignore_ascii_case(&bundle_table.name)
        }) {
            *existing = bundle_table;
        } else {
            assets.push(bundle_table);
        }
    }

    let collection_bytes = ebx::write(collection)?;
    let mut collection_bundles: Vec<String> = reskate_index.by_name
        .get(&collection_location.entry.name.to_ascii_lowercase())
        .into_iter().flatten().map(|row| row.entry.bundle.clone()).collect();
    collection_bundles.sort();
    collection_bundles.dedup();
    let collection_asset = ProjectAsset {
        kind: 1,
        added: false,
        name: collection_location.entry.name.clone(),
        user_data: "reskate-cosmetic-registration:v1".to_owned(),
        res_type: 0,
        res_rid: 0,
        res_meta: Vec::new(),
        id: collection.file_guid,
        bundles: collection_bundles,
        superbundles: Vec::new(),
        links: vec![item_path.to_owned()],
        range_start: 0,
        range_end: 0,
        logical_offset: 0,
        logical_size: 0,
        h32: 0,
        first_mip: -1,
        data: collection_bytes,
    };
    if let Some(existing) = assets.iter_mut().find(|asset| {
        asset.kind == 1 && asset.name.eq_ignore_ascii_case(&collection_asset.name)
    }) {
        *existing = collection_asset;
    } else {
        assets.push(collection_asset);
    }

    if !assets.iter().any(|asset| asset.kind == 1 && asset.name.eq_ignore_ascii_case(item_path)) {
        return Err(format!("The source cosmetic EBX {item_path} was not included in the project dependency graph.").into());
    }
    if !assets.iter().any(|asset| asset.kind == 1 && asset.user_data == "reskate-cosmetic-registration:v1") {
        return Err("The modified item collection was not included in the project.".into());
    }
    Ok(assets)
}


/// The cosmetic's asset name used to derive names for generated texture and thumbnail assets.
fn cosmetic_asset_name(document: &Document, fallback_path: &str) -> Result<String, Box<dyn Error>> {
    let from_document = document.instances.first()
        .and_then(|instance| instance.object.as_ref())
        .and_then(|object| object.field("Name"))
        .and_then(|value| match value {
            Value::Str(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        })
        .unwrap_or_default();
    let value = if from_document.trim().is_empty() {
        fallback_path.rsplit('/').next().unwrap_or(fallback_path).to_owned()
    } else {
        from_document
    };
    let normalized = value.replace('\\', "/");
    let leaf = normalized.rsplit('/').next().unwrap_or(&normalized);
    let name = leaf.strip_prefix("own_").unwrap_or(leaf).to_owned();
    if name.is_empty() || name.contains('\0') {
        return Err(format!("Could not derive a valid cosmetic asset name from {fallback_path}.").into());
    }
    Ok(name)
}

fn read_project_meshset(asset: &ProjectAsset) -> Result<meshset::MeshSet, Box<dyn Error>> {
    if asset.res_meta.len() != 16 {
        return Err(format!(
            "MeshSet resource {} has {} metadata bytes, expected 16.",
            asset.name, asset.res_meta.len()
        ).into());
    }
    let meta: &[u8; 16] = asset.res_meta.as_slice().try_into()?;
    let decoded = meshset::read_resource(&asset.data, meta)?;
    let (round_trip, round_trip_meta) = meshset::write(&decoded)?;
    if round_trip != asset.data || round_trip_meta != *meta {
        return Err(format!(
            "MeshSet resource {} failed Primase's read/write identity check.",
            asset.name
        ).into());
    }
    Ok(decoded)
}



fn external_import_slot(document: &Document, field: &str, owner: &str) -> Result<usize, Box<dyn Error>> {
    match document.instances.first()
        .and_then(|instance| instance.object.as_ref())
        .and_then(|object| object.field(field)) {
        Some(Value::Pointer(Pointer::External(index))) if *index < document.imports.len() => Ok(*index),
        _ => Err(format!("{owner}.{field} is not a valid external EBX import.").into()),
    }
}

struct SourcePicture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

struct SourceThumbnail {
    picture: SourcePicture,
    cdn_name: String,
    texture_name: String,
    texture_rid: u64,
    chunk_name: String,
}

fn read_source_thumbnail(
    source: &Source<'_>,
    toc: &str,
    bundle_name: &str,
    item: &Document,
    field: &'static str,
) -> Result<Option<SourceThumbnail>, Box<dyn Error>> {
    let index = source.ebx_index(toc, bundle_name)?;
    let Ok(item_slot) = external_import_slot(item, field, "source item") else {
        return Ok(None);
    };
    let Some(cdn_entry) = index.get(&item.imports[item_slot].file_guid) else {
        return Ok(None);
    };
    let cdn = source.read_ebx(cdn_entry)?;
    if cdn.root_type != "DingoCdnTexture" {
        return Ok(None);
    }
    let Ok(ref_slot) = external_import_slot(&cdn, "Ref", &cdn_entry.name) else {
        return Ok(None);
    };
    let Some(texture_entry) = index.get(&cdn.imports[ref_slot].file_guid) else {
        return Ok(None);
    };
    let texture_document = source.read_ebx(texture_entry)?;
    let Some(rid) = texture_document.instances.first()
        .and_then(|instance| instance.object.as_ref())
        .and_then(|object| object.field("Resource"))
        .and_then(|value| match value { Value::Resource(rid) => Some(*rid), _ => None })
    else {
        return Ok(None);
    };
    let resource = match source.resource(toc, bundle_name, rid) {
        Ok(resource) => resource,
        Err(_) => return Ok(None),
    };
    if resource.rtype != TEXTURE {
        return Ok(None);
    }
    let header = texture::read(&resource.bytes)?;
    if !matches!(header.format, 66 | 67)
        || header.slices != 1
        || header.depth != 1
        || header.mip_count != 1
        || header.first_mip != 0
    {
        return Ok(None);
    }
    let bundle = source.bundle(toc, bundle_name)?;
    let (file, decoded_size) = bundle.chunk(source, &header.chunk)?;
    let pixels = source.payload(file, decoded_size)?;
    let expected = usize::try_from(header.mip_sizes[0])?;
    if pixels.len() != expected {
        return Err(format!("{} thumbnail chunk has {} bytes, expected {expected}.", texture_entry.name, pixels.len()).into());
    }
    let rgba = TextureDecoder::default().decode_rgba8(
        TexFormat::Bc7, u32::from(header.width), u32::from(header.height), &pixels,
    )?;
    Ok(Some(SourceThumbnail {
        picture: SourcePicture {
            width: u32::from(header.width),
            height: u32::from(header.height),
            rgba,
        },
        cdn_name: cdn_entry.name.clone(),
        texture_name: texture_entry.name.clone(),
        texture_rid: rid,
        chunk_name: guid_text(&header.chunk),
    }))
}

fn source_thumbnail_assets_are_exclusive(
    graph: &DependencyGraph,
    item_guid: &[u8; 16],
    small: &SourceThumbnail,
    large: &SourceThumbnail,
) -> bool {
    let item_node = ebx_node_id(item_guid);
    let node_for_path = |path: &str| -> Option<String> {
        let mut matches = graph.nodes.iter()
            .filter(|node| node.path.as_deref().is_some_and(|value| value.eq_ignore_ascii_case(path)));
        let first = matches.next()?.id.clone();
        if matches.next().is_some() { return None; }
        Some(first)
    };
    let (Some(small_cdn), Some(large_cdn), Some(small_texture), Some(large_texture)) = (
        node_for_path(&small.cdn_name),
        node_for_path(&large.cdn_name),
        node_for_path(&small.texture_name),
        node_for_path(&large.texture_name),
    ) else {
        return false;
    };
    let cdn_ids: BTreeSet<String> = [small_cdn.clone(), large_cdn.clone()].into_iter().collect();
    let texture_ids: BTreeSet<String> = [small_texture.clone(), large_texture.clone()].into_iter().collect();
    if cdn_ids.len() != 2 || texture_ids.len() != 2 {
        return false;
    }
    let has_edge = |from: &str, to: &str| graph.edges.iter().any(|edge| edge.from == from && edge.to == to);
    if !has_edge(&item_node, &small_cdn) || !has_edge(&item_node, &large_cdn)
        || !has_edge(&small_cdn, &small_texture) || !has_edge(&large_cdn, &large_texture) {
        return false;
    }
    let small_resource = resource_node_id(TEXTURE, small.texture_rid);
    let large_resource = resource_node_id(TEXTURE, large.texture_rid);
    let resource_ids: BTreeSet<String> = [small_resource.clone(), large_resource.clone()].into_iter().collect();
    if resource_ids.len() != 2
        || !has_edge(&small_texture, &small_resource)
        || !has_edge(&large_texture, &large_resource) {
        return false;
    }
    let small_chunk = format!("chunk:{}", small.chunk_name);
    let large_chunk = format!("chunk:{}", large.chunk_name);
    let chunk_ids: BTreeSet<String> = [small_chunk.clone(), large_chunk.clone()].into_iter().collect();
    if chunk_ids.len() != 2
        || !has_edge(&small_resource, &small_chunk)
        || !has_edge(&large_resource, &large_chunk) {
        return false;
    }
    for edge in &graph.edges {
        if cdn_ids.contains(&edge.to) && edge.from != item_node { return false; }
        if texture_ids.contains(&edge.to) && !cdn_ids.contains(&edge.from) { return false; }
        if resource_ids.contains(&edge.to) && !texture_ids.contains(&edge.from) { return false; }
        if chunk_ids.contains(&edge.to) && !resource_ids.contains(&edge.from) { return false; }
    }
    true
}

struct DonorThumbnailTemplate {
    cdn_document: Document,
    texture_document: Document,
    header: texture::TextureHeader,
    meta: [u8; 16],
    cdn_ref_slot: usize,
}

fn read_donor_thumbnail_template(
    reskate: &Source<'_>,
    donor_toc: &str,
    donor_bundle: &str,
    donor_item: &Document,
    field: &'static str,
) -> Result<Option<DonorThumbnailTemplate>, Box<dyn Error>> {
    let index = reskate.ebx_index(donor_toc, donor_bundle)?;
    let Ok(item_slot) = external_import_slot(donor_item, field, "ReSkate donor item") else {
        return Ok(None);
    };
    let Some(cdn_entry) = index.get(&donor_item.imports[item_slot].file_guid) else {
        return Ok(None);
    };
    let cdn_document = reskate.read_ebx(cdn_entry)?;
    if cdn_document.root_type != "DingoCdnTexture" {
        return Ok(None);
    }
    let Ok(cdn_ref_slot) = external_import_slot(&cdn_document, "Ref", &cdn_entry.name) else {
        return Ok(None);
    };
    let Some(texture_entry) = index.get(&cdn_document.imports[cdn_ref_slot].file_guid) else {
        return Ok(None);
    };
    let texture_document = reskate.read_ebx(texture_entry)?;
    let Some(rid) = texture_document.instances.first()
        .and_then(|instance| instance.object.as_ref())
        .and_then(|object| object.field("Resource"))
        .and_then(|value| match value { Value::Resource(rid) => Some(*rid), _ => None })
    else {
        return Ok(None);
    };
    let resource = match reskate.resource(donor_toc, donor_bundle, rid) {
        Ok(resource) if resource.rtype == TEXTURE => resource,
        _ => return Ok(None),
    };
    let header = texture::read(&resource.bytes)?;
    if !matches!(header.format, 66 | 67)
        || header.slices != 1
        || header.depth != 1
        || header.mip_count != 1
        || header.first_mip != 0 {
        return Ok(None);
    }
    Ok(Some(DonorThumbnailTemplate {
        cdn_document,
        texture_document,
        header,
        meta: resource.meta,
        cdn_ref_slot,
    }))
}

fn rebuild_project_thumbnails(
    source_found: &FoundAsset,
    source_graph: &DependencyGraph,
    source: &Source<'_>,
    reskate: &Source<'_>,
    donor_found: &FoundAsset,
    donor_bundle: &str,
    donor_superbundle: &str,
    cosmetic_name: &str,
    assets: &mut Vec<ProjectAsset>,
) -> Result<bool, Box<dyn Error>> {
    let source_small = read_source_thumbnail(
        source,
        &source_found.entry.toc,
        &source_found.entry.bundle,
        &source_found.document,
        "Thumbnail",
    )?;
    let source_large = read_source_thumbnail(
        source,
        &source_found.entry.toc,
        &source_found.entry.bundle,
        &source_found.document,
        "ThumbnailLarge",
    )?;
    let (Some(source_small), Some(source_large)) = (source_small, source_large) else {
        return Ok(false);
    };
    if !source_thumbnail_assets_are_exclusive(
        source_graph,
        &source_found.document.file_guid,
        &source_small,
        &source_large,
    ) {
        return Ok(false);
    }

    let donor_small = read_donor_thumbnail_template(
        reskate, &donor_found.entry.toc, donor_bundle, &donor_found.document, "Thumbnail",
    )?;
    let donor_large = read_donor_thumbnail_template(
        reskate, &donor_found.entry.toc, donor_bundle, &donor_found.document, "ThumbnailLarge",
    )?;
    let (Some(donor_small), Some(donor_large)) = (donor_small, donor_large) else {
        return Ok(false);
    };
    if source_small.picture.width != u32::from(donor_small.header.width)
        || source_small.picture.height != u32::from(donor_small.header.height)
        || source_large.picture.width != u32::from(donor_large.header.width)
        || source_large.picture.height != u32::from(donor_large.header.height) {
        return Ok(false);
    }

    let item_index = assets.iter()
        .position(|asset| asset.kind == 1 && asset.name.eq_ignore_ascii_case(&source_found.entry.name))
        .ok_or_else(|| format!("Project does not contain source item {}.", source_found.entry.name))?;
    let item_bundles = if assets[item_index].bundles.is_empty() {
        vec![donor_bundle.to_owned()]
    } else {
        assets[item_index].bundles.clone()
    };
    let mut item_document = ebx::read(&assets[item_index].data)?;
    if item_document.root_type != "DelMarBaseItemAsset" {
        return Ok(false);
    }

    let mut additions = Vec::new();
    let mut remove = BTreeSet::new();
    let mut used_slots = BTreeSet::new();
    for (field, suffix, picture, source_thumb, template) in [
        ("Thumbnail", "", &source_small.picture, &source_small, &donor_small),
        ("ThumbnailLarge", "_lrg", &source_large.picture, &source_large, &donor_large),
    ] {
        let item_slot = match external_import_slot(&item_document, field, "source item") {
            Ok(slot) => slot,
            Err(_) => return Ok(false),
        };
        if !used_slots.insert(item_slot) {
            return Ok(false);
        }
        let pixels = TextureEncoder::default()
            .encode_rgba8(TexFormat::Bc7, picture.width, picture.height, &picture.rgba)?;
        let texture_name = format!("thumbnail/tool/own_{cosmetic_name}{suffix}");
        let cdn_name = format!("thumbnail/cdn/img_own_{cosmetic_name}{suffix}");
        let rid = derived_resource_id(&texture_name);
        let mut texture_document = template.texture_document.clone();
        assign_project_document_identity(
            &mut texture_document,
            &texture_name,
            vec![("Resource", Value::Resource(rid))],
        )?;

        let mut mip_sizes = [0u32; 15];
        mip_sizes[0] = u32::try_from(pixels.len())?;
        let mut header = template.header.clone();
        header.chunk = derived_identity(&format!("{texture_name}/chunk"));
        header.mip_sizes = mip_sizes;
        header.chunk_size = u32::try_from(pixels.len())?;
        header.first_mip = 0;
        header.mip_count = 1;
        header.slices = 1;
        header.depth = 1;
        header.mip_block_offsets = [0; 2];
        header.unknown_20[0] = 0;
        header.unknown_20[1] = 1;

        let texture_import = ImportReference {
            file_guid: texture_document.file_guid,
            class_guid: texture_document.instances.first()
                .ok_or("Donor thumbnail texture has no instance")?.guid,
        };
        let mut cdn_document = template.cdn_document.clone();
        cdn_document.imports[template.cdn_ref_slot] = texture_import;
        assign_project_document_identity(
            &mut cdn_document,
            &cdn_name,
            vec![(
                "NameHash",
                Value::UInt(u64::from(frostbite_formats::djb2(&texture_name))),
            )],
        )?;
        let cdn_import = ImportReference {
            file_guid: cdn_document.file_guid,
            class_guid: cdn_document.instances.first()
                .ok_or("Donor thumbnail CDN has no instance")?.guid,
        };
        item_document.imports[item_slot] = cdn_import;

        additions.extend(make_texture_project_assets(
            &texture_name,
            texture_document,
            &header,
            &template.meta,
            &pixels,
            item_bundles.clone(),
            vec![donor_superbundle.to_owned()],
        )?);
        additions.push(make_document_project_asset(
            &cdn_name,
            cdn_document,
            &item_bundles,
            "reskate-cosmetic-addition:v1",
        )?);
        remove.insert((1, source_thumb.cdn_name.to_ascii_lowercase()));
        remove.insert((1, source_thumb.texture_name.to_ascii_lowercase()));
        remove.insert((2, source_thumb.texture_name.to_ascii_lowercase()));
        remove.insert((3, source_thumb.chunk_name.to_ascii_lowercase()));
    }

    let encoded_item = ebx::write(&item_document)?;
    ebx::read(&encoded_item)?;
    assets.retain(|asset| !remove.contains(&(asset.kind, asset.name.to_ascii_lowercase())));
    let item_asset = assets.iter_mut()
        .find(|asset| asset.kind == 1 && asset.name.eq_ignore_ascii_case(&source_found.entry.name))
        .ok_or_else(|| format!("Source item {} disappeared while replacing thumbnails.", source_found.entry.name))?;
    item_asset.data = encoded_item;
    assets.extend(additions);
    Ok(true)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceTextureReplacement {
    role: String,
    format: u32,
    width: u16,
    height: u16,
    levels: Vec<Vec<u8>>,
}

struct DonorTextureTemplate {
    import: ImportReference,
    document: Document,
    header: texture::TextureHeader,
    meta: [u8; 16],
}

fn assign_project_document_identity(
    document: &mut Document,
    name: &str,
    fields: Vec<(&str, Value)>,
) -> Result<(), Box<dyn Error>> {
    document.file_guid = derived_identity(&format!("{name}/file"));
    let instance = document.instances.first_mut()
        .ok_or_else(|| format!("Document {name} has no instance to assign an identity to."))?;
    instance.guid = derived_identity(&format!("{name}/instance"));
    let object = instance.object.as_mut()
        .ok_or_else(|| format!("Document {name} has no decoded first instance."))?;
    *object.field_mut("Name")
        .ok_or_else(|| format!("Document {name} has no Name field."))? =
        Value::Str(name.as_bytes().to_vec());
    for (field, value) in fields {
        *object.field_mut(field)
            .ok_or_else(|| format!("Document {name} has no {field} field."))? = value;
    }
    Ok(())
}

fn make_document_project_asset(
    name: &str,
    document: Document,
    bundles: &[String],
    user_data: &str,
) -> Result<ProjectAsset, Box<dyn Error>> {
    let data = ebx::write(&document)?;
    let checked = ebx::read(&data)?;
    if checked.file_guid != document.file_guid {
        return Err(format!("Generated EBX {name} failed its identity round trip.").into());
    }
    Ok(ProjectAsset {
        kind: 1,
        added: true,
        name: name.to_owned(),
        user_data: user_data.to_owned(),
        res_type: 0,
        res_rid: 0,
        res_meta: Vec::new(),
        id: document.file_guid,
        bundles: bundles.to_vec(),
        superbundles: Vec::new(),
        links: Vec::new(),
        range_start: 0,
        range_end: 0,
        logical_offset: 0,
        logical_size: 0,
        h32: 0,
        first_mip: -1,
        data,
    })
}

/// Create the EBX, Texture RES and pixel chunk directly as FBPROJECT assets.
/// The new chunk joins the target superbundle; no intermediate FBMOD is needed.
fn make_texture_project_assets(
    name: &str,
    document: Document,
    header: &texture::TextureHeader,
    meta: &[u8; 16],
    pixels: &[u8],
    bundles: Vec<String>,
    superbundles: Vec<String>,
) -> Result<Vec<ProjectAsset>, Box<dyn Error>> {
    let rid = document.instances.first()
        .and_then(|instance| instance.object.as_ref())
        .and_then(|object| object.field("Resource"))
        .and_then(|value| match value { Value::Resource(rid) => Some(*rid), _ => None })
        .ok_or_else(|| format!("Generated texture {name} has no Resource ID."))?;
    let mut assets = Vec::with_capacity(3);
    assets.push(make_document_project_asset(
        name, document.clone(), &bundles, "reskate-cosmetic-addition:v1",
    )?);
    assets.push(ProjectAsset {
        kind: 2,
        added: true,
        name: name.to_owned(),
        user_data: "reskate-cosmetic-addition:v1".to_owned(),
        res_type: TEXTURE,
        res_rid: rid,
        res_meta: meta.to_vec(),
        id: [0; 16],
        bundles: bundles.clone(),
        superbundles: Vec::new(),
        links: Vec::new(),
        range_start: 0,
        range_end: 0,
        logical_offset: 0,
        logical_size: 0,
        h32: 0,
        first_mip: -1,
        data: texture::write(header)?,
    });
    assets.push(ProjectAsset {
        kind: 3,
        added: true,
        name: guid_text(&header.chunk),
        user_data: "reskate-cosmetic-addition:v1".to_owned(),
        res_type: 0,
        res_rid: 0,
        res_meta: Vec::new(),
        id: header.chunk,
        bundles,
        superbundles,
        links: Vec::new(),
        range_start: 0,
        range_end: 0,
        logical_offset: 0,
        logical_size: u64::try_from(pixels.len())?,
        h32: project_asset_name_hash(name),
        first_mip: 0,
        data: pixels.to_vec(),
    });
    Ok(assets)
}

/// Map a texture asset's filename channel suffix to the canonical ReSkate texture role.
/// This deliberately ignores unknown suffixes rather than guessing from arbitrary filenames.
fn source_texture_role(path: &str) -> Option<String> {
    let normalized_path = path.replace(char::from(92), "/");
    let filename = normalized_path.rsplit('/').next()?;
    let stem = filename.rsplit_once('.').map_or(filename, |(stem, _)| stem);
    let (_, suffix) = stem.rsplit_once('_')?;
    let role = match suffix.to_ascii_lowercase().as_str() {
        // Colour/albedo channels.
        "co" | "color" | "colour" | "albedo" | "diff" | "diffuse" | "d" | "basecolor" => "co",
        // Normal channels.
        "n" | "nm" | "nrm" | "norm" | "normal" => "n",
        // Material/mask channels.
        "m" | "msk" | "mask" | "material" => "m",
        // Scalar surface channels.
        "r" | "rough" | "roughness" => "r",
        "s" | "sp" | "spec" | "specular" => "s",
        "ao" | "occlusion" | "ambientocclusion" => "ao",
        "mt" | "metal" | "metallic" => "metal",
        "e" | "em" | "emit" | "emissive" | "emission" => "em",
        "a" | "alpha" | "opacity" => "a",
        "orm" | "rma" | "mra" => "orm",
        _ => return None,
    };
    Some(role.to_owned())
}

/// Resolve a graph EBX node back to the indexed source document.
/// Graph GUIDs are formatted for display, so convert them back to the EBX field byte order.
fn read_graph_ebx(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    node: &GraphNode,
) -> Result<(Listed, Document), Box<dyn Error>> {
    if node.kind != "ebx" || node.status != "present" {
        return Err(format!("Graph node {} is not a present EBX asset.", node.id).into());
    }
    let guid_text = node.file_guid.as_deref()
        .ok_or_else(|| format!("Graph EBX node {} has no file GUID.", node.id))?;
    let (_, file_guid) = guid_byte_orders(guid_text)?;
    let mut cache = HashMap::new();
    let Some((location, document)) =
        cached_document_by_guid(source, source_index, &file_guid, &mut cache)?
    else {
        return Err(format!(
            "Could not resolve graph EBX {} ({guid_text}) in the source index.",
            node.path.as_deref().unwrap_or(&node.id),
        ).into());
    };
    if let Some(path) = node.path.as_deref() {
        if !location.entry.name.eq_ignore_ascii_case(path) {
            return Err(format!(
                "Graph EBX {} resolved to {}, which does not match its recorded path.",
                path, location.entry.name,
            ).into());
        }
    }
    if let Some(root_type) = node.root_type.as_deref() {
        if document.root_type != root_type {
            return Err(format!(
                "Graph EBX {} resolved to root type {}, expected {}.",
                location.entry.name, document.root_type, root_type,
            ).into());
        }
    }
    Ok((location.entry, document))
}

fn read_source_texture_replacement(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    node: &GraphNode,
) -> Result<Option<SourceTextureReplacement>, Box<dyn Error>> {
    let Some(path) = node.path.as_deref() else { return Ok(None) };
    let Some(role) = source_texture_role(path) else { return Ok(None) };
    let (entry, document) = read_graph_ebx(source, source_index, node)?;
    if !matches!(document.root_type.as_str(), "TextureAsset" | "TextureArrayAsset") {
        return Ok(None);
    }
    let Some(rid) = document.instances.first()
        .and_then(|instance| instance.object.as_ref())
        .and_then(|object| object.field("Resource"))
        .and_then(|value| match value { Value::Resource(rid) => Some(rid.to_owned()), _ => None })
    else {
        return Ok(None);
    };
    let Some(resource_location) = source_index.by_resource_id.get(&rid)
        .and_then(|rows| rows.iter().find(|row| row.entry.resource_type == Some(TEXTURE)))
    else {
        return Ok(None);
    };
    let resource = source.resource(
        &resource_location.entry.toc,
        &resource_location.entry.bundle,
        rid,
    )?;
    if resource.rtype != TEXTURE {
        return Ok(None);
    }
    let header = texture::read(&resource.bytes)?;
    if header.slices != 1 || header.depth != 1 || header.first_mip != 0
        || texture::block(header.format).is_none() {
        return Ok(None);
    }
    let mip_count = usize::from(header.mip_count);
    if mip_count == 0 || mip_count > header.mip_sizes.len() {
        return Ok(None);
    }
    let total = header.mip_sizes[..mip_count].iter()
        .try_fold(0usize, |sum, size| sum.checked_add(usize::try_from(*size).ok()?))
        .ok_or_else(|| format!("{} mip-chain size overflows.", entry.name))?;
    let bundle = source.bundle(&resource_location.entry.toc, &resource_location.entry.bundle)?;
    let (file, decoded_size) = bundle.chunk(source, &header.chunk)?;
    let pixels = source.payload(file, decoded_size)?;
    if pixels.len() != total {
        return Err(format!(
            "{} has {} pixel bytes, but its one-slice mip chain requires {total}.",
            entry.name, pixels.len()
        ).into());
    }
    let mut levels = Vec::with_capacity(mip_count);
    let mut at = 0usize;
    for size in &header.mip_sizes[..mip_count] {
        let length = usize::try_from(*size)?;
        levels.push(pixels[at..at + length].to_vec());
        at += length;
    }
    Ok(Some(SourceTextureReplacement {
        role,
        format: header.format,
        width: header.width,
        height: header.height,
        levels,
    }))
}

fn read_donor_texture_template(
    reskate: &Source<'_>,
    donor_toc: &str,
    donor_bundle: &str,
    entry: &EbxEntry,
    import: ImportReference,
) -> Result<Option<DonorTextureTemplate>, Box<dyn Error>> {
    let document = reskate.read_ebx(entry)?;
    if !matches!(document.root_type.as_str(), "TextureAsset" | "TextureArrayAsset") {
        return Ok(None);
    }
    if !document.instances.iter().any(|instance| {
        instance.exported && instance.guid == import.class_guid
    }) {
        return Err(format!(
            "Donor preset import for {} uses class GUID {}, but the texture document has no matching export.",
            entry.name, guid_text(&import.class_guid),
        ).into());
    }
    let Some(rid) = document.instances.first()
        .and_then(|instance| instance.object.as_ref())
        .and_then(|object| object.field("Resource"))
        .and_then(|value| match value { Value::Resource(rid) => Some(*rid), _ => None })
    else {
        return Ok(None);
    };
    let resource = match reskate.resource(donor_toc, donor_bundle, rid) {
        Ok(resource) if resource.rtype == TEXTURE => resource,
        _ => return Ok(None),
    };
    let header = texture::read(&resource.bytes)?;
    if texture::block(header.format).is_none() {
        return Ok(None);
    }
    Ok(Some(DonorTextureTemplate {
        import,
        document,
        header,
        meta: resource.meta,
    }))
}

/// Collect the actual TextureAsset templates imported by the selected ReSkate donor's
/// appearance presets. A role with two different import identities remains ambiguous.
fn donor_texture_templates(
    reskate: &Source<'_>,
    donor_graph: &DependencyGraph,
    donor_toc: &str,
    donor_bundle: &str,
) -> Result<BTreeMap<String, DonorTextureTemplate>, Box<dyn Error>> {
    let bundle_index = reskate.ebx_index(donor_toc, donor_bundle)?;
    let mut by_role: BTreeMap<String, DonorTextureTemplate> = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();

    for preset_node in donor_graph.nodes.iter()
        .filter(|node| node.root_type.as_deref() == Some("AppearanceShaderExpressionPreset")) {
        let Some(file_guid_text) = preset_node.file_guid.as_deref() else { continue };
        let file_guid = guid_byte_orders(file_guid_text)?.1;
        let Some(preset_entry) = bundle_index.get(&file_guid) else { continue };
        let preset = reskate.read_ebx(preset_entry)?;
        if preset.root_type != "AppearanceShaderExpressionPreset" {
            return Err(format!("Donor preset {} resolved to unexpected type {}.", preset_entry.name, preset.root_type).into());
        }
        for import in &preset.imports {
            let Some(texture_entry) = bundle_index.get(&import.file_guid) else { continue };
            let Some(role) = source_texture_role(&texture_entry.name) else { continue };
            if ambiguous.contains(&role) { continue; }
            let Some(template) = read_donor_texture_template(
                reskate, donor_toc, donor_bundle, texture_entry, *import,
            )? else {
                continue;
            };
            if let Some(previous) = by_role.get(&role) {
                if previous.import != *import {
                    by_role.remove(&role);
                    ambiguous.insert(role);
                }
            } else {
                by_role.insert(role, template);
            }
        }
    }
    Ok(by_role)
}

fn make_replacement_texture_assets(
    name: &str,
    template: &DonorTextureTemplate,
    replacement: &SourceTextureReplacement,
    bundles: Vec<String>,
    donor_superbundle: &str,
) -> Result<(ImportReference, Vec<ProjectAsset>), Box<dyn Error>> {
    let block = texture::block(replacement.format)
        .ok_or_else(|| format!("Texture role {} uses unsupported format {}.", replacement.role, replacement.format))?;
    if replacement.levels.is_empty() || replacement.levels.len() > 15 {
        return Err(format!("Texture role {} has {} mip levels.", replacement.role, replacement.levels.len()).into());
    }
    let chain = texture::chain(
        block,
        u32::from(replacement.width),
        u32::from(replacement.height),
        u8::try_from(replacement.levels.len())?,
    ).ok_or_else(|| format!("Texture role {} has an invalid mip chain.", replacement.role))?;
    if chain.len() != replacement.levels.len()
        || chain.iter().zip(&replacement.levels).any(|(expected, level)| usize::try_from(*expected).ok() != Some(level.len())) {
        return Err(format!("Texture role {} has mip payload sizes that do not match its dimensions and format.", replacement.role).into());
    }

    let rid = derived_resource_id(name);
    let mut document = template.document.clone();
    assign_project_document_identity(
        &mut document,
        name,
        vec![
            ("Resource", Value::Resource(rid)),
            ("AuthoredWidth", Value::UInt(u64::from(replacement.width))),
            ("AuthoredHeight", Value::UInt(u64::from(replacement.height))),
        ],
    )?;

    let mut mip_sizes = [0u32; 15];
    for (target, level) in mip_sizes.iter_mut().zip(&replacement.levels) {
        *target = u32::try_from(level.len())?;
    }
    let mut header = template.header.clone();
    header.format = replacement.format;
    header.width = replacement.width;
    header.height = replacement.height;
    header.depth = 1;
    header.slices = 1;
    header.mip_count = u8::try_from(replacement.levels.len())?;
    header.first_mip = 0;
    header.chunk = derived_identity(&format!("{name}/chunk"));
    header.mip_sizes = mip_sizes;
    header.chunk_size = mip_sizes.iter().try_fold(0u32, |sum, size| sum.checked_add(*size))
        .ok_or("Generated texture mip chain exceeds u32")?;
    header.mip_block_offsets = [0; 2];
    header.unknown_20[0] = 0;
    header.unknown_20[1] = header.mip_count;

    let import = ImportReference {
        file_guid: document.file_guid,
        class_guid: document.instances.first()
            .ok_or_else(|| format!("Generated texture {name} has no instance."))?.guid,
    };
    let pixels: Vec<u8> = replacement.levels.iter().flatten().copied().collect();
    let assets = make_texture_project_assets(
        name,
        document,
        &header,
        &template.meta,
        &pixels,
        bundles,
        vec![donor_superbundle.to_owned()],
    )?;
    Ok((import, assets))
}

/// Redirect the source appearance presets directly to newly generated texture
/// assets made from ReSkate's texture templates and source texture pixels.
fn rewire_presets_to_donor_textures(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    source_graph: &DependencyGraph,
    reskate: &Source<'_>,
    donor_graph: &DependencyGraph,
    donor_toc: &str,
    donor_bundle: &str,
    donor_superbundle: &str,
    cosmetic_name: &str,
    assets: &mut Vec<ProjectAsset>,
) -> Result<(BTreeSet<String>, BTreeSet<String>, Vec<String>), Box<dyn Error>> {
    let donor_templates = donor_texture_templates(reskate, donor_graph, donor_toc, donor_bundle)?;
    if donor_templates.is_empty() {
        return Ok((BTreeSet::new(), BTreeSet::new(), Vec::new()));
    }

    let nodes_by_id: HashMap<&str, &GraphNode> = source_graph.nodes.iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let source_ap_ids: BTreeSet<String> = source_graph.nodes.iter()
        .filter(|node| node.root_type.as_deref() == Some("AppearanceShaderExpressionPreset"))
        .map(|node| node.id.clone())
        .collect();

    let mut candidates: BTreeMap<String, Vec<(String, SourceTextureReplacement)>> = BTreeMap::new();
    let mut source_role_by_node: HashMap<String, String> = HashMap::new();
    for edge in source_graph.edges.iter().filter(|edge| {
        source_ap_ids.contains(&edge.from) && edge.kind == "EBXImport"
    }) {
        let Some(node) = nodes_by_id.get(edge.to.as_str()).copied() else { continue };
        if node.kind != "ebx"
            || !matches!(node.root_type.as_deref(), Some("TextureAsset" | "TextureArrayAsset")) {
            continue;
        }
        let Some(path) = node.path.as_deref() else { continue };
        let Some(role) = source_texture_role(path) else { continue };
        source_role_by_node.insert(node.id.clone(), role.clone());
        if let Some(replacement) = read_source_texture_replacement(source, source_index, node)? {
            candidates.entry(role).or_default().push((node.id.clone(), replacement));
        }
    }

    let mut replacements_by_role = BTreeMap::new();
    let mut unambiguous_source_nodes = BTreeSet::new();
    for (role, rows) in candidates {
        if !donor_templates.contains_key(&role) { continue; }
        let Some((_, first)) = rows.first() else { continue };
        if rows.iter().any(|(_, replacement)| replacement != first) { continue; }
        replacements_by_role.insert(role, first.clone());
        unambiguous_source_nodes.extend(rows.into_iter().map(|(node_id, _)| node_id));
    }
    if unambiguous_source_nodes.is_empty() {
        return Ok((BTreeSet::new(), BTreeSet::new(), Vec::new()));
    }

    let mut project_ap_by_id = BTreeMap::new();
    for asset in assets.iter().filter(|asset| asset.kind == 1) {
        let document = ebx::read(&asset.data)?;
        if document.root_type == "AppearanceShaderExpressionPreset" {
            project_ap_by_id.insert(ebx_node_id(&document.file_guid), (asset.name.clone(), asset.bundles.clone(), asset.user_data.clone()));
        }
    }

    let mut role_bundles: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut role_directories: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in source_graph.edges.iter().filter(|edge| {
        source_ap_ids.contains(&edge.from) && unambiguous_source_nodes.contains(&edge.to)
    }) {
        let Some(role) = source_role_by_node.get(&edge.to) else { continue };
        let Some((preset_path, bundles, _)) = project_ap_by_id.get(&edge.from) else { continue };
        let directory = preset_path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned();
        role_directories.entry(role.clone()).or_default().insert(directory);
        role_bundles.entry(role.clone()).or_default().extend(bundles.iter().cloned());
    }

    let mut imports_by_role = BTreeMap::new();
    let mut additions = Vec::new();
    let mut created_names = Vec::new();
    for (role, replacement) in &replacements_by_role {
        let Some(directories) = role_directories.get(role) else { continue };
        if directories.len() != 1 { continue; }
        let directory = directories.iter().next().unwrap();
        let name = if directory.is_empty() {
            format!("{cosmetic_name}_{role}")
        } else {
            format!("{directory}/{cosmetic_name}_{role}")
        };
        let mut bundles: Vec<String> = role_bundles.get(role).into_iter().flatten().cloned().collect();
        bundles.sort();
        bundles.dedup();
        if bundles.is_empty() { bundles.push(donor_bundle.to_owned()); }
        let template = donor_templates.get(role).ok_or("Donor texture template disappeared")?;
        let (import, mut new_assets) = make_replacement_texture_assets(
            &name, template, replacement, bundles, donor_superbundle,
        )?;
        imports_by_role.insert(role.clone(), import);
        additions.append(&mut new_assets);
        created_names.push(name);
    }

    let mut rewired_source_texture_nodes = BTreeSet::new();
    let mut modified_preset_nodes = BTreeSet::new();
    for asset in assets.iter_mut().filter(|asset| asset.kind == 1) {
        let mut document = ebx::read(&asset.data)?;
        if document.root_type != "AppearanceShaderExpressionPreset" { continue; }
        let preset_node_id = ebx_node_id(&document.file_guid);
        if !source_ap_ids.contains(&preset_node_id) { continue; }
        let mut changed = false;
        for import in &mut document.imports {
            let texture_node_id = ebx_node_id(&import.file_guid);
            let Some(role) = source_role_by_node.get(&texture_node_id) else { continue };
            if !unambiguous_source_nodes.contains(&texture_node_id) { continue; }
            let Some(new_import) = imports_by_role.get(role) else { continue };
            *import = *new_import;
            rewired_source_texture_nodes.insert(texture_node_id);
            changed = true;
        }
        if changed {
            asset.data = ebx::write(&document)?;
            modified_preset_nodes.insert(preset_node_id);
        }
    }
    assets.extend(additions);
    Ok((rewired_source_texture_nodes, modified_preset_nodes, created_names))
}

fn repair_appearance_preset_assets(
    assets: &mut [ProjectAsset],
) -> Result<Vec<(String, usize)>, Box<dyn Error>> {
    let mut repaired = Vec::new();
    for asset in assets.iter_mut().filter(|asset| asset.kind == 1) {
        let mut document = ebx::read(&asset.data)?;
        if document.root_type != "AppearanceShaderExpressionPreset" { continue; }
        let bad_slots: Vec<u32> = document.boxed_values.iter()
            .filter(|boxed| FieldType::from_bits((boxed.encoded_type >> 5) & 0x1f) == FieldType::Pointer)
            .map(|boxed| boxed.offset)
            .filter(|offset| {
                document.import_offsets.contains(offset)
                    && document.type_info_offsets.contains(offset)
                    && usize::try_from(*offset).ok()
                        .and_then(|at| document.payload.get(at..at.saturating_add(4)))
                        .is_some_and(|bytes| {
                            let raw = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                            raw & 1 == 1
                                && usize::try_from(raw >> 1).is_ok_and(|index| index < document.imports.len())
                        })
            })
            .collect();
        if bad_slots.is_empty() { continue; }
        document.type_info_offsets.retain(|offset| !bad_slots.contains(offset));
        asset.data = ebx::write(&document)?;
        repaired.push((asset.name.clone(), bad_slots.len()));
    }
    Ok(repaired)
}

fn remove_redirected_source_texture_dependencies(
    assets: &mut Vec<ProjectAsset>,
    graph: &DependencyGraph,
    rewired_texture_nodes: &BTreeSet<String>,
    modified_preset_nodes: &BTreeSet<String>,
) {
    let incoming = |id: &str| graph.edges.iter().filter(|edge| edge.to == id).collect::<Vec<_>>();
    let removable_ebx: BTreeSet<String> = rewired_texture_nodes.iter().filter(|id| {
        let edges = incoming(id);
        !edges.is_empty() && edges.iter().all(|edge| {
            edge.kind == "EBXImport" && modified_preset_nodes.contains(&edge.from)
        })
    }).cloned().collect();

    let removable_resources: BTreeSet<String> = graph.nodes.iter()
        .filter(|node| node.kind == "resource")
        .filter(|node| {
            let edges = incoming(&node.id);
            !edges.is_empty() && edges.iter().all(|edge| removable_ebx.contains(&edge.from))
        })
        .map(|node| node.id.clone())
        .collect();
    let removable_chunks: BTreeSet<String> = graph.nodes.iter()
        .filter(|node| node.kind == "chunk")
        .filter(|node| {
            let edges = incoming(&node.id);
            !edges.is_empty() && edges.iter().all(|edge| removable_resources.contains(&edge.from))
        })
        .map(|node| node.id.clone())
        .collect();

    let ebx_paths: BTreeSet<String> = graph.nodes.iter()
        .filter(|node| removable_ebx.contains(&node.id))
        .filter_map(|node| node.path.as_deref())
        .map(str::to_ascii_lowercase)
        .collect();
    let resources: BTreeSet<(u64, u32)> = graph.nodes.iter()
        .filter(|node| removable_resources.contains(&node.id))
        .filter_map(|node| Some((
            u64::from_str_radix(node.resource_id.as_deref()?.trim_start_matches("0x"), 16).ok()?,
            u32::from_str_radix(node.resource_type.as_deref()?.trim_start_matches("0x"), 16).ok()?,
        )))
        .collect();
    let chunks: BTreeSet<String> = graph.nodes.iter()
        .filter(|node| removable_chunks.contains(&node.id))
        .filter_map(|node| node.chunk_guid.as_deref())
        .map(str::to_ascii_lowercase)
        .collect();

    assets.retain(|asset| match asset.kind {
        1 => !ebx_paths.contains(&asset.name.to_ascii_lowercase()),
        2 => !resources.contains(&(asset.res_rid, asset.res_type)),
        3 => !chunks.contains(&asset.name.to_ascii_lowercase()),
        _ => true,
    });
}

/// Source and ReSkate MeshSets address the default render skeleton by bone index.
/// Copying a skinned MeshSet is safe only when the stored bone tables and bind poses match.
fn read_unique_skeleton(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
) -> Result<Document, Box<dyn Error>> {
    const NAME: &str = "characters/maincharacters/common/animbase/animbase_default_renderskeleton";
    let locations = index.by_name.get(NAME)
        .ok_or_else(|| format!("The default render skeleton {NAME} is missing."))?;
    let mut documents: BTreeMap<[u8; 16], Document> = BTreeMap::new();
    for location in locations {
        let bytes = source.payload(location.entry.file, usize::try_from(location.entry.size)?)?;
        let document = ebx::read(&bytes)?;
        if document.root_type == "SkeletonAsset" {
            documents.entry(document.file_guid).or_insert(document);
        }
    }
    if documents.len() != 1 {
        return Err(format!("Expected one distinct default render SkeletonAsset, found {}.", documents.len()).into());
    }
    Ok(documents.into_values().next().unwrap())
}


struct PendingMeshSection {
    lod_index: usize,
    section_index: usize,
    chunk_index: usize,
    layout: meshset::Section,
    old_bones: Vec<u16>,
    entity: primase_core::Entity,
}

#[derive(Clone, Copy)]
struct BoneBoundsAccumulator {
    min: [f32; 3],
    max: [f32; 3],
}

impl BoneBoundsAccumulator {
    fn new(point: [f32; 3]) -> Self {
        Self { min: point, max: point }
    }

    fn include(&mut self, point: [f32; 3]) {
        for axis in 0..3 {
            self.min[axis] = self.min[axis].min(point[axis]);
            self.max[axis] = self.max[axis].max(point[axis]);
        }
    }
}

fn parent_joint_name(skeleton: &Skeleton, joint: &primase_core::Joint) -> Option<String> {
    joint.parent.and_then(|parent| {
        skeleton.joints.iter()
            .find(|candidate| candidate.id == parent)
            .map(|candidate| candidate.name.clone())
    })
}

/// Match render joints by name and parent name. A matching name alone is not sufficient:
/// a bone that moved to a different branch is not a safe skinning correspondence.
fn render_joint_pairs(
    source: &Skeleton,
    target: &Skeleton,
) -> Result<BTreeMap<JointId, JointId>, Box<dyn Error>> {
    let mut target_by_key = BTreeMap::<(String, Option<String>), Vec<JointId>>::new();
    for joint in &target.joints {
        target_by_key
            .entry((joint.name.clone(), parent_joint_name(target, joint)))
            .or_default()
            .push(joint.id);
    }

    let mut pairs = BTreeMap::new();
    let mut used_targets = BTreeSet::new();
    for joint in &source.joints {
        let key = (joint.name.clone(), parent_joint_name(source, joint));
        let Some(candidates) = target_by_key.get(&key) else {
            continue;
        };
        if candidates.len() != 1 {
            return Err(format!(
                "Render bone {:?} has {} target matches with the same parent; refusing an ambiguous retarget.",
                joint.name,
                candidates.len(),
            ).into());
        }
        let target_joint = candidates[0];
        if !used_targets.insert(target_joint) {
            return Err(format!(
                "More than one source render bone maps to target bone {:?}.",
                joint.name,
            ).into());
        }
        pairs.insert(joint.id, target_joint);
    }

    if pairs.is_empty() {
        return Err("Source and ReSkate render skeletons have no unambiguous bone-name and parent matches.".into());
    }
    Ok(pairs)
}

/// Resolve a source joint to its direct target match, or its nearest mapped ancestor.
/// This mirrors RetargetSkin's UnmappedJoints::Ancestor policy for MeshSet-level bone tables.
fn mapped_target_joint(
    source_joint: JointId,
    source: &Skeleton,
    pairs: &BTreeMap<JointId, JointId>,
) -> Result<JointId, Box<dyn Error>> {
    let mut current = Some(source_joint);
    while let Some(joint_id) = current {
        if let Some(target) = pairs.get(&joint_id) {
            return Ok(*target);
        }
        current = source.joints.iter()
            .find(|joint| joint.id == joint_id)
            .and_then(|joint| joint.parent);
    }
    Err(format!(
        "Source render bone {:?} has no mapped ancestor; its skin cannot be transferred to ReSkate.",
        source_joint,
    ).into())
}

fn put_mesh_f32(bytes: &mut [u8], at: usize, value: f32, what: &str) -> Result<(), Box<dyn Error>> {
    if !value.is_finite() {
        return Err(format!("{what} contains a non-finite value.").into());
    }
    bytes.get_mut(at..at + 4)
        .ok_or_else(|| format!("{what} write at {at:#x} is outside the record"))?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn write_mesh_element(
    chunk: &mut [u8],
    section: &meshset::Section,
    usage: u8,
    data: &[u8],
) -> Result<(), Box<dyn Error>> {
    let element = section.decl.element(usage)
        .ok_or_else(|| format!("{} has no vertex element with usage {usage}.", section.name))?;
    let size = meshset::format::size(element.format)
        .ok_or_else(|| format!("{} usage {usage} has unknown format {}.", section.name, element.format))?;
    let vertices = usize::try_from(section.vertices)?;
    if data.len() != vertices.checked_mul(size).ok_or("Vertex element size overflow")? {
        return Err(format!(
            "{} usage {usage} has {} output bytes for {vertices} vertices of {size} bytes.",
            section.name, data.len(),
        ).into());
    }
    let stream = usize::from(element.stream);
    let stride = usize::from(*section.decl.strides.get(stream)
        .ok_or_else(|| format!("{} usage {usage} names missing stream {stream}.", section.name))?);
    let prior_stride: usize = section.decl.strides[..stream]
        .iter().map(|stride| usize::from(*stride)).sum();
    let start = usize::try_from(section.vertex_offset)?
        .checked_add(prior_stride.checked_mul(vertices).ok_or("Vertex stream offset overflow")?)
        .and_then(|offset| offset.checked_add(usize::from(element.offset)))
        .ok_or("Vertex element offset overflow")?;

    for vertex in 0..vertices {
        let src = vertex * size;
        let dst = start.checked_add(vertex.checked_mul(stride).ok_or("Vertex stride overflow")?)
            .ok_or("Vertex offset overflow")?;
        chunk.get_mut(dst..dst + size)
            .ok_or_else(|| format!("{} usage {usage} vertex {vertex} exceeds its geometry chunk.", section.name))?
            .copy_from_slice(&data[src..src + size]);
    }
    Ok(())
}

fn encode_retargeted_positions(
    section: &meshset::Section,
    positions: &[[f32; 3]],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let element = section.decl.element(meshset::usage::POSITION)
        .ok_or_else(|| format!("{} has no position element.", section.name))?;
    let mut bytes = Vec::with_capacity(positions.len() * meshset::format::size(element.format).unwrap_or(0));
    match element.format {
        meshset::format::HALF4 => {
            for position in positions {
                for value in [position[0], position[1], position[2], 1.0] {
                    if !value.is_finite() {
                        return Err(format!("{} has a non-finite retargeted position.", section.name).into());
                    }
                    bytes.extend_from_slice(&half::f16::from_f32(value).to_bits().to_le_bytes());
                }
            }
        }
        meshset::format::FLOAT3 => {
            for position in positions {
                for value in position {
                    if !value.is_finite() {
                        return Err(format!("{} has a non-finite retargeted position.", section.name).into());
                    }
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        format => {
            return Err(format!(
                "{} stores positions in unsupported format {format}; refusing to rewrite its geometry.",
                section.name,
            ).into());
        }
    }
    Ok(bytes)
}

fn quantize_skin_weights(weights: [f32; 4], section: &str, vertex: usize) -> Result<[u8; 4], Box<dyn Error>> {
    if weights.iter().any(|weight| !weight.is_finite() || *weight < 0.0) {
        return Err(format!("{section} vertex {vertex} has invalid retargeted skin weights.").into());
    }
    let sum: f64 = weights.iter().map(|weight| f64::from(*weight)).sum();
    if sum <= 1.0e-8 {
        return Ok([0; 4]);
    }

    let scaled: [f64; 4] = weights.map(|weight| f64::from(weight) * 255.0 / sum);
    let mut result = [0u8; 4];
    let mut fractions = [(0usize, 0.0f64); 4];
    let mut used = 0u32;
    for index in 0..4 {
        let floor = scaled[index].floor().clamp(0.0, 255.0) as u32;
        result[index] = u8::try_from(floor)?;
        used += floor;
        fractions[index] = (index, scaled[index] - f64::from(floor));
    }
    fractions.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let remaining = 255u32.saturating_sub(used);
    for &(index, _) in fractions.iter().take(usize::try_from(remaining)?) {
        result[index] = result[index].saturating_add(1);
    }
    Ok(result)
}

fn encode_retargeted_skin(
    section: &meshset::Section,
    primitive: &Primitive,
    palette_len: usize,
) -> Result<(Vec<u8>, Vec<u8>, Vec<[f32; 4]>), Box<dyn Error>> {
    let joints = match primitive.streams.get(&Semantic::Joints(0)) {
        Some(Stream::U8x4(values)) => values.iter().map(|row| row.map(u16::from)).collect::<Vec<_>>(),
        Some(Stream::U16x4(values)) => values.clone(),
        other => return Err(format!("{} retarget produced unsupported blend indices: {other:?}.", section.name).into()),
    };
    let weights = match primitive.streams.get(&Semantic::Weights(0)) {
        Some(Stream::F32x4(values)) => values.clone(),
        other => return Err(format!("{} retarget produced unsupported blend weights: {other:?}.", section.name).into()),
    };
    if primitive.streams.keys().any(|semantic| matches!(*semantic, Semantic::Joints(1..) | Semantic::Weights(1..))) {
        return Err(format!("{} retarget requires more than four influences per vertex; its stored declaration has one set.", section.name).into());
    }
    if joints.len() != weights.len() || joints.len() != usize::try_from(section.vertices)? {
        return Err(format!("{} retargeted joint/weight stream counts do not match its vertex count.", section.name).into());
    }

    let mut joint_bytes = Vec::with_capacity(joints.len() * 8);
    let mut weight_bytes = Vec::with_capacity(weights.len() * 4);
    for (vertex, (joint_row, weight_row)) in joints.iter().zip(&weights).enumerate() {
        for &slot in joint_row {
            if usize::from(slot) >= palette_len {
                return Err(format!(
                    "{} vertex {vertex} names palette slot {slot}, but the retargeted palette has {palette_len} bones.",
                    section.name,
                ).into());
            }
            joint_bytes.extend_from_slice(&slot.to_le_bytes());
        }
        weight_bytes.extend_from_slice(&quantize_skin_weights(*weight_row, &section.name, vertex)?);
    }
    Ok((joint_bytes, weight_bytes, weights))
}

fn encode_retargeted_tangents(
    section: &meshset::Section,
    primitive: &Primitive,
) -> Result<Option<Vec<u8>>, Box<dyn Error>> {
    if section.decl.element(meshset::usage::TANGENT_SPACE).is_none() {
        return Ok(None);
    }
    let normals = match primitive.streams.get(&Semantic::Normal) {
        Some(Stream::F32x3(values)) => values,
        _ => return Err(format!("{} has a tangent frame but no retargeted normal stream.", section.name).into()),
    };
    let tangents = match primitive.streams.get(&Semantic::Tangent(0)) {
        Some(Stream::F32x4(values)) => values,
        _ => return Err(format!("{} has a tangent frame but no retargeted tangent stream.", section.name).into()),
    };
    if normals.len() != tangents.len() || normals.len() != usize::try_from(section.vertices)? {
        return Err(format!("{} retargeted tangent stream counts do not match its vertex count.", section.name).into());
    }
    let mut bytes = Vec::with_capacity(normals.len() * 4);
    for (normal, tangent_) in normals.iter().zip(tangents) {
        let encoded = tangent::encode(*normal, [tangent_[0], tangent_[1], tangent_[2]], tangent_[3])
            .ok_or_else(|| format!("{} contains a degenerate retargeted tangent frame.", section.name))?;
        bytes.extend_from_slice(&encoded);
    }
    Ok(Some(bytes))
}

fn update_section_bounds(
    section: &mut meshset::Section,
    positions: &[[f32; 3]],
) -> Result<(), Box<dyn Error>> {
    let Some(first) = positions.first() else {
        return Err(format!("{} has no vertices after retarget.", section.name).into());
    };
    let mut min = *first;
    let mut max = *first;
    for position in positions.iter().skip(1) {
        if position.iter().any(|value| !value.is_finite()) {
            return Err(format!("{} has a non-finite retargeted position.", section.name).into());
        }
        for axis in 0..3 {
            min[axis] = min[axis].min(position[axis]);
            max[axis] = max[axis].max(position[axis]);
        }
    }
    for axis in 0..3 {
        put_mesh_f32(&mut section.record, 0x150 + axis * 4, min[axis], "MeshSet section bounds")?;
        put_mesh_f32(&mut section.record, 0x160 + axis * 4, max[axis], "MeshSet section bounds")?;
    }
    put_mesh_f32(&mut section.record, 0x15c, 0.0, "MeshSet section bounds")?;
    put_mesh_f32(&mut section.record, 0x16c, 0.0, "MeshSet section bounds")?;
    Ok(())
}


fn update_section_measures(
    section: &mut meshset::Section,
    primitive: &Primitive,
) -> Result<(), Box<dyn Error>> {
    let Some(Stream::F32x2(uv)) = primitive.streams.get(&Semantic::TexCoord(0)) else {
        return Ok(());
    };
    let positions = match primitive.streams.get(&Semantic::Position) {
        Some(Stream::F32x3(values)) => values.clone(),
        _ => return Err(format!("{} has no positions for its updated MeshSet measures.", section.name).into()),
    };
    // Surface area and UV density do not depend on the frame streams. Supply
    // placeholders when a valid skinned section has no stored tangent frame.
    let normals = match primitive.streams.get(&Semantic::Normal) {
        Some(Stream::F32x3(values)) => values.to_vec(),
        _ => vec![[0.0; 3]; positions.len()],
    };
    let tangents = match primitive.streams.get(&Semantic::Tangent(0)) {
        Some(Stream::F32x4(values)) => values.to_vec(),
        _ => vec![[0.0; 4]; positions.len()],
    };
    let indices = primitive.indices.as_ref()
        .ok_or_else(|| format!("{} has no indices for its updated MeshSet measures.", section.name))?;
    if indices.len() % 3 != 0 {
        return Err(format!("{} has a non-triangle index count after retarget.", section.name).into());
    }
    let triangles = indices.chunks_exact(3)
        .map(|triangle| [triangle[0], triangle[1], triangle[2]])
        .collect();
    let part = frostbite_formats::rigid::Part {
        material: section.name.clone(),
        key: section.key,
        slot: 0,
        positions,
        normals,
        tangents,
        uv: uv.to_vec(),
        triangles,
    };
    let measures = frostbite_formats::rigid::measure(&part)?;
    put_mesh_f32(&mut section.record, 0x14c, measures.area, "MeshSet section surface area")?;
    put_mesh_f32(&mut section.record, 0x58, measures.uv_density, "MeshSet section UV density")?;
    Ok(())
}

fn update_meshset_bounds(mesh: &mut meshset::MeshSet) -> Result<(), Box<dyn Error>> {
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    let mut any = false;
    for section in mesh.lods.iter().flat_map(|lod| &lod.sections) {
        for axis in 0..3 {
            let read = |at: usize| -> Result<f32, Box<dyn Error>> {
                let raw: [u8; 4] = section.record.get(at..at + 4)
                    .ok_or("MeshSet section bounds are truncated")?
                    .try_into()?;
                Ok(f32::from_le_bytes(raw))
            };
            min[axis] = min[axis].min(read(0x150 + axis * 4)?);
            max[axis] = max[axis].max(read(0x160 + axis * 4)?);
        }
        any = true;
    }
    if !any {
        return Ok(());
    }
    for axis in 0..3 {
        put_mesh_f32(&mut mesh.header, 0x10 + axis * 4, min[axis], "MeshSet bounds")?;
        put_mesh_f32(&mut mesh.header, 0x20 + axis * 4, max[axis], "MeshSet bounds")?;
    }
    put_mesh_f32(&mut mesh.header, 0x1c, 0.0, "MeshSet bounds")?;
    put_mesh_f32(&mut mesh.header, 0x2c, 0.0, "MeshSet bounds")?;
    Ok(())
}

fn apply_bone_transform(transform: &primase_core::Transform, point: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| {
        point[0] * transform.cols[0][axis]
            + point[1] * transform.cols[1][axis]
            + point[2] * transform.cols[2][axis]
            + transform.cols[3][axis]
    })
}

fn encode_bone_bound(bounds: BoneBoundsAccumulator) -> [u8; meshset::BOUNDS] {
    let mut bytes = [0u8; meshset::BOUNDS];
    for axis in 0..3 {
        bytes[axis * 4..axis * 4 + 4].copy_from_slice(&bounds.min[axis].to_le_bytes());
        bytes[16 + axis * 4..16 + axis * 4 + 4].copy_from_slice(&bounds.max[axis].to_le_bytes());
    }
    bytes
}

fn remap_section_mask(
    mask: &[u8; meshset::MASK],
    old_bones: &[u16],
    new_bones: &[u16],
    source: &Skeleton,
    pairs: &BTreeMap<JointId, JointId>,
) -> Result<[u8; meshset::MASK], Box<dyn Error>> {
    let mut output = [0u8; meshset::MASK];
    for bit in 0..meshset::MASK * 8 {
        if mask[bit / 8] & (1 << (bit % 8)) == 0 {
            continue;
        }
        let Some(&old_bone) = old_bones.get(bit) else {
            return Err(format!(
                "A MeshSet section bone mask sets palette bit {bit}, but the section has only {} bones.",
                old_bones.len(),
            ).into());
        };
        let target = mapped_target_joint(JointId(u32::from(old_bone)), source, pairs)?;
        if let Some(slot) = new_bones.iter().position(|bone| u32::from(*bone) == target.0) {
            if slot >= meshset::MASK * 8 {
                return Err(format!(
                    "Retargeted section palette has {slot} slots, beyond its {}-bit bone mask.",
                    meshset::MASK * 8,
                ).into());
            }
            output[slot / 8] |= 1 << (slot % 8);
        }
    }
    Ok(output)
}

/// Retarget the source item's MeshSet from its source render skeleton onto ReSkate's render skeleton.
/// The MeshSet and geometry chunks stay as direct FBPROJECT assets; body-shape targets are neutralized separately
/// after a successful retarget.
fn retarget_project_mesh_assets(
    assets: &mut [ProjectAsset],
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
) -> Result<(bool, String), Box<dyn Error>> {
    let mesh_indices: Vec<usize> = assets.iter().enumerate()
        .filter(|(_, asset)| asset.kind == 2 && asset.res_type == MESHSET)
        .map(|(index, _)| index)
        .collect();
    if mesh_indices.is_empty() {
        return Ok((false, "The source MeshSet is already available in ReSkate and was reused; no source mesh or geometry chunk needs to be imported or retargeted.".to_owned()));
    }
    if mesh_indices.len() != 1 {
        return Err(format!("Expected at most one source cosmetic MeshSet to retarget, found {}.", mesh_indices.len()).into());
    }

    let source_document = read_unique_skeleton(source, source_index)?;
    let target_document = read_unique_skeleton(reskate, reskate_index)?;
    let mut world = World::new();
    let source_entity = read_skeleton(&source_document, "source render skeleton", &mut world)
        .map_err(|error| format!("Could not read the source render skeleton: {error}"))?;
    let target_entity = read_skeleton(&target_document, "ReSkate render skeleton", &mut world)
        .map_err(|error| format!("Could not read the ReSkate render skeleton: {error}"))?;
    let source_skeleton = world.get::<Skeleton>(source_entity)
        .cloned().ok_or("Source render skeleton reader produced no core.skeleton")?;
    let target_skeleton = world.get::<Skeleton>(target_entity)
        .cloned().ok_or("ReSkate render skeleton reader produced no core.skeleton")?;
    let source_asset = world.get::<SkateSkeletonAsset>(source_entity)
        .cloned().ok_or("Source render skeleton reader produced no skate.skeleton_asset")?;
    let target_asset = world.get::<SkateSkeletonAsset>(target_entity)
        .cloned().ok_or("ReSkate render skeleton reader produced no skate.skeleton_asset")?;

    if source_skeleton == target_skeleton
        && source_asset.model_pose == target_asset.model_pose
        && source_asset.inverse_model_pose == target_asset.inverse_model_pose
    {
        return Ok((false, "Source and ReSkate render skeletons match; the source MeshSet and its geometry chunks are carried over unchanged.".to_owned()));
    }

    let pairs = render_joint_pairs(&source_skeleton, &target_skeleton)?;
    let pair_rows: Vec<(JointId, JointId)> = pairs.iter().map(|(from, to)| (*from, *to)).collect();
    let map_entity = world.spawn();
    world.insert(map_entity, JointMap {
        from: source_entity,
        to: target_entity,
        pairs: pair_rows,
    });

    let mesh_index = mesh_indices[0];
    let meta: &[u8; 16] = assets[mesh_index].res_meta.as_slice().try_into()
        .map_err(|_| "Source MeshSet resource metadata is not 16 bytes")?;
    let mut mesh = meshset::read_resource(&assets[mesh_index].data, meta)?;
    let mesh_type = mesh.mesh_type()
        .ok_or("The source MeshSet has an unknown mesh type; refusing to retarget its skin.")?;
    match &mesh_type {
        meshset::MeshType::Skinned | meshset::MeshType::Composite => {}
        meshset::MeshType::Rigid => {
            return Ok((false, "The source MeshSet is rigid; its geometry is carried over unchanged.".to_owned()));
        }
    }
    let mut chunk_data = BTreeMap::<usize, Vec<u8>>::new();
    let mut pending = Vec::<PendingMeshSection>::new();

    for lod_index in 0..mesh.lods.len() {
        let lod = mesh.lods[lod_index].clone();
        match mesh_type {
            meshset::MeshType::Skinned if lod.bone_map.is_none() => {
                return Err(format!("Skinned MeshSet LOD {lod_index} has no bone map.").into());
            }
            meshset::MeshType::Composite if lod.bone_masks.is_none() => {
                return Err(format!("Composite MeshSet LOD {lod_index} has no section bone masks.").into());
            }
            _ => {}
        }
        if lod.chunk.iter().all(|byte| *byte == 0) {
            return Err(format!(
                "MeshSet LOD {lod_index} stores inline geometry in its tail; retargeting this non-chunk LOD is not implemented."
            ).into());
        }
        let chunk_name = guid_text(&lod.chunk);
        let chunk_index = assets.iter().position(|asset| {
            asset.kind == 3 && asset.name.eq_ignore_ascii_case(&chunk_name)
        }).ok_or_else(|| format!(
            "Source MeshSet LOD {lod_index} geometry chunk {chunk_name} is absent from the project dependency closure."
        ))?;
        let data = chunk_data.entry(chunk_index)
            .or_insert_with(|| assets[chunk_index].data.clone());

        for section_index in 0..lod.sections.len() {
            let section = &lod.sections[section_index];
            let decoded = frostbite_geometry::decode(data, &lod, section)?;
            let blend_indices = decoded.raw.iter()
                .find(|raw| raw.usage == meshset::usage::BLEND_INDICES);
            let blend_weights = decoded.raw.iter()
                .find(|raw| raw.usage == meshset::usage::BLEND_WEIGHTS);
            if blend_indices.is_none() && blend_weights.is_none() {
                return Err(format!("{} has no blend-index or blend-weight streams in a skinned/composite MeshSet.", section.name).into());
            }
            let (Some(blend_indices), Some(blend_weights)) = (blend_indices, blend_weights) else {
                return Err(format!("{} has only one of its blend-index and blend-weight streams.", section.name).into());
            };
            let joints = blend_indices.joints()
                .ok_or_else(|| format!("{} blend indices are not stored as Frostbite USHORT4.", section.name))?;
            let weights = blend_weights.weights()
                .ok_or_else(|| format!("{} blend weights are not stored as Frostbite UBYTE4N.", section.name))?;
            if joints.len() != usize::try_from(section.vertices)? || weights.len() != joints.len() {
                return Err(format!("{} blend stream counts do not match its vertex count.", section.name).into());
            }
            if section.bones.is_empty() {
                return Err(format!("{} has skin streams but no section bone palette.", section.name).into());
            }

            let mut streams = decoded.streams;
            streams.insert(Semantic::Joints(0), Stream::U16x4(joints));
            streams.insert(Semantic::Weights(0), Stream::U8x4(weights));

            if let Some(raw_tangent) = decoded.raw.iter()
                .find(|raw| raw.usage == meshset::usage::TANGENT_SPACE) {
                if raw_tangent.size != 4 || raw_tangent.format != meshset::format::UBYTE4N
                    || raw_tangent.data.len() != usize::try_from(section.vertices)? * 4 {
                    return Err(format!("{} tangent frames use an unsupported stored layout.", section.name).into());
                }
                let frames: Vec<tangent::Frame> = raw_tangent.data.chunks_exact(4)
                    .map(|bytes| tangent::decode([bytes[0], bytes[1], bytes[2], bytes[3]]))
                    .collect();
                streams.insert(Semantic::Normal, Stream::F32x3(frames.iter().map(|frame| frame.normal).collect()));
                streams.insert(Semantic::Tangent(0), Stream::F32x4(frames.iter()
                    .map(|frame| [frame.tangent[0], frame.tangent[1], frame.tangent[2], frame.sign])
                    .collect()));
            }

            let primitive = Primitive {
                topology: Topology::Triangles,
                streams,
                indices: Some(decoded.indices),
                material: None,
            };
            let mut palette = Vec::with_capacity(section.bones.len());
            for &bone in &section.bones {
                let index = usize::from(bone);
                let inverse_bind = *source_asset.inverse_model_pose.get(index)
                    .ok_or_else(|| format!(
                        "{} palette names source skeleton bone {bone}, but the skeleton has {} bones.",
                        section.name, source_asset.inverse_model_pose.len(),
                    ))?;
                palette.push(Slot {
                    joint: JointId(u32::from(bone)),
                    inverse_bind,
                });
            }

            let entity = world.spawn();
            world.insert(entity, Mesh::new(vec![primitive]));
            world.insert(entity, Skin {
                influences: vec![Some(Influences::Streams { sets: 1 })],
                weights: WeightRule::EngineNormalizes { floor: 0.001 },
                bindings: vec![Binding {
                    id: BindingId(0),
                    skeleton: source_entity,
                    palettes: vec![Some(palette)],
                    deformation: Deformation::Linear,
                }],
            });
            pending.push(PendingMeshSection {
                lod_index,
                section_index,
                chunk_index,
                layout: section.clone(),
                old_bones: section.bones.clone(),
                entity,
            });
        }
    }

    if pending.is_empty() {
        return Err("The source MeshSet is marked as skinned/composite but contains no readable blend-index and blend-weight sections; refusing to carry it onto a different render skeleton.".into());
    }

    let input_issues = world.verify_components();
    if !input_issues.is_empty() {
        return Err(format!("MeshSet retarget input world failed Primase component checks: {input_issues:?}").into());
    }
    let retarget = RetargetSkin {
        unmapped: UnmappedJoints::Ancestor,
        placement: Placement::Automatic,
        fit: Fit::Positions,
    };
    let mut log = PassLog::default();
    retarget.run(&mut world, &mut log)
        .map_err(|error| format!("Primase skin retarget failed: {error}"))?;
    let output_issues = world.verify_components();
    if !output_issues.is_empty() {
        return Err(format!("MeshSet retarget output world failed Primase component checks: {output_issues:?}").into());
    }

    let mut bone_bounds = BTreeMap::<u32, BoneBoundsAccumulator>::new();
    let mut retargeted_vertices = 0usize;
    let mut retargeted_sections = 0usize;

    for row in &pending {
        let transformed_mesh = world.get::<Mesh>(row.entity)
            .ok_or("RetargetSkin removed a retargeted MeshSet section mesh")?;
        let transformed_skin = world.get::<Skin>(row.entity)
            .ok_or("RetargetSkin removed a retargeted MeshSet section skin")?;
        let primitive = transformed_mesh.primitives().first()
            .ok_or("RetargetSkin produced a MeshSet section with no primitive")?;
        let [binding] = transformed_skin.bindings.as_slice() else {
            return Err(format!("{} retarget produced {} bindings instead of one.", row.layout.name, transformed_skin.bindings.len()).into());
        };
        let palette = binding.palettes.first().and_then(Option::as_ref)
            .ok_or_else(|| format!("{} retarget produced no bone palette.", row.layout.name))?;
        if palette.is_empty() {
            return Err(format!("{} has no weighted vertices after skin retarget.", row.layout.name).into());
        }
        let new_bones: Vec<u16> = palette.iter().map(|slot| {
            u16::try_from(slot.joint.0)
                .map_err(|_| -> Box<dyn Error> {
                    format!("Target bone {} does not fit a MeshSet u16 palette.", slot.joint.0).into()
                })
        }).collect::<Result<Vec<_>, Box<dyn Error>>>()?;

        let positions = match primitive.streams.get(&Semantic::Position) {
            Some(Stream::F32x3(values)) => values,
            _ => return Err(format!("{} retarget did not produce float3 positions.", row.layout.name).into()),
        };
        let position_bytes = encode_retargeted_positions(&row.layout, positions)?;
        let (joint_bytes, weight_bytes, float_weights) = encode_retargeted_skin(&row.layout, primitive, palette.len())?;
        let tangent_bytes = encode_retargeted_tangents(&row.layout, primitive)?;

        let data = chunk_data.get_mut(&row.chunk_index)
            .ok_or("Retargeted MeshSet geometry chunk disappeared")?;
        write_mesh_element(data, &row.layout, meshset::usage::POSITION, &position_bytes)?;
        write_mesh_element(data, &row.layout, meshset::usage::BLEND_INDICES, &joint_bytes)?;
        write_mesh_element(data, &row.layout, meshset::usage::BLEND_WEIGHTS, &weight_bytes)?;
        if let Some(tangent_bytes) = tangent_bytes {
            write_mesh_element(data, &row.layout, meshset::usage::TANGENT_SPACE, &tangent_bytes)?;
        }

        update_section_bounds(
            &mut mesh.lods[row.lod_index].sections[row.section_index],
            positions,
        )?;
        update_section_measures(
            &mut mesh.lods[row.lod_index].sections[row.section_index],
            primitive,
        )?;
        mesh.lods[row.lod_index].sections[row.section_index].bones = new_bones.clone();

        if let Some(masks) = mesh.lods[row.lod_index].bone_masks.as_mut() {
            if let Some(mask) = masks.get_mut(row.section_index) {
                *mask = remap_section_mask(
                    mask,
                    &row.old_bones,
                    &new_bones,
                    &source_skeleton,
                    &pairs,
                )?;
            }
        }

        let joint_rows = match primitive.streams.get(&Semantic::Joints(0)) {
            Some(Stream::U8x4(values)) => values.iter().map(|row| row.map(u32::from)).collect::<Vec<_>>(),
            Some(Stream::U16x4(values)) => values.iter().map(|row| row.map(u32::from)).collect::<Vec<_>>(),
            _ => return Err(format!("{} retarget has no supported joint-index stream.", row.layout.name).into()),
        };
        for (vertex, (position, (joint_row, weight_row))) in positions.iter()
            .zip(joint_rows.iter().zip(float_weights.iter())).enumerate() {
            for lane in 0..4 {
                if weight_row[lane] <= 0.0 {
                    continue;
                }
                let slot = usize::try_from(joint_row[lane])?;
                let bone = palette.get(slot)
                    .ok_or_else(|| format!("{} vertex {vertex} names missing target palette slot {slot}.", row.layout.name))?
                    .joint.0;
                let inverse = target_asset.inverse_model_pose.get(usize::try_from(bone)?)
                    .ok_or_else(|| format!("Target render skeleton has no inverse model pose for bone {bone}."))?;
                let local = apply_bone_transform(inverse, *position);
                bone_bounds.entry(bone)
                    .and_modify(|bounds| bounds.include(local))
                    .or_insert_with(|| BoneBoundsAccumulator::new(local));
            }
        }

        retargeted_vertices += positions.len();
        retargeted_sections += 1;
    }

    for lod in &mut mesh.lods {
        if let Some(bone_map) = lod.bone_map.as_mut() {
            for bone in bone_map {
                if *bone == u32::MAX {
                    continue;
                }
                *bone = mapped_target_joint(JointId(*bone), &source_skeleton, &pairs)?.0;
            }
        }
    }

    let mapped_bone_ids = mesh.bone_ids.as_ref().map(|bones| {
        bones.iter().map(|bone| {
            mapped_target_joint(JointId(u32::from(*bone)), &source_skeleton, &pairs)
                .and_then(|target| u16::try_from(target.0).map_err(|_| format!("Target bone {} does not fit u16.", target.0).into()))
        }).collect::<Result<Vec<_>, Box<dyn Error>>>()
    }).transpose()?;
    if let Some(bones) = mapped_bone_ids {
        let mut unique = BTreeSet::new();
        mesh.bone_ids = Some(bones.into_iter().filter(|bone| unique.insert(*bone)).collect());
    }

    if mesh.bone_bounds.is_some() {
        if let Some(bones) = mesh.bone_ids.as_mut() {
            let mut seen: BTreeSet<u16> = bones.iter().copied().collect();
            for &bone in bone_bounds.keys() {
                let bone = u16::try_from(bone)
                    .map_err(|_| -> Box<dyn Error> { format!("Target bone {bone} does not fit u16.").into() })?;
                if seen.insert(bone) {
                    bones.push(bone);
                }
            }
        }
        let bone_ids: Vec<u16> = if let Some(bones) = &mesh.bone_ids {
            bones.clone()
        } else {
            (0..target_skeleton.joints.len())
                .map(|index| {
                    u16::try_from(index).map_err(|_| -> Box<dyn Error> {
                        "Target render skeleton has more than 65535 bones.".into()
                    })
                })
                .collect::<Result<Vec<_>, Box<dyn Error>>>()?
        };
        let bounds = bone_ids.iter().map(|bone| {
            let value = bone_bounds.get(&u32::from(*bone)).copied()
                .unwrap_or_else(|| BoneBoundsAccumulator::new([0.0; 3]));
            encode_bone_bound(value)
        }).collect();
        mesh.bone_bounds = Some(bounds);
    }
    if mesh.header.len() >= meshset::HEADER_BONES {
        let all_bones = u16::try_from(target_skeleton.joints.len())
            .map_err(|_| "Target render skeleton has more than 65535 bones")?;
        let bounded = u16::try_from(mesh.bone_ids.as_ref().map_or(0, Vec::len))
            .map_err(|_| "MeshSet has more than 65535 bounded bones")?;
        mesh.header[0xc4..0xc6].copy_from_slice(&all_bones.to_le_bytes());
        mesh.header[0xc6..0xc8].copy_from_slice(&bounded.to_le_bytes());
    }

    // Validate the rewritten palettes and packed streams from their serialized
    // chunk bytes, not only from the in-memory Primase mesh.
    for row in &pending {
        let lod = &mesh.lods[row.lod_index];
        let section = &lod.sections[row.section_index];
        if section.bones.iter().any(|bone| usize::from(*bone) >= target_skeleton.joints.len()) {
            return Err(format!("{} retained a section palette index outside ReSkate's render skeleton.", section.name).into());
        }
        let data = chunk_data.get(&row.chunk_index)
            .ok_or("Retargeted MeshSet geometry chunk is missing during validation")?;
        let decoded = frostbite_geometry::decode(data, lod, section)?;
        let joint_raw = decoded.raw.iter()
            .find(|raw| raw.usage == meshset::usage::BLEND_INDICES)
            .ok_or_else(|| format!("{} lost its blend-index stream during serialization.", section.name))?;
        let weight_raw = decoded.raw.iter()
            .find(|raw| raw.usage == meshset::usage::BLEND_WEIGHTS)
            .ok_or_else(|| format!("{} lost its blend-weight stream during serialization.", section.name))?;
        let joints = joint_raw.joints()
            .ok_or_else(|| format!("{} blend indices failed their Frostbite read-back.", section.name))?;
        let weights = weight_raw.weights()
            .ok_or_else(|| format!("{} blend weights failed their Frostbite read-back.", section.name))?;
        if joints.len() != usize::try_from(section.vertices)? || weights.len() != joints.len() {
            return Err(format!("{} serialized blend streams have incorrect vertex counts.", section.name).into());
        }
        for (vertex, joint_row) in joints.iter().enumerate() {
            if joint_row.iter().any(|slot| usize::from(*slot) >= section.bones.len()) {
                return Err(format!("{} vertex {vertex} references a missing serialized section-bone slot.", section.name).into());
            }
        }
    }
    for lod in &mesh.lods {
        if let Some(bone_map) = &lod.bone_map {
            if bone_map.iter().any(|bone| {
                *bone != u32::MAX
                    && usize::try_from(*bone).map_or(true, |index| index >= target_skeleton.joints.len())
            }) {
                return Err("A retargeted LOD bone map references a missing ReSkate render bone.".into());
            }
        }
    }
    if let Some(bone_ids) = &mesh.bone_ids {
        if bone_ids.iter().any(|bone| usize::from(*bone) >= target_skeleton.joints.len()) {
            return Err("The retargeted MeshSet bone-ID table references a missing ReSkate render bone.".into());
        }
    }
    if let Some(bounds) = &mesh.bone_bounds {
        let expected = mesh.bone_ids.as_ref().map_or(target_skeleton.joints.len(), Vec::len);
        if bounds.len() != expected {
            return Err(format!(
                "Retargeted MeshSet has {} bone bounds for {expected} bounded bones.",
                bounds.len(),
            ).into());
        }
    }
    update_meshset_bounds(&mut mesh)?;
    for (chunk_index, data) in chunk_data {
        assets[chunk_index].data = data;
    }
    let (mesh_bytes, mesh_meta) = meshset::write(&mesh)?;
    let read_back = meshset::read_resource(&mesh_bytes, &mesh_meta)?;
    let (checked_bytes, checked_meta) = meshset::write(&read_back)?;
    if checked_bytes != mesh_bytes || checked_meta != mesh_meta {
        return Err("Retargeted MeshSet failed its Frostbite read/write identity check.".into());
    }
    assets[mesh_index].data = mesh_bytes;
    assets[mesh_index].res_meta = mesh_meta.to_vec();

    let mut report = String::new();
    let _ = writeln!(report, "Source render skeleton bones: {}", source_skeleton.joints.len());
    let _ = writeln!(report, "ReSkate render skeleton bones: {}", target_skeleton.joints.len());
    let _ = writeln!(report, "Direct name-and-parent bone matches: {}", pairs.len());
    let _ = writeln!(report, "Retargeted MeshSet sections: {retargeted_sections}");
    let _ = writeln!(report, "Retargeted vertices: {retargeted_vertices}");
    for (name, count) in log.approximations {
        let _ = writeln!(report, "  {name}: {count}");
    }
    Ok((true, report))
}

#[derive(Clone)]
struct ShapeTargetSpan {
    lod: usize,
    section: usize,
    vertices: usize,
    span: std::ops::Range<usize>,
}

fn shape_word(bytes: &[u8], offset: usize) -> Result<usize, Box<dyn Error>> {
    let raw: [u8; 4] = bytes.get(offset..offset + 4)
        .ok_or_else(|| format!("Shape-target chunk ends before byte {offset}."))?
        .try_into()?;
    Ok(usize::try_from(u32::from_le_bytes(raw))?)
}

fn parse_shape_target_spans(chunk: &[u8]) -> Result<Option<Vec<ShapeTargetSpan>>, Box<dyn Error>> {
    const MAGIC: [u8; 4] = [1, 0, 6, 8];
    const DECLARATION: [u8; 8] = [0x01, 0x03, 0x00, 0x00, 0x34, 0x0d, 0x00, 0x01];
    const TARGETS: usize = 6;
    const RECORD_SIZE: usize = 20;

    if chunk.len() < 4 || u32::from_le_bytes(chunk[..4].try_into()?) != 7 {
        return Ok(None);
    }
    let block_offset = shape_word(chunk, 20)?;
    let block_size = shape_word(chunk, 24)?;
    let block_end = block_offset.checked_add(block_size)
        .ok_or("Shape-target block offset overflow")?;
    let block = chunk.get(block_offset..block_end)
        .ok_or_else(|| format!("Shape-target block {block_offset}+{block_size} exceeds the {}-byte chunk.", chunk.len()))?;
    if block.get(..4) != Some(&MAGIC[..]) {
        return Err(format!("Shape-target block has an unexpected magic: {:02x?}.", block.get(..4)).into());
    }
    let section_count = usize::from(*block.get(5).ok_or("Shape-target block is truncated before its section count")?);
    let table_offset = shape_word(block, 8)?;
    let declaration_offset = shape_word(block, 12)?;
    let expected_declaration = table_offset.checked_add(section_count.checked_mul(RECORD_SIZE)
        .ok_or("Shape-target section table size overflow")?)
        .ok_or("Shape-target declaration offset overflow")?;
    if table_offset != 48 || declaration_offset != expected_declaration
        || block.get(declaration_offset..declaration_offset + DECLARATION.len()) != Some(&DECLARATION[..]) {
        return Err(format!(
            "Shape-target block has an unsupported section table/declaration layout (table {table_offset}, declaration {declaration_offset}, sections {section_count})."
        ).into());
    }

    let mut spans = Vec::with_capacity(section_count);
    for index in 0..section_count {
        let record = table_offset + index * RECORD_SIZE;
        let identity = shape_word(block, record)?;
        let vertices = shape_word(block, record + 4)?;
        let start = shape_word(block, record + 8)?;
        let end = shape_word(block, record + 12)?;
        let mapped_vertices = shape_word(block, record + 16)?;
        let expected_size = vertices.checked_mul(TARGETS * 16)
            .ok_or("Shape-target vertex span size overflow")?;
        if mapped_vertices != vertices || end.checked_sub(start) != Some(expected_size) || end > block_size {
            return Err(format!(
                "Shape-target section {index} has invalid vertex/span metadata ({vertices} vertices, {start}..{end}, mapped {mapped_vertices}, block {block_size})."
            ).into());
        }
        let span_start = block_offset.checked_add(start).ok_or("Shape-target span offset overflow")?;
        let span_end = block_offset.checked_add(end).ok_or("Shape-target span end overflow")?;
        spans.push(ShapeTargetSpan {
            lod: (identity >> 8) & 0xff,
            section: identity >> 16,
            vertices,
            span: span_start..span_end,
        });
    }
    Ok(Some(spans))
}

fn read_shape_stream(
    chunk: &[u8],
    section: &meshset::Section,
    usage: u8,
    expected_size: usize,
    expected_format: Option<u8>,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let element = section.decl.element(usage)
        .ok_or_else(|| format!("{} has no vertex stream for shape-target usage {usage}.", section.name))?;
    let size = meshset::format::size(element.format)
        .ok_or_else(|| format!("{} has unknown vertex format {} for shape-target usage {usage}.", section.name, element.format))?;
    if size != expected_size || expected_format.is_some_and(|format| element.format != format) || element.offset != 0 {
        return Err(format!(
            "{} shape-target usage {usage} must be a standalone {expected_size}-byte element (format {}), found format {} at offset {}.",
            section.name,
            expected_format.map_or_else(|| "any".to_owned(), |format| format.to_string()),
            element.format,
            element.offset,
        ).into());
    }

    let stream = usize::from(element.stream);
    let stride = usize::from(*section.decl.strides.get(stream)
        .ok_or_else(|| format!("{} shape-target usage {usage} names missing stream {stream}.", section.name))?);
    if stride != expected_size {
        return Err(format!(
            "{} shape-target usage {usage} shares a {stride}-byte vertex stream; expected its own {expected_size}-byte stream.",
            section.name,
        ).into());
    }
    let vertices = usize::try_from(section.vertices)?;
    let preceding_streams: usize = section.decl.strides[..stream]
        .iter().map(|value| usize::from(*value)).sum();
    let start = usize::try_from(section.vertex_offset)?
        .checked_add(preceding_streams.checked_mul(vertices).ok_or("Shape-target stream offset overflow")?)
        .ok_or("Shape-target stream start overflow")?;
    let size = expected_size.checked_mul(vertices).ok_or("Shape-target stream size overflow")?;
    let end = start.checked_add(size).ok_or("Shape-target stream end overflow")?;
    Ok(chunk.get(start..end)
        .ok_or_else(|| format!("{} shape-target usage {usage} exceeds its geometry chunk.", section.name))?
        .to_vec())
}

/// Replace the six body-shape targets with the retargeted MeshSet's own positions and tangent frames.
/// This edits FBPROJECT chunk payloads directly, without constructing an intermediate costume FBMOD.
fn neutralise_project_shape_targets(
    assets: &mut [ProjectAsset],
) -> Result<Vec<(String, usize)>, Box<dyn Error>> {
    const TARGET_COUNT: usize = 6;
    let meshsets: Vec<&ProjectAsset> = assets.iter()
        .filter(|asset| asset.kind == 2 && asset.res_type == MESHSET)
        .collect();
    if meshsets.len() != 1 {
        return Err(format!(
            "Shape-target neutralization requires exactly one imported MeshSet, found {}.",
            meshsets.len()
        ).into());
    }
    let mesh = read_project_meshset(meshsets[0])?;

    let mut lod_chunks = Vec::with_capacity(mesh.lods.len());
    for (lod_index, lod) in mesh.lods.iter().enumerate() {
        let name = guid_text(&lod.chunk);
        let chunk = assets.iter()
            .find(|asset| asset.kind == 3 && asset.name.eq_ignore_ascii_case(&name))
            .ok_or_else(|| format!("Retargeted MeshSet LOD {lod_index} chunk {name} is not in the FBPROJECT."))?;
        lod_chunks.push(chunk.data.clone());
    }

    let mut report = Vec::new();
    for asset in assets.iter_mut().filter(|asset| asset.kind == 3) {
        let Some(spans) = parse_shape_target_spans(&asset.data)? else { continue };
        let mut updated = asset.data.clone();
        for target in &spans {
            let section = mesh.lods.get(target.lod)
                .and_then(|lod| lod.sections.get(target.section))
                .ok_or_else(|| format!(
                    "{} targets missing MeshSet LOD {} section {}.",
                    asset.name, target.lod, target.section,
                ))?;
            if usize::try_from(section.vertices)? != target.vertices {
                return Err(format!(
                    "{} targets LOD {} section {} with {} vertices, but the retargeted section has {}.",
                    asset.name, target.lod, target.section, target.vertices, section.vertices,
                ).into());
            }
            let geometry = lod_chunks.get(target.lod)
                .ok_or_else(|| format!("MeshSet LOD {} has no geometry chunk.", target.lod))?;
            let positions = read_shape_stream(
                geometry,
                section,
                meshset::usage::POSITION,
                12,
                Some(meshset::format::FLOAT3),
            )?;
            let tangent_frames = read_shape_stream(
                geometry,
                section,
                meshset::usage::TANGENT_SPACE,
                4,
                None,
            )?;
            let mut neutral = Vec::with_capacity(target.span.len());
            for _ in 0..TARGET_COUNT {
                neutral.extend_from_slice(&positions);
            }
            for _ in 0..TARGET_COUNT {
                neutral.extend_from_slice(&tangent_frames);
            }
            if neutral.len() != target.span.len() {
                return Err(format!(
                    "{} LOD {} section {} target span has {} bytes, regenerated {}.",
                    asset.name, target.lod, target.section,
                    target.span.len(), neutral.len(),
                ).into());
            }
            updated[target.span.clone()].copy_from_slice(&neutral);
        }
        asset.data = updated;
        report.push((asset.name.clone(), spans.len()));
    }
    Ok(report)
}

fn apply_item_asset_pipeline(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    source_found: &FoundAsset,
    source_graph: &DependencyGraph,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    donor_found: &FoundAsset,
    donor_graph: &DependencyGraph,
    donor_bundle: &str,
    donor_superbundle: &str,
    original_assets: Vec<ProjectAsset>,
    cosmetic_name: &str,
) -> Result<(Vec<ProjectAsset>, String), Box<dyn Error>> {
    let mut assets = original_assets;
    let (mesh_retargeted, mesh_retarget_report) = retarget_project_mesh_assets(
        &mut assets,
        source,
        source_index,
        reskate,
        reskate_index,
    )?;
    let neutralised_shapes = if mesh_retargeted {
        neutralise_project_shape_targets(&mut assets)?
    } else {
        Vec::new()
    };

    let thumbnails_rebuilt = rebuild_project_thumbnails(
        source_found,
        source_graph,
        source,
        reskate,
        donor_found,
        donor_bundle,
        donor_superbundle,
        cosmetic_name,
        &mut assets,
    )?;

    let (rewired_texture_nodes, modified_preset_nodes, new_texture_assets) =
        rewire_presets_to_donor_textures(
            source,
            source_index,
            source_graph,
            reskate,
            donor_graph,
            &donor_found.entry.toc,
            donor_bundle,
            donor_superbundle,
            cosmetic_name,
            &mut assets,
        )?;
    remove_redirected_source_texture_dependencies(
        &mut assets,
        source_graph,
        &rewired_texture_nodes,
        &modified_preset_nodes,
    );

    let repaired_presets = repair_appearance_preset_assets(&mut assets)?;
    let mut report = String::new();
    let _ = writeln!(report, "Direct cosmetic asset preparation");
    let _ = writeln!(report, "=================================");
    let _ = writeln!(report, "Source item: {}", source_found.entry.name);
    let _ = writeln!(report, "ReSkate donor item: {}", donor_found.entry.name);
    let _ = writeln!(report, "ReSkate donor bundle: {}/{}", donor_found.entry.toc, donor_bundle);
    let _ = writeln!(report, "Cosmetic identity: {cosmetic_name}");
    let _ = writeln!(report, "Mesh handling:");
    let _ = writeln!(report, "{mesh_retarget_report}");
    let _ = writeln!(report, "Body-shape target chunks neutralized: {}", neutralised_shapes.len());
    for (name, sections) in &neutralised_shapes {
        let _ = writeln!(report, "  {name}: {sections} section(s)");
    }
    let _ = writeln!(report, "Appearance presets repaired: {}", repaired_presets.len());
    for (name, count) in &repaired_presets {
        let _ = writeln!(report, "  {name}: {count} invalid type-info pointer slot(s) removed");
    }
    let _ = writeln!(report, "Source texture EBXs redirected: {}", rewired_texture_nodes.len());
    let _ = writeln!(report, "Source appearance presets updated: {}", modified_preset_nodes.len());
    let _ = writeln!(report, "New donor-template texture assets: {}", new_texture_assets.len());
    for name in &new_texture_assets {
        let _ = writeln!(report, "  {name}");
    }
    let _ = writeln!(report, "Source thumbnails rebuilt from donor templates: {thumbnails_rebuilt}");
    let _ = writeln!(report, "FBPROJECT assets after direct processing: {}", assets.len());
    Ok((assets, report))
}

#[derive(Serialize)]
struct ItemCollectionRegistration {
    source_collection: String,
    reskate_collection: String,
    source_collection_file_guid: String,
    reskate_collection_file_guid: String,
    item_path: String,
    item_file_guid: String,
    item_class_guid: String,
    array_index: usize,
    appended: bool,
    output_project: String,
}

fn collect_external_indices(value: &Value, indices: &mut Vec<usize>) {
    match value {
        Value::Pointer(Pointer::External(index)) => indices.push(*index),
        Value::Object(object) => {
            for field in &object.fields {
                collect_external_indices(&field.value, indices);
            }
        }
        Value::Array(items, _) => {
            for item in items {
                collect_external_indices(item, indices);
            }
        }
        _ => {}
    }
}

fn items_array_instance_indices(document: &Document) -> Vec<usize> {
    document.instances.iter().enumerate().filter_map(|(index, instance)| {
        let object = instance.object.as_ref()?;
        matches!(object.field("Items"), Some(Value::Array(_, _))).then_some(index)
    }).collect()
}

fn find_source_item_collections(
    source: &Source<'_>,
    index: &GlobalAssetIndex,
    item_file_guid: &[u8; 16],
) -> Result<Vec<(LocatedAsset, Document, usize)>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut seen_documents = BTreeSet::new();

    for locations in index.by_name.values() {
        for location in locations {
            let size = usize::try_from(location.entry.size)?;
            let bytes = match source.payload(location.entry.file, size) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            let document = match ebx::read(&bytes) {
                Ok(document) => document,
                Err(_) => continue,
            };
            if !seen_documents.insert(document.file_guid) {
                continue;
            }

            let mut matching_imports = BTreeMap::new();
            for instance_index in items_array_instance_indices(&document) {
                let Some(object) = document.instances.get(instance_index).and_then(|instance| instance.object.as_ref()) else {
                    continue;
                };
                let Some(Value::Array(items, _)) = object.field("Items") else {
                    continue;
                };
                let mut referenced_imports = Vec::new();
                for item in items {
                    collect_external_indices(item, &mut referenced_imports);
                }
                for import_index in referenced_imports {
                    let Some(import) = document.imports.get(import_index) else { continue };
                    if import.file_guid == *item_file_guid {
                        matching_imports.entry(import.class_guid).or_insert(import_index);
                    }
                }
            }
            for import_index in matching_imports.into_values() {
                found.push((
                    LocatedAsset { entry: location.entry.clone() },
                    document.clone(),
                    import_index,
                ));
            }
        }
    }
    Ok(found)
}

const RESKATE_ITEM_COLLECTION: &str =
    "items/_seasons/0.32.0/ownables/0.32.0_itemcollection";

fn load_reskate_item_collection(
    reskate_source: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
) -> Result<(LocatedAsset, Document), Box<dyn Error>> {
    let candidates = load_target_candidates(
        reskate_source,
        reskate_index,
        RESKATE_ITEM_COLLECTION,
    )?;
    let mut by_guid = BTreeMap::new();
    for found in candidates {
        if found.document.root_type == "DelMarItemCollectionAsset" {
            by_guid.entry(found.document.file_guid)
                .or_insert((LocatedAsset { entry: found.entry }, found.document));
        }
    }

    let mut candidates: Vec<_> = by_guid.into_values().collect();
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err(format!(
            "Could not find the required ReSkate item collection {RESKATE_ITEM_COLLECTION} (root type DelMarItemCollectionAsset)."
        ).into()),
        count => Err(format!(
            "The ReSkate item collection {RESKATE_ITEM_COLLECTION} resolved to {count} distinct EBX assets; refusing to choose."
        ).into()),
    }
}

fn append_item_to_collection(
    collection: &mut Document,
    instance_index: usize,
    item_file_guid: [u8; 16],
    item_class_guid: [u8; 16],
) -> Result<(usize, usize, bool), Box<dyn Error>> {
    let existing: Vec<(usize, [u8; 16])> = collection.imports.iter().enumerate()
        .filter(|(_, import)| import.file_guid == item_file_guid)
        .map(|(index, import)| (index, import.class_guid))
        .collect();
    if existing.iter().any(|(_, class_guid)| *class_guid != item_class_guid) {
        return Err("The ReSkate collection already has a conflicting class GUID for this item file GUID.".into());
    }

    let instance = collection.instances.get(instance_index).ok_or("Item collection instance index is invalid")?;
    let object = instance.object.as_ref().ok_or("Item collection instance has no decoded object")?;
    let Some(Value::Array(items, _)) = object.field("Items") else {
        return Err("The item collection's Items field is not an array.".into());
    };
    if items.iter().any(|item| !matches!(
        item,
        Value::Pointer(Pointer::External(_)) | Value::Pointer(Pointer::Null)
    )) {
        return Err("The Items array contains a non-external pointer or non-pointer value; refusing to alter an unknown element layout.".into());
    }

    // Reuse an existing import that the array already points to, if one exists.
    // This keeps reruns idempotent even if the import table contains duplicate rows.
    for (import_index, _) in &existing {
        if let Some(array_index) = items.iter().position(|item| {
            matches!(item, Value::Pointer(Pointer::External(index)) if index == import_index)
        }) {
            return Ok((*import_index, array_index, false));
        }
    }

    let import_index = if let Some((index, _)) = existing.first() {
        *index
    } else {
        collection.imports.push(ImportReference {
            file_guid: item_file_guid,
            class_guid: item_class_guid,
        });
        collection.imports.len() - 1
    };

    let instance = collection.instances.get_mut(instance_index).ok_or("Item collection instance index is invalid")?;
    let object = instance.object.as_mut().ok_or("Item collection instance has no decoded object")?;
    let Some(Value::Array(items, _)) = object.field_mut("Items") else {
        return Err("The item collection's Items field changed while appending its item.".into());
    };
    let array_index = items.len();
    items.push(Value::Pointer(Pointer::External(import_index)));
    Ok((import_index, array_index, true))
}

fn register_source_item_in_reskate_collection(
    source: &Source<'_>,
    source_index: &GlobalAssetIndex,
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
    source_item: &FoundAsset,
) -> Result<(ItemCollectionRegistration, LocatedAsset, Document), Box<dyn Error>> {
    let collections = find_source_item_collections(source, source_index, &source_item.document.file_guid)?;
    if collections.len() != 1 {
        return Err(format!(
            "Expected exactly one source item collection containing {}, found {}. Refusing to choose.",
            source_item.entry.name, collections.len()
        ).into());
    }
    let (source_location, source_collection, source_import_index) = collections.into_iter().next().unwrap();
    let source_import = *source_collection.imports.get(source_import_index).ok_or("Source collection import index is invalid")?;
    if !source_item.document.instances.iter().any(|instance| {
        instance.exported && instance.guid == source_import.class_guid
    }) {
        return Err(format!(
            "Source collection import class GUID {} does not identify an exported instance in {}.",
            guid_text(&source_import.class_guid),
            source_item.entry.name
        ).into());
    }
    // Every backported cosmetic is registered in the current ReSkate collection.
    // The source game's seasonal collection is only used to recover the item's class GUID.
    let (reskate_location, mut reskate_collection) =
        load_reskate_item_collection(reskate, reskate_index)?;
    let target_items = items_array_instance_indices(&reskate_collection);
    if target_items.len() != 1 {
        return Err(format!(
            "Expected one Items array in ReSkate collection {}, found {}.",
            reskate_location.entry.name, target_items.len()
        ).into());
    }

    let (import_index, array_index, appended) = append_item_to_collection(
        &mut reskate_collection,
        target_items[0],
        source_item.document.file_guid,
        source_import.class_guid,
    )?;
    let encoded = ebx::write(&reskate_collection)?;
    let decoded = ebx::read(&encoded)?;
    if decoded.imports.get(import_index).is_none_or(|import| {
        import.file_guid != source_item.document.file_guid || import.class_guid != source_import.class_guid
    }) {
        return Err("Modified item collection failed its EBX read-back validation.".into());
    }
    let array_instances = items_array_instance_indices(&decoded);
    if array_instances.len() != 1 {
        return Err("Modified item collection read-back found an unexpected number of Items arrays.".into());
    }
    let decoded_object = decoded.instances[array_instances[0]].object.as_ref().ok_or("Decoded Items instance has no object")?;
    let Some(Value::Array(decoded_items, _)) = decoded_object.field("Items") else {
        return Err("Decoded Items field is not an array.".into());
    };
    if !matches!(
        decoded_items.get(array_index),
        Some(Value::Pointer(Pointer::External(index))) if *index == import_index
    ) {
        return Err("Modified item collection read-back did not find the item at its expected array position.".into());
    }

    let registration = ItemCollectionRegistration {
        source_collection: source_location.entry.name,
        reskate_collection: reskate_location.entry.name.clone(),
        source_collection_file_guid: guid_text(&source_collection.file_guid),
        reskate_collection_file_guid: guid_text(&reskate_collection.file_guid),
        item_path: source_item.entry.name.clone(),
        item_file_guid: guid_text(&source_item.document.file_guid),
        item_class_guid: guid_text(&source_import.class_guid),
        array_index,
        appended,
        output_project: String::new(),
    };
    let _ = encoded;
    Ok((registration, reskate_location, reskate_collection))
}


/// Validate the finished project's references against its own entries and the
/// installed ReSkate data before writing an FBPROJECT. This catches stale
/// imports left by a transformation and incomplete resource/chunk closures.
fn refresh_project_asset_links(
    assets: &mut [ProjectAsset],
    reskate_index: &GlobalAssetIndex,
) -> Result<(), Box<dyn Error>> {
    let mut ebx_names: BTreeMap<[u8; 16], String> = BTreeMap::new();
    let mut resource_names: BTreeMap<u64, String> = BTreeMap::new();
    for asset in assets.iter() {
        match asset.kind {
            1 => {
                let document = ebx::read(&asset.data)?;
                ebx_names.entry(document.file_guid).or_insert_with(|| asset.name.clone());
            }
            2 => {
                resource_names.entry(asset.res_rid).or_insert_with(|| asset.name.clone());
            }
            _ => {}
        }
    }

    for asset in assets.iter_mut() {
        let mut links = BTreeSet::new();
        match asset.kind {
            1 => {
                let document = ebx::read(&asset.data)?;
                for import in &document.imports {
                    if let Some(name) = ebx_names.get(&import.file_guid) {
                        links.insert(name.clone());
                    } else if let Some(name) = reskate_index.guid_names.get(&import.file_guid) {
                        links.insert(name.to_owned());
                    }
                }
                for rid in collect_resource_ids(&document) {
                    let name = resource_names.get(&rid).or_else(|| {
                        reskate_index.by_resource_id.get(&rid)
                            .and_then(|rows| rows.first())
                            .map(|row| &row.entry.name)
                    });
                    if let Some(name) = name {
                        links.insert(name.clone());
                    }
                }
                for path in extract_asset_paths(&document) {
                    links.insert(path.asset_name);
                }
            }
            2 if asset.res_type == TEXTURE => {
                let header = texture::read(&asset.data)?;
                links.insert(guid_text(&header.chunk));
            }
            2 if asset.res_type == MESHSET => {
                let set = read_project_meshset(asset)?;
                for lod in set.lods {
                    links.insert(guid_text(&lod.chunk));
                }
            }
            2 if asset.res_type == depot::RTYPE => {
                let meta: [u8; 16] = asset.res_meta.as_slice().try_into()
                    .map_err(|_| format!("ShaderBlockDepot {} metadata is not 16 bytes", asset.name))?;
                let parsed = depot::read(&asset.data, &meta)?;
                let keys = parsed.entries.iter().map(|(key, _)| *key).collect();
                for guid in depot_texture_refs(&parsed, &keys)? {
                    if let Some(name) = ebx_names.get(&guid) {
                        links.insert(name.clone());
                    } else if let Some(name) = reskate_index.guid_names.get(&guid) {
                        links.insert(name.to_owned());
                    }
                }
            }
            2 if asset.user_data == "reskate-cosmetic-registration:v1" => {
                links.extend(asset.links.iter().cloned());
            }
            _ => {}
        }
        asset.links = links.into_iter().collect();
    }
    Ok(())
}

fn validate_project_dependencies(
    assets: &[ProjectAsset],
    reskate: &Source<'_>,
    reskate_index: &GlobalAssetIndex,
) -> Result<(), Box<dyn Error>> {
    let mut ebx_documents: BTreeMap<[u8; 16], Document> = BTreeMap::new();
    let mut resource_types: BTreeMap<u64, u32> = BTreeMap::new();
    let mut project_chunks = BTreeSet::new();

    for asset in assets {
        match asset.kind {
            1 => {
                let document = ebx::read(&asset.data)?;
                if document.file_guid != asset.id {
                    return Err(format!(
                        "Project EBX {} stores file GUID {}, but its FBPROJECT identity is {}.",
                        asset.name,
                        guid_text(&document.file_guid),
                        guid_text(&asset.id),
                    ).into());
                }
                if let Some(existing_name) = reskate_index.guid_names.get(&asset.id) {
                    if !existing_name.eq_ignore_ascii_case(&asset.name) {
                        return Err(format!(
                            "Project EBX {} reuses file GUID {} already assigned to ReSkate asset {}.",
                            asset.name, guid_text(&asset.id), existing_name,
                        ).into());
                    }
                }
                if let Some(previous) = ebx_documents.insert(asset.id, document.clone()) {
                    if previous != document {
                        return Err(format!(
                            "Project contains conflicting EBX documents with file GUID {}.",
                            guid_text(&asset.id),
                        ).into());
                    }
                }
            }
            2 => {
                if let Some(previous) = resource_types.insert(asset.res_rid, asset.res_type) {
                    if previous != asset.res_type {
                        return Err(format!(
                            "Project resource ID {:#018x} is used with both types {previous:#010x} and {:#010x}.",
                            asset.res_rid, asset.res_type,
                        ).into());
                    }
                }
                if let Some(existing) = reskate_index.by_resource_id.get(&asset.res_rid) {
                    for row in existing {
                        if row.entry.resource_type.is_some_and(|kind| kind != asset.res_type) {
                            return Err(format!(
                                "Project resource {} ({:#018x}, type {:#010x}) collides with ReSkate's resource {} (type {:#010x}).",
                                asset.name,
                                asset.res_rid,
                                asset.res_type,
                                row.entry.name,
                                row.entry.resource_type.unwrap_or_default(),
                            ).into());
                        }
                        if !row.entry.name.eq_ignore_ascii_case(&asset.name) {
                            return Err(format!(
                                "Project resource {} reuses resource ID {:#018x} already assigned to ReSkate resource {}.",
                                asset.name, asset.res_rid, row.entry.name,
                            ).into());
                        }
                    }
                }
            }
            3 => {
                let raw = guid_byte_orders(&asset.name)?.1;
                if raw != asset.id {
                    return Err(format!(
                        "Project chunk {} has inconsistent name and GUID bytes.",
                        asset.name,
                    ).into());
                }
                project_chunks.insert(hex(&asset.id).to_ascii_lowercase());
            }
            _ => return Err(format!("Unknown project asset kind {} for {}.", asset.kind, asset.name).into()),
        }
    }

    let mut external_documents = HashMap::new();
    for (file_guid, document) in &ebx_documents {
        for import in &document.imports {
            let target_document = if let Some(project_document) = ebx_documents.get(&import.file_guid) {
                project_document.clone()
            } else {
                cached_document_by_guid(reskate, reskate_index, &import.file_guid, &mut external_documents)?
                    .map(|(_, document)| document)
                    .ok_or_else(|| format!(
                        "Project EBX {} imports missing file GUID {}.",
                        guid_text(file_guid), guid_text(&import.file_guid),
                    ))?
            };
            if !target_document.instances.iter().any(|instance| {
                instance.exported && instance.guid == import.class_guid
            }) {
                return Err(format!(
                    "Project EBX {} imports class GUID {} from {}, but that document has no matching exported instance.",
                    guid_text(file_guid),
                    guid_text(&import.class_guid),
                    guid_text(&import.file_guid),
                ).into());
            }
        }

        for rid in collect_resource_ids(document) {
            if !resource_types.contains_key(&rid)
                && !reskate_index.by_resource_id.contains_key(&rid) {
                return Err(format!(
                    "Project EBX {} references resource ID {rid:#018x}, absent from both the project and ReSkate.",
                    guid_text(file_guid),
                ).into());
            }
        }
    }

    for asset in assets.iter().filter(|asset| asset.kind == 2) {
        let required_chunks: Vec<[u8; 16]> = if asset.res_type == TEXTURE {
            vec![texture::read(&asset.data)?.chunk]
        } else if asset.res_type == MESHSET {
            read_project_meshset(asset)?
                .lods
                .into_iter()
                .map(|lod| lod.chunk)
                .collect()
        } else {
            Vec::new()
        };

        for chunk in required_chunks {
            let key = hex(&chunk).to_ascii_lowercase();
            if !project_chunks.contains(&key) && !reskate_index.by_chunk_guid.contains_key(&key) {
                return Err(format!(
                    "Project resource {} ({:#018x}) references missing chunk {}.",
                    asset.name,
                    asset.res_rid,
                    guid_text(&chunk),
                ).into());
            }
        }

        if asset.res_type == depot::RTYPE {
            let meta: [u8; 16] = asset.res_meta.as_slice().try_into()
                .map_err(|_| format!("ShaderBlockDepot {} metadata is not 16 bytes", asset.name))?;
            let parsed = depot::read(&asset.data, &meta)?;
            let keys = parsed.entries.iter().map(|(key, _)| *key).collect();
            for guid in depot_texture_refs(&parsed, &keys)? {
                if !ebx_documents.contains_key(&guid) && reskate_index.guid_names.get(&guid).is_none() {
                    return Err(format!(
                        "Project ShaderBlockDepot {} references texture EBX {}, absent from both the project and ReSkate.",
                        asset.name,
                        guid_text(&guid),
                    ).into());
                }
            }
        }
    }

    Ok(())
}

fn run_compare(args: Vec<std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    if args.len() != 6 {
        return Err(
            "Usage: reskate-backporter compare <source Data folder> <ReSkate Data folder> <oo2core_9_win64.dll> <output folder> <source cosmetic EBX path> <ReSkate donor EBX path>"
                .into(),
        );
    }

    let (source_root, source_cached) = resolve_index_input(PathBuf::from(&args[0]))?;
    let (reskate_root, reskate_cached) = resolve_index_input(PathBuf::from(&args[1]))?;
    let oodle_path = PathBuf::from(&args[2]);
    let output_dir = PathBuf::from(&args[3]);
    let source_item = args[4].to_string_lossy().into_owned();
    let donor_item = args[5].to_string_lossy().into_owned();
    fs::create_dir_all(&output_dir)?;

    let source_folder = Folder::open(&source_root)?;
    let reskate_folder = Folder::open(&reskate_root)?;
    let oodle = unsafe { Oodle::load(&oodle_path, Version::V9)? };
    let source = Source { folder: &source_folder, base: Some(&source_folder), oodle: Some(&oodle) };
    let reskate = Source { folder: &reskate_folder, base: Some(&reskate_folder), oodle: Some(&oodle) };

    let (source_index, source_unread) = get_or_build_index(source_cached, &source, &source_folder, "source")?;
    let (reskate_index, reskate_unread) = get_or_build_index(reskate_cached, &reskate, &reskate_folder, "ReSkate")?;

    let source_found = load_target_candidates(&source, &source_index, &source_item)?;
    if source_found.len() != 1 {
        return Err(format!("Expected exactly one source copy of {source_item}, found {}.", source_found.len()).into());
    }
    let donor_found = load_target_candidates(&reskate, &reskate_index, &donor_item)?;
    if donor_found.len() != 1 {
        return Err(format!("Expected exactly one ReSkate donor copy of {donor_item}, found {}.", donor_found.len()).into());
    }

    println!("Walking source cosmetic dependencies...");
    let source_graph = build_dependency_graph(
        &source, &source_index, &source_found[0], &source_item,
        DEFAULT_GRAPH_MAX_DEPTH, DEFAULT_GRAPH_MAX_NODES,
    )?;
    println!("Walking ReSkate donor dependencies...");
    let donor_graph = build_dependency_graph(
        &reskate, &reskate_index, &donor_found[0], &donor_item,
        DEFAULT_GRAPH_MAX_DEPTH, DEFAULT_GRAPH_MAX_NODES,
    )?;

    fs::write(output_dir.join("source_graph.json"), serde_json::to_vec_pretty(&source_graph)?)?;
    fs::write(output_dir.join("source_graph.dot"), graph_to_dot(&source_graph))?;
    fs::write(output_dir.join("source_graph_summary.txt"), graph_summary(&source_graph))?;
    fs::write(output_dir.join("donor_graph.json"), serde_json::to_vec_pretty(&donor_graph)?)?;
    fs::write(output_dir.join("donor_graph.dot"), graph_to_dot(&donor_graph))?;
    fs::write(output_dir.join("donor_graph_summary.txt"), graph_summary(&donor_graph))?;

    for stale in [
        "item_collection_registration.fbmod",
        "item_collection_registration.json",
        "item_collection_registration.txt",
        "item_collection_imports.txt",
        "costume_pipeline_report.txt",
        "asset_pipeline_report.txt",
        "material_keys_report.txt",
    ] {
        let path = output_dir.join(stale);
        if path.exists() { fs::remove_file(path)?; }
    }

    let project_stem = source_item.rsplit('/').next().unwrap_or("backported_cosmetic");
    let project_path = output_dir.join(format!("{project_stem}.fbproject"));
    if project_path.exists() { fs::remove_file(&project_path)?; }

    let (mut registration, collection_location, collection_document) =
        register_source_item_in_reskate_collection(
            &source, &source_index, &reskate, &reskate_index, &source_found[0],
        )?;

    // The source game's bundle names are not necessarily registered in ReSkate.
    // Put missing source dependencies in the selected ReSkate donor's known bundle.
    let donor_bundle = donor_found[0].entry.bundle.clone();
    let routing = BundleRouting {
        item: donor_bundle.clone(),
        preset: donor_group_bundle(&donor_graph, |node| node.root_type.as_deref() == Some("AppearanceShaderExpressionPreset"))
            .unwrap_or_else(|| donor_bundle.clone()),
        mesh: donor_group_bundle(&donor_graph, |node| {
            node.root_type.as_deref() == Some("DingoMorphPreset")
                || node.resource_type.as_deref()
                    .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
                    == Some(MESHSET)
        }).unwrap_or_else(|| donor_bundle.clone()),
        roles: compute_bundle_roles(&source_graph),
        force: None,
    };
    println!(
        "Bundle routing: item -> {}; presets -> {}; mesh -> {}",
        routing.item, routing.preset, routing.mesh,
    );
    let donor_superbundle = donor_found[0].entry.toc
        .to_ascii_lowercase()
        .trim_end_matches(".toc")
        .to_owned();

    let project_assets = build_project_assets(
        &source,
        &source_index,
        &reskate,
        &reskate_index,
        &source_graph,
        &collection_location,
        &collection_document,
        &source_item,
        &donor_item,
        &routing,
        &donor_superbundle,
    )?;
    let cosmetic_name = cosmetic_asset_name(&source_found[0].document, &source_item)?;
    let (mut project_assets, asset_pipeline_report) = apply_item_asset_pipeline(
        &source,
        &source_index,
        &source_found[0],
        &source_graph,
        &reskate,
        &reskate_index,
        &donor_found[0],
        &donor_graph,
        &donor_bundle,
        &donor_superbundle,
        project_assets,
        &cosmetic_name,
    )?;
    attach_material_depots(
        &mut project_assets,
        &source,
        &source_index,
        &reskate,
        &reskate_index,
        &source_graph,
        &source_item,
        &donor_item,
        &routing,
        &donor_superbundle,
        &output_dir.join("material_keys_report.txt"),
    )?;
    refresh_project_asset_links(&mut project_assets, &reskate_index)?;
    validate_project_dependencies(&project_assets, &reskate, &reskate_index)?;
    write_fbproject(&project_path, project_stem, &project_assets)?;
    let mut asset_pipeline_report = asset_pipeline_report;
    let _ = writeln!(
        asset_pipeline_report,
        "
Bundle routing: item/thumbnails/collection -> {}; appearance presets and their textures -> {}; morph presets, MeshSet, geometry and depots -> {}",
        routing.item, routing.preset, routing.mesh,
    );
    let kept: Vec<String> = KEPT_DIFFERENT.with(|list| list.borrow().clone());
    if !kept.is_empty() {
        let _ = writeln!(asset_pipeline_report, "
ReSkate documents kept although the source's copy differs ({}):", kept.len());
        for note in &kept {
            let _ = writeln!(asset_pipeline_report, "  - {note}");
        }
    }
    fs::write(output_dir.join("asset_pipeline_report.txt"), asset_pipeline_report)?;
    registration.output_project = project_path.display().to_string();

    fs::write(output_dir.join("item_collection_registration.json"), serde_json::to_vec_pretty(&registration)?)?;
    let mut registration_summary = String::new();
    let _ = writeln!(registration_summary, "Source collection: {}", registration.source_collection);
    let _ = writeln!(registration_summary, "ReSkate collection: {}", registration.reskate_collection);
    let _ = writeln!(registration_summary, "ReSkate donor: {donor_item}");
    let _ = writeln!(registration_summary, "Target bundle: {donor_bundle}");
    let _ = writeln!(registration_summary, "Target superbundle: {donor_superbundle}");
    let _ = writeln!(registration_summary, "Item: {}", registration.item_path);
    let _ = writeln!(registration_summary, "File GUID: {}", registration.item_file_guid);
    let _ = writeln!(registration_summary, "Class GUID: {}", registration.item_class_guid);
    let _ = writeln!(registration_summary, "Items array index: {}", registration.array_index);
    let _ = writeln!(registration_summary, "Appended new array entry: {}", registration.appended);
    let _ = writeln!(registration_summary, "FBPROJECT: {}", registration.output_project);
    let _ = writeln!(registration_summary, "Project assets: {}", project_assets.len());
    fs::write(output_dir.join("item_collection_registration.txt"), registration_summary)?;

    let comparisons = compare_source_graph(&source_graph, &reskate_index, &reskate, &donor_graph);
    let report = CompareReport {
        source_item: source_item.clone(),
        reskate_donor_item: donor_item.clone(),
        source_dependency_nodes: source_graph.nodes.len(),
        donor_dependency_nodes: donor_graph.nodes.len(),
        source_diagnostics: source_graph.diagnostics.clone(),
        donor_diagnostics: donor_graph.diagnostics.clone(),
        comparisons,
    };

    let mut text_report = String::new();
    let _ = writeln!(text_report, "ReSkate cosmetic backport dependency comparison");
    let _ = writeln!(text_report, "===============================================");
    let _ = writeln!(text_report, "Source cosmetic: {source_item}");
    let _ = writeln!(text_report, "ReSkate donor:   {donor_item}");
    let _ = writeln!(text_report, "Target bundle:   {donor_bundle}");
    let _ = writeln!(text_report, "Target superbundle: {donor_superbundle}");
    let _ = writeln!(text_report, "Source graph nodes: {}", report.source_dependency_nodes);
    let _ = writeln!(text_report, "Donor graph nodes:  {}", report.donor_dependency_nodes);
    let _ = writeln!(text_report, "Source unreadable manifest entries: {}", source_unread.len());
    let _ = writeln!(text_report, "ReSkate unreadable manifest entries: {}", reskate_unread.len());
    let _ = writeln!(text_report, "\nSource dependencies and ReSkate resolution:");
    for item in &report.comparisons {
        let _ = writeln!(text_report, "\n[{}] {} ({})", item.status, item.source_asset, item.kind);
        for location in &item.reskate_matches {
            let _ = writeln!(text_report, "  ReSkate: {location}");
        }
        for candidate in &item.donor_meshset_candidates {
            let _ = writeln!(text_report, "  Donor MeshSet candidate: {candidate}");
        }
        for note in &item.notes {
            let _ = writeln!(text_report, "  Note: {note}");
        }
    }
    let _ = writeln!(text_report, "\nSource graph diagnostics:");
    for diagnostic in &report.source_diagnostics {
        let _ = writeln!(text_report, "  - {diagnostic}");
    }
    let _ = writeln!(text_report, "\nReSkate donor graph diagnostics:");
    for diagnostic in &report.donor_diagnostics {
        let _ = writeln!(text_report, "  - {diagnostic}");
    }

    fs::write(output_dir.join("backport_comparison.json"), serde_json::to_vec_pretty(&report)?)?;
    fs::write(output_dir.join("backport_comparison.txt"), text_report)?;
    println!("\nComparison complete.");
    println!("Report: {}", output_dir.join("backport_comparison.txt").display());
    println!("JSON:   {}", output_dir.join("backport_comparison.json").display());
    println!("Source graph: {}", output_dir.join("source_graph.json").display());
    println!("Donor graph:  {}", output_dir.join("donor_graph.json").display());
    println!("Editable ReSkate Studio project: {}", registration.output_project);
    println!("Asset preparation: {}", output_dir.join("asset_pipeline_report.txt").display());
    println!("Material keys: {}", output_dir.join("material_keys_report.txt").display());
    println!("Project assets: {}", project_assets.len());
    println!("Open the .fbproject in ReSkate Studio, add it to the builder, and compile there.");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let Some(first_arg) = args.next() else {
        eprintln!("Usage: reskate-backporter <Data folder> <oo2core_9_win64.dll> <output folder> [item EBX path] [game version] [max EBX recursion depth]");
        eprintln!("       reskate-backporter index <Data folder> <oo2core_9_win64.dll> <output .bin cache>");
        eprintln!("       reskate-backporter catalog-export <Data folder|.bin> <oo2core_9_win64.dll> <output folder> [--help for options]");
        eprintln!("       reskate-backporter compare <source Data folder> <ReSkate Data folder> <oo2core_9_win64.dll> <output folder> <source item> <ReSkate donor item>");
        eprintln!("       reskate-backporter inspect-bundlereftable <source Data folder> <ReSkate Data folder> <oo2core_9_win64.dll> <output folder>");
        eprintln!("       reskate-backporter inspect-external-refs <Data folder> <oo2core_9_win64.dll> <output folder> <collection EBX path>");
        eprintln!("       reskate-backporter trace-guid <source Data folder> <ReSkate Data folder> <oo2core_9_win64.dll> <output folder> <GUID> <generated .fbproject>");
        std::process::exit(2);
    };
    if first_arg == "index" {
        return run_index(args.collect());
    }
    if first_arg == "catalog-export" {
        return run_catalog_export(args.collect());
    }
    if first_arg == "compare" {
        return run_compare(args.collect());
    }
    if first_arg == "inspect-bundlereftable" {
        return run_bundle_ref_inspection(args.collect());
    }
    if first_arg == "inspect-external-refs" {
        return run_inspect_external_refs(args.collect());
    }
    if first_arg == "trace-guid" {
        return run_trace_guid(args.collect());
    }
    let data_root = first_arg;
    let Some(oodle_path) = args.next() else {
        eprintln!("Missing Oodle DLL path. On Windows, pass the game's oo2core_9_win64.dll.");
        std::process::exit(2);
    };
    let Some(output_dir) = args.next() else {
        eprintln!("Missing output folder.");
        std::process::exit(2);
    };
    let target = args
        .next()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| DEFAULT_ITEM.to_owned());
    let game_version = args
        .next()
        .map(|value| value.to_string_lossy().parse::<u32>())
        .transpose()?
        .unwrap_or(GAME_VERSION);
    let max_graph_depth = args
        .next()
        .map(|value| value.to_string_lossy().parse::<usize>())
        .transpose()?
        .unwrap_or(DEFAULT_GRAPH_MAX_DEPTH);

    let input_path = PathBuf::from(data_root);
    let oodle_path = PathBuf::from(oodle_path);
    let output_dir = PathBuf::from(output_dir);
    fs::create_dir_all(&output_dir)?;

    let (data_root, cached_index) = if is_index_cache(&input_path) {
        let (data_root, index, unread) = load_index_cache(&input_path)?;
        println!("Loaded cached asset index: {}", input_path.display());
        (data_root, Some((index, unread)))
    } else {
        (input_path, None)
    };
    let folder = Folder::open(&data_root)?;
    let oodle = unsafe { Oodle::load(&oodle_path, Version::V9)? };
    let source = Source {
        folder: &folder,
        base: Some(&folder),
        oodle: Some(&oodle),
    };

    let empty = blank_mod("Empty donor extraction", "Local", game_version);
    let empty_path = output_dir.join("empty.fbmod");
    write_fbmod(&empty_path, &empty)?;

    let (index, unread) = match cached_index {
        Some(cached) => cached,
        None => {
            let mut unread = Vec::new();
            let index = build_global_index(&source, &folder, &mut unread)?;
            (index, unread)
        }
    };
    let found = load_target_candidates(&source, &index, &target)?;
    if found.is_empty() {
        return Err(format!("Did not find {target} in the supplied Data folder.").into());
    }
    if found.len() != 1 {
        let candidates = found
            .iter()
            .map(|asset| format!("{} :: {}", asset.entry.toc, asset.entry.bundle))
            .collect::<Vec<_>>()
            .join("\n  ");
        return Err(format!("Found {} copies of {target}; refusing to guess:\n  {candidates}", found.len()).into());
    }

    let report = make_report(&source, &index, &found, &unread, &target)?;
    let report_path = output_dir.join("donor_report.txt");
    fs::write(&report_path, &report)?;

    let graph = write_graph_outputs(
        &output_dir,
        &source,
        &index,
        &found[0],
        &target,
        max_graph_depth,
        DEFAULT_GRAPH_MAX_NODES,
    )?;

    let probe_path = output_dir.join("donor_probe.fbmod");
    create_donor_probe(&probe_path, game_version, &found[0])?;

    println!("\n{}", graph_summary(&graph));
    println!("Created: {}", empty_path.display());
    println!("Created: {}", probe_path.display());
    println!("Report:  {}", report_path.display());
    println!("Graph:   {}", output_dir.join("donor_graph.json").display());
    println!("DOT:     {}", output_dir.join("donor_graph.dot").display());
    println!("The donor_probe is an existing-asset override for inspection, not a new selectable cosmetic.");
    Ok(())
}
