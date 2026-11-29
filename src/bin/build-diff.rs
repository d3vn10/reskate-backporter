//! Compares the assets two installs share by name: which EBX documents and resources are byte-identical,
//! which differ only in bytes, which differ in values, which differ in type schema or identity (file GUID, rid).
//!
//! Usage: build-diff <source Data> <reskate Data> <oo2core_9_win64.dll> <report.txt>
//!
//! Every TOC outside `levels/` and `loc/` is read. Names are matched case-insensitively; where a name is held by
//! several bundles the first listing is used. This is evidence about how builds differ, not a replacement rule.

use std::{
    collections::{BTreeMap, HashMap},
    env,
    error::Error,
    fmt::Write as _,
    fs,
    path::Path,
};

use frostbite_formats::{
    bundle::Kind,
    ebx::{self, Document, Value},
    folder::{Folder, Source},
    listing::Listed,
};
use primase_foundations::compress::oodle::{Oodle, Version};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Inventory {
    ebx: HashMap<String, Listed>,
    res: HashMap<(String, u32), Listed>,
    chunks: HashMap<String, Listed>,
    unread: Vec<String>,
}

fn inventory(source: &Source, folder: &Folder) -> Result<Inventory> {
    let mut inv = Inventory { ebx: HashMap::new(), res: HashMap::new(), chunks: HashMap::new(), unread: Vec::new() };
    for toc in &folder.tocs {
        let lower = toc.to_ascii_lowercase();
        if lower.contains("/levels/") || lower.contains("/loc/") {
            continue;
        }
        let listing = match source.listing(toc) {
            Ok(listing) => listing,
            Err(error) => {
                inv.unread.push(format!("{toc}: {error}"));
                continue;
            }
        };
        for (bundle, reason) in &listing.unread {
            inv.unread.push(format!("{toc} :: {bundle}: {reason}"));
        }
        for entry in listing.entries() {
            match entry.kind {
                Kind::Ebx => {
                    inv.ebx.entry(entry.name.to_ascii_lowercase()).or_insert(entry);
                }
                Kind::Res => {
                    let key = (entry.name.to_ascii_lowercase(), entry.resource_type.unwrap_or(0));
                    inv.res.entry(key).or_insert(entry);
                }
                Kind::Chunk => {
                    inv.chunks.entry(entry.name.to_ascii_lowercase()).or_insert(entry);
                }
            }
        }
    }
    Ok(inv)
}


fn chunk_bytes(src: &Source, inv: &Inventory, guid: &[u8; 16]) -> Option<Vec<u8>> {
    let e = inv.chunks.get(&frostbite_formats::hex(guid))?;
    src.payload(e.file, e.size as usize).ok()
}

/// For a resource whose id differs between builds: whether its content (ignoring the ids and chunk GUIDs it names) is the same.
fn rid_differs_kind(src: &Source, rs: &Source, ea: &Listed, eb: &Listed, a: &Inventory, b: &Inventory) -> &'static str {
    let (Ok(x), Ok(y)) = (src.payload(ea.file, ea.size as usize), rs.payload(eb.file, eb.size as usize)) else {
        return "rid_differs_unreadable";
    };
    match ea.resource_type {
        Some(frostbite_formats::TEXTURE) => {
            let (Ok(mut ha), Ok(hb)) = (frostbite_formats::texture::read(&x), frostbite_formats::texture::read(&y)) else {
                return "rid_differs_unparsed";
            };
            let (ca, cb) = (chunk_bytes(src, a, &ha.chunk), chunk_bytes(rs, b, &hb.chunk));
            ha.chunk = hb.chunk;
            let header_same = ha == hb;
            match (header_same, ca, cb) {
                (true, Some(p), Some(q)) if p == q => "rid_differs_content_same",
                (true, Some(_), Some(_)) => "rid_differs_pixels_differ",
                (false, _, _) => "rid_differs_header_differs",
                _ => "rid_differs_chunk_missing",
            }
        }
        Some(frostbite_formats::MESHSET) => {
            let (Ok(mut ma), Ok(mb)) = (frostbite_formats::meshset::read(&x), frostbite_formats::meshset::read(&y)) else {
                return "rid_differs_unparsed";
            };
            let chunks_same = ma.lods.len() == mb.lods.len()
                && ma.lods.iter().zip(&mb.lods).all(|(p, q)| {
                    match (chunk_bytes(src, a, &p.chunk), chunk_bytes(rs, b, &q.chunk)) {
                        (Some(u), Some(v)) => u == v,
                        _ => p.chunk == [0; 16] && q.chunk == [0; 16],
                    }
                });
            for (p, q) in ma.lods.iter_mut().zip(&mb.lods) {
                p.chunk = q.chunk;
            }
            match (ma == mb, chunks_same) {
                (true, true) => "rid_differs_content_same",
                (true, false) => "rid_differs_geometry_differs",
                _ => "rid_differs_meshset_differs",
            }
        }
        _ => if x == y { "rid_differs_bytes_same" } else { "rid_differs_bytes_differ" },
    }
}

fn guid_text(g: &[u8; 16]) -> String {
    frostbite_formats::guid_text(g)
}

/// (type name, type GUID, signature) of every type a document defines, sorted.
fn schema(doc: &Document) -> Vec<(String, [u8; 16], u32)> {
    let mut out: Vec<_> = doc.types.iter().map(|t| (t.name.clone(), t.guid, t.signature)).collect();
    out.sort();
    out
}

/// Whether the instances hold the same GUIDs and the same typed values.
fn same_values(a: &Document, b: &Document) -> bool {
    a.instances.len() == b.instances.len()
        && a.instances
            .iter()
            .zip(&b.instances)
            .all(|(x, y)| x.guid == y.guid && x.exported == y.exported && x.object == y.object)
}

fn short(v: &Value) -> String {
    let mut text = format!("{v:?}");
    if text.len() > 90 {
        text.truncate(90);
        text.push_str("...");
    }
    text
}

/// The paths of the values that differ between two values of the same field.
fn diff_paths(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    if out.len() >= 8 {
        return;
    }
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (fx, fy) in x.fields.iter().zip(&y.fields) {
                diff_paths(&fx.value, &fy.value, &format!("{path}.{}", fx.name), out);
            }
            if x.fields.len() != y.fields.len() {
                out.push(format!("{path}: field count {} != {}", x.fields.len(), y.fields.len()));
            }
        }
        (Value::Array(x, _), Value::Array(y, _)) if x.len() == y.len() => {
            for (i, (vx, vy)) in x.iter().zip(y).enumerate() {
                diff_paths(vx, vy, &format!("{path}[{i}]"), out);
            }
        }
        (Value::Array(x, _), Value::Array(y, _)) => out.push(format!("{path}: array length {} != {}", x.len(), y.len())),
        _ if a != b => out.push(format!("{path}: {} != {}", short(a), short(b))),
        _ => {}
    }
}

#[derive(Default)]
struct Bucket {
    count: usize,
    examples: Vec<String>,
}

impl Bucket {
    fn add(&mut self, name: &str) {
        self.count += 1;
        if self.examples.len() < 4 {
            self.examples.push(name.to_owned());
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 4 {
        return Err("Usage: build-diff <source Data> <reskate Data> <oo2core_9_win64.dll> <report.txt>".into());
    }
    let oodle = unsafe { Oodle::load(Path::new(&args[2]), Version::V9)? };
    let src_folder = Folder::open(Path::new(&args[0]))?;
    let rs_folder = Folder::open(Path::new(&args[1]))?;
    let src = Source { folder: &src_folder, base: Some(&src_folder), oodle: Some(&oodle) };
    let rs = Source { folder: &rs_folder, base: Some(&rs_folder), oodle: Some(&oodle) };

    eprintln!("Listing source...");
    let a = inventory(&src, &src_folder)?;
    eprintln!("Listing ReSkate...");
    let b = inventory(&rs, &rs_folder)?;

    let mut report = String::new();
    let _ = writeln!(report, "Source: {}  ReSkate: {}", args[0].to_string_lossy(), args[1].to_string_lossy());
    let _ = writeln!(report, "EBX: source {} reskate {}; resources: {} / {}; chunks: {} / {}", a.ebx.len(), b.ebx.len(), a.res.len(), b.res.len(), a.chunks.len(), b.chunks.len());
    let _ = writeln!(report, "Unread bundles: source {} reskate {}", a.unread.len(), b.unread.len());

    // --- EBX ---
    let mut only_source = 0usize;
    let mut buckets: BTreeMap<&'static str, Bucket> = BTreeMap::new();
    let mut by_type: BTreeMap<(String, &'static str), usize> = BTreeMap::new();
    let mut schema_diffs: BTreeMap<String, usize> = BTreeMap::new();
    let detail_types: Vec<String> = env::var("DIFF_TYPES").unwrap_or_default().split(',').filter(|t| !t.is_empty()).map(str::to_owned).collect();
    let mut detail_count: BTreeMap<String, usize> = BTreeMap::new();
    let mut details = String::new();
    let mut names: Vec<_> = a.ebx.keys().collect();
    names.sort();
    let total = names.len();
    for (n, name) in names.into_iter().enumerate() {
        if n % 5000 == 0 {
            eprintln!("EBX {n}/{total}");
        }
        let ea = &a.ebx[name];
        let Some(eb) = b.ebx.get(name) else {
            only_source += 1;
            continue;
        };
        let (pa, pb) = match (src.payload(ea.file, ea.size as usize), rs.payload(eb.file, eb.size as usize)) {
            (Ok(x), Ok(y)) => (x, y),
            _ => {
                buckets.entry("unreadable_payload").or_default().add(name);
                continue;
            }
        };
        let kind = if pa == pb {
            "identical_bytes"
        } else {
            match (ebx::read(&pa), ebx::read(&pb)) {
                (Ok(da), Ok(db)) => {
                    let root = da.root_type.clone();
                    let k = if da.file_guid != db.file_guid {
                        "file_guid_differs"
                    } else if schema(&da) != schema(&db) {
                        let (sa, sb) = (schema(&da), schema(&db));
                        for t in sa.iter().filter(|t| !sb.contains(t)) {
                            *schema_diffs.entry(format!("{} (source side)", t.0)).or_default() += 1;
                        }
                        "type_schema_differs"
                    } else if same_values(&da, &db) {
                        if da.imports == db.imports { "same_values_different_bytes" } else { "imports_differ" }
                    } else {
                        "values_differ_same_schema"
                    };
                    if k == "values_differ_same_schema" && detail_types.iter().any(|t| *t == root) {
                        let shown = detail_count.entry(root.clone()).or_default();
                        if *shown < 3 {
                            *shown += 1;
                            let mut paths = Vec::new();
                            for (i, (x, y)) in da.instances.iter().zip(&db.instances).enumerate() {
                                if let (Some(ox), Some(oy)) = (&x.object, &y.object) {
                                    diff_paths(&Value::Object(Box::new(ox.clone())), &Value::Object(Box::new(oy.clone())), &format!("#{i}"), &mut paths);
                                }
                            }
                            let _ = writeln!(details, "{root}  {name}");
                            for p in paths {
                                let _ = writeln!(details, "    {p}");
                            }
                        }
                    }
                    if k == "type_schema_differs" && detail_types.iter().any(|t| *t == root) {
                        let shown = detail_count.entry(format!("schema:{root}")).or_default();
                        if *shown < 2 {
                            *shown += 1;
                            let _ = writeln!(details, "SCHEMA {root}  {name}: source-only {:?}; reskate-only {:?}",
                                schema(&da).iter().filter(|t| !schema(&db).contains(t)).map(|t| t.0.clone()).collect::<Vec<_>>(),
                                schema(&db).iter().filter(|t| !schema(&da).contains(t)).map(|t| t.0.clone()).collect::<Vec<_>>());
                        }
                    }
                    *by_type.entry((root, k)).or_default() += 1;
                    k
                }
                _ => "parse_error",
            }
        };
        buckets.entry(kind).or_default().add(name);
    }
    let _ = writeln!(report, "\n== EBX documents present in both (matched by name) ==");
    let _ = writeln!(report, "only in source: {only_source}");
    for (kind, bucket) in &buckets {
        let _ = writeln!(report, "{kind}: {}   e.g. {}", bucket.count, bucket.examples.join(" | "));
    }
    let _ = writeln!(report, "\nNon-identical by root type:");
    let mut rows: Vec<_> = by_type.iter().collect();
    rows.sort_by(|x, y| y.1.cmp(x.1));
    for ((root, kind), count) in rows.iter().take(60) {
        let _ = writeln!(report, "  {count:6}  {root}  [{kind}]");
    }
    let _ = writeln!(report, "\nType descriptors only on the source side of a schema difference:");
    let mut sd: Vec<_> = schema_diffs.iter().collect();
    sd.sort_by(|x, y| y.1.cmp(x.1));
    for (t, count) in sd.iter().take(30) {
        let _ = writeln!(report, "  {count:6}  {t}");
    }

    // --- resources ---
    let mut rb: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut rtypes: BTreeMap<(u32, &'static str), usize> = BTreeMap::new();
    let mut keys: Vec<_> = a.res.keys().collect();
    keys.sort();
    for key in keys {
        let ea = &a.res[key];
        let Some(eb) = b.res.get(key) else {
            rb.entry("only_in_source".into()).or_default().add(&key.0);
            continue;
        };
        let kind = if ea.resource_id != eb.resource_id {
            rid_differs_kind(&src, &rs, ea, eb, &a, &b)
        } else {
            match (src.payload(ea.file, ea.size as usize), rs.payload(eb.file, eb.size as usize)) {
                (Ok(x), Ok(y)) if x == y => "identical_bytes",
                (Ok(_), Ok(_)) => "same_rid_bytes_differ",
                _ => "unreadable_payload",
            }
        };
        *rtypes.entry((key.1, kind)).or_default() += 1;
        rb.entry(kind.into()).or_default().add(&key.0);
    }
    let _ = writeln!(report, "\n== Resources present in both (matched by name and type) ==");
    for (kind, bucket) in &rb {
        let _ = writeln!(report, "{kind}: {}   e.g. {}", bucket.count, bucket.examples.join(" | "));
    }
    let _ = writeln!(report, "by resource type:");
    for ((rtype, kind), count) in &rtypes {
        let _ = writeln!(report, "  {count:6}  type {rtype:#010x}  [{kind}]");
    }

    // --- chunks ---
    let common = a.chunks.keys().filter(|g| b.chunks.contains_key(*g)).count();
    let _ = writeln!(report, "\n== Details ==\n{details}");
    let _ = writeln!(report, "\n== Chunks ==\nin both: {common}; only in source: {}; only in ReSkate: {}", a.chunks.len() - common, b.chunks.len() - common);
    let _ = writeln!(report, "\n(file GUID text example) {}", guid_text(&[0; 16]));
    for line in a.unread.iter().take(5) {
        let _ = writeln!(report, "unread(source): {line}");
    }
    for line in b.unread.iter().take(5) {
        let _ = writeln!(report, "unread(reskate): {line}");
    }
    fs::write(Path::new(&args[3]), &report)?;
    println!("{report}");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("build-diff failed: {error}");
        std::process::exit(1);
    }
}
