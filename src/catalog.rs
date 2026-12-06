//! `catalog-export`: writes a machine-readable catalog of every item document in one install (cosmetics, build kit
//! parts, anything under the chosen path prefixes), with every field of the item instance, its typed AssetPaths and
//! the EBX documents it reaches (meshes, textures, presets, thumbnails), grouped into buckets by root type.
//!
//! Nothing is hard-coded to one item kind: prefixes, root types, name filters, fields, columns, buckets and the
//! reference depth all come from options. References follow only exact links (an import's file GUID, or a string
//! that is exactly an indexed EBX name), in keeping with the project's no-fuzzy-matching rule.

use super::*;

const CATALOG_USAGE: &str = "\
Usage: reskate-backporter catalog-export <Data folder|index .bin> <oo2core_9_win64.dll> <output folder> [options]

Options (each list option may repeat or take comma-separated values):
  --prefix <path/>        Asset path prefixes to scan (default: items/)
  --type <substring>      Keep documents whose root or item instance type contains this (default: ItemData)
  --all-types             Keep every document under the prefixes (ignores --type)
  --match <substring>     Keep only paths containing this (case-insensitive)
  --exclude <substring>   Drop paths containing this (case-insensitive)
  --fields <A,B>          Only export these top-level fields of the item instance (default: all)
  --columns <A,B.C>       Columns for catalog.txt / catalog.csv; dotted paths into fields (default: scalar fields)
  --collect <name=T1|T2>  Bucket reached documents by root type substring
                          (default: meshes=MeshAsset|MeshSet|ObjectBlueprint, textures=TextureAsset,
                           presets=Preset, other=*)
  --follow <n>            Reference depth to follow from each item (default: 3; 0 = none)
  --max-refs <n>          Cap on documents visited per item (default: 300)
  --stop-type <substr>    Do not follow references out of documents of these root types
  --texture-info          Read each reached texture's header (width, height, format, mips)
  --depth <n>             Inline depth for nested objects and internal pointers (default: 6)
  --baseline <catalog.json>  Mark items whose path is not in an earlier catalog as new
  --data <Data folder>    Data folder to read payloads from when the index cache's stored path is wrong
  --limit <n>             Stop after n items (for quick tests)
  --keep-unparsed <s>     Also list documents whose path contains <s> (comma list, e.g. /own_) but that do not
                          parse (a newer build's EBX layout): path, item_type 'unparsed' and parse_error only

Writes: catalog.json, catalog.txt, catalog.csv, types.txt (root type counts under the prefixes).";

struct CatalogOptions {
    prefixes: Vec<String>,
    types: Vec<String>,
    all_types: bool,
    matches: Vec<String>,
    excludes: Vec<String>,
    fields: Vec<String>,
    columns: Vec<String>,
    collect: Vec<(String, Vec<String>)>,
    follow: usize,
    max_refs: usize,
    stop_types: Vec<String>,
    texture_info: bool,
    depth: usize,
    baseline: Option<PathBuf>,
    data_override: Option<PathBuf>,
    limit: Option<usize>,
    keep_unparsed: Vec<String>,
}

/// Prints the usage text readably (the caller's `Result` would print it escaped) and returns a short error.
fn usage_error(problem: &str) -> Box<dyn Error> {
    eprintln!("{CATALOG_USAGE}");
    if problem.is_empty() { "see usage above".into() } else { problem.to_owned().into() }
}

fn split_list(value: &str) -> impl Iterator<Item = String> + '_ {
    value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn parse_catalog_options(args: &[String]) -> Result<CatalogOptions, Box<dyn Error>> {
    let mut o = CatalogOptions {
        prefixes: Vec::new(),
        types: Vec::new(),
        all_types: false,
        matches: Vec::new(),
        excludes: Vec::new(),
        fields: Vec::new(),
        columns: Vec::new(),
        collect: Vec::new(),
        follow: 3,
        max_refs: 300,
        stop_types: Vec::new(),
        texture_info: false,
        depth: 6,
        baseline: None,
        data_override: None,
        limit: None,
        keep_unparsed: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let mut value = || -> Result<String, Box<dyn Error>> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| usage_error(&format!("{flag} needs a value")))
        };
        match flag {
            "--prefix" => o.prefixes.extend(split_list(&value()?).map(|s| s.to_ascii_lowercase())),
            "--type" => o.types.extend(split_list(&value()?).map(|s| s.to_ascii_lowercase())),
            "--all-types" => o.all_types = true,
            "--match" => o.matches.extend(split_list(&value()?).map(|s| s.to_ascii_lowercase())),
            "--exclude" => o.excludes.extend(split_list(&value()?).map(|s| s.to_ascii_lowercase())),
            "--fields" => o.fields.extend(split_list(&value()?)),
            "--columns" => o.columns.extend(split_list(&value()?)),
            "--collect" => {
                for spec in split_list(&value()?) {
                    let (name, types) = spec.split_once('=').ok_or_else(|| format!("--collect expects name=Type1|Type2, got {spec}"))?;
                    o.collect.push((name.to_owned(), types.split('|').map(|t| t.trim().to_ascii_lowercase()).collect()));
                }
            }
            "--follow" => o.follow = value()?.parse()?,
            "--max-refs" => o.max_refs = value()?.parse()?,
            "--stop-type" => o.stop_types.extend(split_list(&value()?).map(|s| s.to_ascii_lowercase())),
            "--texture-info" => o.texture_info = true,
            "--depth" => o.depth = value()?.parse()?,
            "--baseline" => o.baseline = Some(PathBuf::from(value()?)),
            "--data" => o.data_override = Some(PathBuf::from(value()?)),
            "--limit" => o.limit = Some(value()?.parse()?),
            "--keep-unparsed" => o.keep_unparsed.extend(split_list(&value()?)),
            "-h" | "--help" => return Err(usage_error("")),
            other => return Err(usage_error(&format!("Unknown option {other}"))),
        }
        i += 1;
    }
    if o.prefixes.is_empty() {
        o.prefixes.push("items/".into());
    }
    if o.types.is_empty() {
        o.types.push("itemdata".into());
    }
    if o.collect.is_empty() {
        for (name, types) in [
            ("meshes", "meshasset|meshset|objectblueprint"),
            ("textures", "textureasset"),
            ("presets", "preset"),
            ("other", "*"),
        ] {
            o.collect.push((name.into(), types.split('|').map(str::to_owned).collect()));
        }
    }
    Ok(o)
}

fn type_matches(type_name: &str, patterns: &[String]) -> bool {
    let lower = type_name.to_ascii_lowercase();
    patterns.iter().any(|p| p == "*" || lower.contains(p.as_str()))
}

fn guid_hex(guid: &[u8]) -> String {
    guid.iter().map(|b| format!("{b:02x}")).collect()
}

/// What an external pointer or exact-name string reaches.
#[derive(Clone, Serialize)]
struct CatalogRef {
    name: String,
    #[serde(rename = "type")]
    root_type: String,
    depth: usize,
    via: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    texture: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct CatalogAssetPath {
    type_id: Option<String>,
    kind: &'static str,
    name: String,
    resolved_type: Option<String>,
}

#[derive(Serialize)]
struct CatalogItem {
    path: String,
    guid: String,
    root_type: String,
    item_type: String,
    instance_types: Vec<String>,
    locations: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_since_baseline: Option<bool>,
    fields: serde_json::Map<String, serde_json::Value>,
    asset_paths: Vec<CatalogAssetPath>,
    collected: BTreeMap<String, Vec<String>>,
    references: Vec<CatalogRef>,
}

#[derive(Serialize)]
struct CatalogFile {
    data: String,
    prefixes: Vec<String>,
    types: Vec<String>,
    item_count: usize,
    items: Vec<CatalogItem>,
}

fn asset_type_kind(id: Option<&str>) -> &'static str {
    // Doc 15 (runtime item discovery): 1 morph preset, 2 base mesh, 3 appearance preset.
    match id {
        Some("1") => "morph_preset",
        Some("2") => "base_mesh",
        Some("3") => "appearance_preset",
        _ => "unknown",
    }
}

struct CatalogReader<'a> {
    source: &'a Source<'a>,
    index: &'a GlobalAssetIndex,
    docs: HashMap<String, Option<(Listed, Document)>>,
}

impl<'a> CatalogReader<'a> {
    /// Reads an EBX document by exact (lowercase) name; the first readable location wins.
    fn by_name(&mut self, name: &str) -> Option<(Listed, Document)> {
        let key = name.to_ascii_lowercase();
        if let Some(hit) = self.docs.get(&key) {
            return hit.clone();
        }
        let mut result = None;
        for location in self.index.by_name.get(&key).into_iter().flatten() {
            let Ok(bytes) = self.source.payload(location.entry.file, location.entry.size as usize) else { continue };
            if let Ok(document) = ebx::read(&bytes) {
                result = Some((location.entry.clone(), document));
                break;
            }
        }
        self.docs.insert(key, result.clone());
        result
    }

    /// An item entry for a document that is listed but does not parse: its path, locations and the parse error.
    fn unparsed_item(&self, path: &str, baseline: Option<&BTreeSet<String>>) -> Option<CatalogItem> {
        let locations = self.index.by_name.get(path)?;
        let first = locations.first()?;
        let error = match self.source.payload(first.entry.file, first.entry.size as usize) {
            Ok(bytes) => match ebx::read(&bytes) {
                Ok(_) => return None,
                Err(e) => e.to_string(),
            },
            Err(e) => format!("payload: {e}"),
        };
        let mut fields = serde_json::Map::new();
        fields.insert("parse_error".into(), serde_json::Value::String(error));
        Some(CatalogItem {
            path: first.entry.name.clone(),
            guid: String::new(),
            root_type: "(unparsed)".into(),
            item_type: "unparsed".into(),
            instance_types: Vec::new(),
            locations: locations.iter().map(|l| format!("{} :: {}", l.entry.toc, l.entry.bundle)).collect(),
            new_since_baseline: baseline.map(|b| !b.contains(path)),
            fields,
            asset_paths: Vec::new(),
            collected: BTreeMap::new(),
            references: Vec::new(),
        })
    }

    fn texture_info(&self, entry: &Listed, document: &Document) -> Option<serde_json::Value> {
        let rid = document.instances.iter().filter_map(|i| i.object.as_ref()).find_map(|o| match o.field("Resource") {
            Some(Value::Resource(r)) => Some(*r),
            _ => None,
        })?;
        let resource = self.source.resource(&entry.toc, &entry.bundle, rid).ok()?;
        let header = frostbite_formats::texture::read(&resource.bytes).ok()?;
        Some(serde_json::json!({
            "resource_id": format!("{rid:#018x}"),
            "width": header.width,
            "height": header.height,
            "depth": header.depth,
            "format": header.format,
            "mips": header.mip_count,
            "chunk": guid_hex(&header.chunk),
        }))
    }
}

/// Converts an EBX value to JSON: enums by member name, imports by asset name, internal pointers inlined.
fn value_json(
    document: &Document,
    descriptor: Option<usize>,
    value: &Value,
    depth: usize,
    max_depth: usize,
    names: &GuidNames,
    seen: &mut Vec<usize>,
) -> serde_json::Value {
    use serde_json::Value as J;
    match value {
        Value::Nothing => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Int(n) => match descriptor.and_then(|d| document.enum_member(d, *n)) {
            Some(member) => J::String(member.to_owned()),
            None => J::from(*n),
        },
        Value::UInt(n) => J::from(*n),
        Value::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null),
        Value::Str(bytes) => J::String(String::from_utf8_lossy(bytes).trim_end_matches(['\0', ' ']).to_owned()),
        Value::Guid(g) => J::String(guid_hex(g)),
        Value::Sha1(s) => J::String(guid_hex(s)),
        Value::Resource(r) => J::String(format!("res {r:#018x}")),
        Value::Pointer(Pointer::Null) => J::Null,
        Value::Pointer(Pointer::External(i)) => match document.imports.get(*i) {
            Some(import) => {
                let name = names.get(&import.file_guid).map(str::to_owned);
                serde_json::json!({ "$ref": name.unwrap_or_else(|| guid_hex(&import.file_guid)) })
            }
            None => J::Null,
        },
        Value::Pointer(Pointer::Internal(i)) => {
            let type_name = document.type_name(*i).unwrap_or("?").to_owned();
            if depth >= max_depth || seen.contains(i) {
                return serde_json::json!({ "$instance": i, "$type": type_name });
            }
            let Some(object) = document.instances.get(*i).and_then(|x| x.object.as_ref()) else {
                return serde_json::json!({ "$instance": i, "$type": type_name });
            };
            seen.push(*i);
            let mut map = object_json(document, object, depth + 1, max_depth, names, seen, None);
            seen.pop();
            map.insert("$type".into(), J::String(type_name));
            J::Object(map)
        }
        Value::Object(object) => {
            let mut map = object_json(document, object, depth + 1, max_depth, names, seen, None);
            if let Some(t) = document.types.get(object.descriptor) {
                map.insert("$type".into(), J::String(t.name.clone()));
            }
            J::Object(map)
        }
        Value::Array(items, _) => {
            if depth >= max_depth {
                return serde_json::json!({ "$array_len": items.len() });
            }
            J::Array(items.iter().map(|v| value_json(document, descriptor, v, depth + 1, max_depth, names, seen)).collect())
        }
        other => J::String(format!("{other:?}")),
    }
}

fn object_json(
    document: &Document,
    object: &ebx::Object,
    depth: usize,
    max_depth: usize,
    names: &GuidNames,
    seen: &mut Vec<usize>,
    only: Option<&[String]>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for field in &object.fields {
        if let Some(only) = only {
            if !only.is_empty() && !only.iter().any(|f| f.eq_ignore_ascii_case(&field.name)) {
                continue;
            }
        }
        if matches!(field.value, Value::Nothing) {
            continue;
        }
        map.insert(field.name.clone(), value_json(document, Some(field.descriptor), &field.value, depth, max_depth, names, seen));
    }
    map
}

/// Every exact link out of a document: import file GUIDs and strings that are exactly an indexed EBX name.
fn document_links(document: &Document, index: &GlobalAssetIndex) -> Vec<(String, &'static str)> {
    fn strings(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Str(bytes) => {
                let s = String::from_utf8_lossy(bytes).trim_end_matches(['\0', ' ']).to_owned();
                if s.contains('/') {
                    out.push(s);
                }
            }
            Value::Object(o) => o.fields.iter().for_each(|f| strings(&f.value, out)),
            Value::Array(items, _) => items.iter().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    let mut links = Vec::new();
    let mut used = BTreeSet::new();
    for instance in &document.instances {
        let Some(object) = &instance.object else { continue };
        for field in &object.fields {
            let mut uses = BTreeMap::new();
            collect_external_pointer_uses(&field.value, &mut uses);
            used.extend(uses.into_keys());
            let mut found = Vec::new();
            strings(&field.value, &mut found);
            for s in found {
                if index.by_name.contains_key(&s.to_ascii_lowercase()) {
                    links.push((s, "name"));
                }
            }
        }
    }
    for i in used {
        if let Some(import) = document.imports.get(i) {
            if let Some(name) = index.guid_names.get(&import.file_guid) {
                links.push((name.to_owned(), "import"));
            }
        }
    }
    links
}

fn path_lookup<'v>(value: &'v serde_json::Value, path: &str) -> Option<&'v serde_json::Value> {
    let mut current = value;
    for part in path.split('.') {
        current = match current {
            serde_json::Value::Object(map) => map.iter().find(|(k, _)| k.eq_ignore_ascii_case(part)).map(|(_, v)| v)?,
            serde_json::Value::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn cell_text(value: Option<&serde_json::Value>) -> String {
    match value {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Object(map)) if map.contains_key("$ref") => map["$ref"].as_str().unwrap_or_default().to_owned(),
        Some(other) => other.to_string(),
    }
}

fn csv_escape(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

pub(crate) fn run_catalog_export(args: Vec<std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = args.into_iter().map(|a| a.to_string_lossy().into_owned()).collect();
    if args.len() < 3 || args.iter().take(3).any(|a| a.starts_with("--")) {
        return Err(usage_error("Missing <Data|.bin> <oodle.dll> <output folder>"));
    }
    let options = parse_catalog_options(&args[3..])?;
    let output_dir = PathBuf::from(&args[2]);
    fs::create_dir_all(&output_dir)?;

    let (data_root, cached) = resolve_index_input(PathBuf::from(&args[0]))?;
    let data_root = options.data_override.clone().unwrap_or(data_root);
    let folder = Folder::open(&data_root)?;
    let oodle = unsafe { Oodle::load(Path::new(&args[1]), Version::V9)? };
    let source = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };
    let (index, _unread) = get_or_build_index(cached, &source, &folder, "install")?;

    let baseline: Option<BTreeSet<String>> = match &options.baseline {
        Some(path) => {
            let json: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
            let items = json.get("items").and_then(|v| v.as_array()).ok_or("baseline has no items array")?;
            Some(items.iter().filter_map(|i| i.get("path")?.as_str().map(str::to_ascii_lowercase)).collect())
        }
        None => None,
    };

    let mut candidates: Vec<&String> = index
        .by_name
        .keys()
        .filter(|name| options.prefixes.iter().any(|p| name.starts_with(p.as_str())))
        .filter(|name| options.matches.is_empty() || options.matches.iter().any(|m| name.contains(m.as_str())))
        .filter(|name| !options.excludes.iter().any(|m| name.contains(m.as_str())))
        .collect();
    candidates.sort();
    println!("Scanning {} documents under {:?}...", candidates.len(), options.prefixes);

    let mut reader = CatalogReader { source: &source, index: &index, docs: HashMap::new() };
    let mut type_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut items = Vec::new();

    for (n, path) in candidates.iter().enumerate() {
        if options.limit.is_some_and(|limit| items.len() >= limit) {
            break;
        }
        if n % 500 == 0 && n > 0 {
            println!("  {n}/{} scanned, {} items", candidates.len(), items.len());
        }
        let Some((entry, document)) = reader.by_name(path) else {
            if options.keep_unparsed.iter().any(|m| path.contains(m.as_str())) {
                if let Some(item) = reader.unparsed_item(path, baseline.as_ref()) {
                    *type_counts.entry("(unparsed)".into()).or_default() += 1;
                    items.push(item);
                }
            }
            continue;
        };
        *type_counts.entry(document.root_type.clone()).or_default() += 1;

        let instance_types: Vec<String> = (0..document.instances.len()).filter_map(|i| document.type_name(i).map(str::to_owned)).collect();
        let item_instance = (0..document.instances.len())
            .find(|i| options.all_types || document.type_name(*i).is_some_and(|t| type_matches(t, &options.types)));
        let Some(item_instance) = item_instance.or(if options.all_types { Some(0) } else { None }) else { continue };
        let Some(object) = document.instances.get(item_instance).and_then(|i| i.object.as_ref()) else { continue };

        let mut seen = vec![item_instance];
        let fields = object_json(&document, object, 0, options.depth, &index.guid_names, &mut seen, Some(&options.fields));

        let mut asset_paths: Vec<CatalogAssetPath> = extract_asset_paths(&document)
            .into_iter()
            .map(|p| CatalogAssetPath {
                kind: asset_type_kind(p.asset_type_id.as_deref()),
                resolved_type: reader.by_name(&p.asset_name).map(|(_, d)| d.root_type),
                type_id: p.asset_type_id,
                name: p.asset_name,
            })
            .collect();
        asset_paths.sort_by(|a, b| a.type_id.cmp(&b.type_id).then(a.name.cmp(&b.name)));

        // Breadth-first over exact links.
        let mut references: Vec<CatalogRef> = Vec::new();
        let mut visited: BTreeSet<String> = BTreeSet::from([path.to_string()]);
        let mut frontier: Vec<(String, Document)> = vec![(path.to_string(), document.clone())];
        for depth in 1..=options.follow {
            let mut next = Vec::new();
            for (from, doc) in &frontier {
                if depth > 1 && type_matches(&doc.root_type, &options.stop_types) && !options.stop_types.is_empty() {
                    continue;
                }
                for (name, via) in document_links(doc, &index) {
                    if visited.len() >= options.max_refs || !visited.insert(name.to_ascii_lowercase()) {
                        continue;
                    }
                    let Some((ref_entry, ref_doc)) = reader.by_name(&name) else { continue };
                    let texture = if options.texture_info && ref_doc.root_type.to_ascii_lowercase().contains("texture") {
                        reader.texture_info(&ref_entry, &ref_doc)
                    } else {
                        None
                    };
                    references.push(CatalogRef {
                        name: ref_entry.name.clone(),
                        root_type: ref_doc.root_type.clone(),
                        depth,
                        via: format!("{via} from {from}"),
                        texture,
                    });
                    next.push((ref_entry.name.clone(), ref_doc));
                }
            }
            frontier = next;
        }

        let mut collected: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for reference in &references {
            if let Some((bucket, _)) = options.collect.iter().find(|(_, types)| type_matches(&reference.root_type, types)) {
                collected.entry(bucket.clone()).or_default().push(reference.name.clone());
            }
        }

        let locations = index
            .by_name
            .get(path.as_str())
            .into_iter()
            .flatten()
            .map(|l| format!("{} :: {}", l.entry.toc, l.entry.bundle))
            .collect();

        items.push(CatalogItem {
            path: entry.name.clone(),
            guid: guid_hex(&document.file_guid),
            root_type: document.root_type.clone(),
            item_type: document.type_name(item_instance).unwrap_or("?").to_owned(),
            instance_types,
            locations,
            new_since_baseline: baseline.as_ref().map(|b| !b.contains(path.as_str())),
            fields,
            asset_paths,
            collected,
            references,
        });
    }

    // Columns: explicit, or every top-level scalar field seen on any item.
    let columns: Vec<String> = if !options.columns.is_empty() {
        options.columns.clone()
    } else {
        let mut seen = BTreeSet::new();
        let mut ordered = Vec::new();
        for item in &items {
            for (key, value) in &item.fields {
                let scalar = !matches!(value, serde_json::Value::Array(_) | serde_json::Value::Object(_))
                    || value.get("$ref").is_some();
                if scalar && seen.insert(key.clone()) {
                    ordered.push(key.clone());
                }
            }
        }
        ordered
    };
    let buckets: Vec<String> = options.collect.iter().map(|(name, _)| name.clone()).collect();

    let mut csv = String::new();
    let mut header = vec!["path".to_owned(), "item_type".to_owned()];
    if baseline.is_some() {
        header.push("new".into());
    }
    header.extend(columns.iter().cloned());
    header.push("asset_paths".into());
    header.extend(buckets.iter().cloned());
    let _ = writeln!(csv, "{}", header.iter().map(|h| csv_escape(h)).collect::<Vec<_>>().join(","));

    let mut text = String::new();
    for item in &items {
        let fields = serde_json::Value::Object(item.fields.clone());
        let asset_paths = item.asset_paths.iter().map(|a| format!("{}:{}", a.kind, a.name)).collect::<Vec<_>>().join(";");
        let mut row = vec![item.path.clone(), item.item_type.clone()];
        if let Some(new) = item.new_since_baseline {
            row.push(new.to_string());
        }
        row.extend(columns.iter().map(|c| cell_text(path_lookup(&fields, c))));
        row.push(asset_paths);
        row.extend(buckets.iter().map(|b| item.collected.get(b).map(|v| v.join(";")).unwrap_or_default()));
        let _ = writeln!(csv, "{}", row.iter().map(|c| csv_escape(c)).collect::<Vec<_>>().join(","));

        let _ = writeln!(text, "{}{}", item.path, if item.new_since_baseline == Some(true) { "  [NEW]" } else { "" });
        let _ = writeln!(text, "  type: {}", item.item_type);
        for column in &columns {
            let cell = cell_text(path_lookup(&fields, column));
            if !cell.is_empty() {
                let _ = writeln!(text, "  {column}: {cell}");
            }
        }
        for a in &item.asset_paths {
            let _ = writeln!(text, "  asset {} ({}): {}{}", a.type_id.as_deref().unwrap_or("?"), a.kind, a.name,
                a.resolved_type.as_deref().map(|t| format!(" [{t}]")).unwrap_or_else(|| " [not found]".into()));
        }
        for (bucket, names) in &item.collected {
            let _ = writeln!(text, "  {bucket}: {}", names.len());
            for name in names {
                let _ = writeln!(text, "    {name}");
            }
        }
        text.push('\n');
    }

    let mut types_text = String::new();
    let mut by_count: Vec<_> = type_counts.iter().collect();
    by_count.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for (type_name, count) in by_count {
        let _ = writeln!(types_text, "{count:>7}  {type_name}");
    }

    let catalog = CatalogFile {
        data: data_root.display().to_string(),
        prefixes: options.prefixes.clone(),
        types: if options.all_types { vec!["*".into()] } else { options.types.clone() },
        item_count: items.len(),
        items,
    };
    fs::write(output_dir.join("catalog.json"), serde_json::to_vec_pretty(&catalog)?)?;
    fs::write(output_dir.join("catalog.txt"), text)?;
    fs::write(output_dir.join("catalog.csv"), csv)?;
    fs::write(output_dir.join("types.txt"), types_text)?;

    println!("Items exported: {}", catalog.item_count);
    if let Some(_) = &baseline {
        let new = catalog.items.iter().filter(|i| i.new_since_baseline == Some(true)).count();
        println!("New since baseline: {new}");
    }
    println!("Wrote catalog.json, catalog.txt, catalog.csv and types.txt to {}", output_dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_defaults_and_lists() {
        let args: Vec<String> = ["--type", "ItemData,KitPart", "--match", "Cust_Tops", "--collect", "tex=TextureAsset|Thumb", "--follow", "2"]
            .iter().map(|s| s.to_string()).collect();
        let o = parse_catalog_options(&args).unwrap();
        assert_eq!(o.prefixes, vec!["items/"]);
        assert_eq!(o.types, vec!["itemdata", "kitpart"]);
        assert_eq!(o.matches, vec!["cust_tops"]);
        assert_eq!(o.collect, vec![("tex".to_owned(), vec!["textureasset".to_owned(), "thumb".to_owned()])]);
        assert_eq!(o.follow, 2);
        assert!(parse_catalog_options(&["--nope".to_owned()]).is_err());
        assert!(parse_catalog_options(&["--follow".to_owned()]).is_err());
    }

    #[test]
    fn type_patterns() {
        assert!(type_matches("DelMarCustomizationItemData", &["itemdata".into()]));
        assert!(!type_matches("TextureAsset", &["itemdata".into()]));
        assert!(type_matches("Anything", &["*".into()]));
    }

    #[test]
    fn dotted_lookup_and_cells() {
        let v = serde_json::json!({"AssetPaths": [{"AssetName": "a/b"}], "Brand": {"$ref": "brands/x"}, "Price": 300});
        assert_eq!(cell_text(path_lookup(&v, "assetpaths.0.AssetName")), "a/b");
        assert_eq!(cell_text(path_lookup(&v, "Brand")), "brands/x");
        assert_eq!(cell_text(path_lookup(&v, "Price")), "300");
        assert_eq!(cell_text(path_lookup(&v, "Missing.x")), "");
        assert_eq!(csv_escape("a,\"b\""), "\"a,\"\"b\"\"\"");
        assert_eq!(asset_type_kind(Some("3")), "appearance_preset");
    }
}
