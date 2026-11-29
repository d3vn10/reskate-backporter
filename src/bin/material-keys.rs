//! Checks whether the shader material keys a newer build's MeshSets use exist in ReSkate.
//!
//! Every MeshSet section names a material key (u64 at +0x138). The game draws a section through the program lookup
//! row (ExpressionShaderDatabase, 0xE2E6955B), the ShaderBlockDepot entry (0x73312045) and the streamable texture set
//! row (0x2D254A89) of that key, looked up across loaded bundles. A cosmetic mod adds assets but these tables belong to
//! the game's shader databases, so a key ReSkate does not hold means the section cannot draw as authored.
//!
//! Usage: material-keys <source Data> <reskate Data> <oo2core_9_win64.dll> <report.txt> [name filter ...]
//! A filter is a case-insensitive substring of a MeshSet name; without one, every MeshSet only in the source build
//! or with a different section-key list is checked.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env,
    error::Error,
    fmt::Write as _,
    fs,
    path::Path,
};

use frostbite_formats::{
    bundle::Kind,
    depot,
    folder::{Folder, Source},
    listing::Listed,
    lookup, meshset,
};
use primase_foundations::compress::oodle::{Oodle, Version};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Default)]
struct Keys {
    programs: BTreeMap<u64, String>,
    depots: BTreeMap<u64, String>,
    texture_sets: BTreeSet<u64>,
    /// MeshSet name -> (location, section (LOD, material name, key) list).
    meshsets: HashMap<String, (Listed, Vec<(usize, String, u64)>)>,
    errors: Vec<String>,
}

fn collect(src: &Source, folder: &Folder) -> Keys {
    let mut k = Keys::default();
    for toc in &folder.tocs {
        if toc.to_ascii_lowercase().contains("/loc/") {
            continue;
        }
        let listing = match src.listing(toc) {
            Ok(l) => l,
            Err(e) => {
                k.errors.push(format!("{toc}: {e}"));
                continue;
            }
        };
        for e in listing.entries().filter(|e| e.kind == Kind::Res) {
            let (Some(rtype), Some(rid)) = (e.resource_type, e.resource_id) else { continue };
            match rtype {
                lookup::PROGRAM_LOOKUP | depot::RTYPE => {
                    match src.resource(&e.toc, &e.bundle, rid) {
                        Ok(r) if rtype == lookup::PROGRAM_LOOKUP => match lookup::read_programs(&r.bytes, &r.meta) {
                            Ok(t) => { for key in t.rows.keys() { k.programs.entry(*key).or_insert_with(|| format!("{} :: {} :: {}", e.toc, e.bundle, e.name)); } }
                            Err(err) => k.errors.push(format!("program lookup {}: {err}", e.name)),
                        },
                        Ok(r) => match depot::read(&r.bytes, &r.meta) {
                            Ok(d) => { for (key, _) in &d.entries { k.depots.entry(*key).or_insert_with(|| format!("{} :: {} :: {}", e.toc, e.bundle, e.name)); } }
                            Err(err) => k.errors.push(format!("depot {}: {err}", e.name)),
                        },
                        Err(err) => k.errors.push(format!("{}: {err}", e.name)),
                    }
                }
                lookup::TEXTURE_LOOKUP => match src.payload(e.file, e.size as usize) {
                    Ok(bytes) => match lookup::read_texture_sets(&bytes) {
                        Ok(rows) => k.texture_sets.extend(rows.iter().map(|(key, _)| *key)),
                        Err(err) => k.errors.push(format!("texture sets {}: {err}", e.name)),
                    },
                    Err(err) => k.errors.push(format!("{}: {err}", e.name)),
                },
                frostbite_formats::MESHSET => {
                    let name = e.name.to_ascii_lowercase();
                    if k.meshsets.contains_key(&name) {
                        continue;
                    }
                    match src.payload(e.file, e.size as usize).map_err(|x| x.to_string())
                        .and_then(|b| meshset::read(&b).map_err(|x| x.to_string()))
                    {
                        Ok(m) => {
                            let sections = m.lods.iter().enumerate()
                                .flat_map(|(i, l)| l.sections.iter().map(move |s| (i, s.name.clone(), s.key)))
                                .collect();
                            k.meshsets.insert(name, (e, sections));
                        }
                        Err(err) => k.errors.push(format!("meshset {}: {err}", e.name)),
                    }
                }
                _ => {}
            }
        }
    }
    k
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() < 4 {
        return Err("Usage: material-keys <source Data> <reskate Data> <oo2core_9_win64.dll> <report.txt> [name filter ...]".into());
    }
    let filters: Vec<String> = args[4..].iter().map(|f| f.to_ascii_lowercase()).collect();
    let oodle = unsafe { Oodle::load(Path::new(&args[2]), Version::V9)? };
    let src_folder = Folder::open(Path::new(&args[0]))?;
    let rs_folder = Folder::open(Path::new(&args[1]))?;
    let src = Source { folder: &src_folder, base: Some(&src_folder), oodle: Some(&oodle) };
    let rs = Source { folder: &rs_folder, base: Some(&rs_folder), oodle: Some(&oodle) };
    eprintln!("Reading source...");
    let a = collect(&src, &src_folder);
    eprintln!("Reading ReSkate...");
    let b = collect(&rs, &rs_folder);

    let mut out = String::new();
    let _ = writeln!(out, "Source: {}\nReSkate: {}", args[0], args[1]);
    for (label, k) in [("source", &a), ("reskate", &b)] {
        let _ = writeln!(out, "{label}: program-lookup keys {}, depot keys {}, texture-set keys {}, MeshSets {}, read errors {}",
            k.programs.len(), k.depots.len(), k.texture_sets.len(), k.meshsets.len(), k.errors.len());
    }
    let new_programs = a.programs.keys().filter(|x| !b.programs.contains_key(x)).count();
    let _ = writeln!(out, "program-lookup keys only in source: {new_programs}; depot keys only in source: {}",
        a.depots.keys().filter(|x| !b.depots.contains_key(x)).count());

    let mut names: Vec<_> = a.meshsets.keys().cloned().collect();
    names.sort();
    let mut summary: BTreeMap<&str, usize> = BTreeMap::new();
    let mut detail = String::new();
    for name in names {
        let (entry, sections) = &a.meshsets[&name];
        let selected = if filters.is_empty() {
            match b.meshsets.get(&name) {
                None => true,
                Some((_, rs_sections)) => rs_sections.iter().map(|s| s.2).collect::<Vec<_>>()
                    != sections.iter().map(|s| s.2).collect::<Vec<_>>(),
            }
        } else {
            filters.iter().any(|f| name.contains(f.as_str()))
        };
        if !selected {
            continue;
        }
        let keys: BTreeSet<u64> = sections.iter().map(|s| s.2).collect();
        let missing: Vec<u64> = keys.iter().copied()
            .filter(|key| !(b.programs.contains_key(key) && b.depots.contains_key(key)))
            .collect();
        let status = if missing.is_empty() { "all_keys_in_reskate" } else if missing.len() == keys.len() { "no_keys_in_reskate" } else { "some_keys_missing" };
        *summary.entry(status).or_default() += 1;
        let in_rs = if b.meshsets.contains_key(&name) { "also in ReSkate (different keys)" } else { "only in source" };
        if !missing.is_empty() || !filters.is_empty() {
            let _ = writeln!(detail, "\n{name}  [{status}; {in_rs}]  bundle {}", entry.bundle);
            for key in &keys {
                let mats: BTreeSet<&str> = sections.iter().filter(|s| s.2 == *key).map(|s| s.1.as_str()).collect();
                let _ = writeln!(detail, "    key {key:#018x}  program:{} depot:{} texset:{}  source(program:{} depot:{})  materials {:?}",
                    b.programs.contains_key(key), b.depots.contains_key(key), b.texture_sets.contains(key),
                    a.programs.contains_key(key), a.depots.contains_key(key), mats);
                if !b.depots.contains_key(key) || !b.programs.contains_key(key) {
                    let _ = writeln!(detail, "        source program row in: {}", a.programs.get(key).map_or("-", String::as_str));
                    let _ = writeln!(detail, "        source depot entry in: {}", a.depots.get(key).map_or("-", String::as_str));
                    if let Some(loc) = b.programs.get(key) { let _ = writeln!(detail, "        reskate program row in: {loc}"); }
                }
            }
        }
    }
    let _ = writeln!(out, "\nMeshSets checked (filter: {:?}):", filters);
    for (status, count) in &summary {
        let _ = writeln!(out, "  {status}: {count}");
    }
    out.push_str(&detail);
    for e in a.errors.iter().chain(&b.errors).take(10) {
        let _ = writeln!(out, "error: {e}");
    }
    fs::write(&args[3], &out)?;
    println!("{}", out.lines().take(60).collect::<Vec<_>>().join("\n"));
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("material-keys failed: {error}");
        std::process::exit(1);
    }
}
