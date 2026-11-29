//! Lists what deployed mod folders add: for each mod folder (a Patch layout: layout.toc + Win32/*.toc + CAS), the
//! entries whose bytes the mod itself supplies, by TOC and bundle, with resource types. Used to learn where working
//! mods place MeshSets, ShaderBlockDepots, presets and textures.
//!
//! Usage: mod-layout <ReSkate Data> <oo2core_9_win64.dll> <mods folder or one mod folder> [type filter: meshset|depot|all]

use std::{collections::BTreeMap, env, error::Error, fs, path::Path};

use frostbite_formats::{
    bundle::Kind,
    depot,
    folder::{Folder, Source},
    listing::resource_type_name,
    MESHSET,
};
use primase_foundations::compress::oodle::{Oodle, Version};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn report(mod_root: &Path, base: &Folder, oodle: &Oodle, filter: &str) -> Result<()> {
    let folder = Folder::open(mod_root)?;
    let src = Source { folder: &folder, base: Some(base), oodle: Some(oodle) };
    let mut by_bundle: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut interesting = false;
    for toc in &folder.tocs {
        let Ok(listing) = src.listing(toc) else { continue };
        for entry in listing.entries() {
            if !entry.file.0.patch {
                continue;
            }
            if entry.kind == Kind::Res {
                if let Ok(want) = env::var("EXTRACT_RES") {
                    if entry.name.eq_ignore_ascii_case(&want) {
                        if let (Some(rid), Ok(bytes)) = (entry.resource_id, src.payload(entry.file, entry.size as usize)) {
                            let dir = env::var("EXTRACT_DIR").unwrap_or_else(|_| ".".into());
                            let tag = mod_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            if let Ok(res) = src.resource(&entry.toc, &entry.bundle, rid) {
                                let _ = fs::write(format!("{dir}/{tag}.res"), &res.bytes);
                                let _ = fs::write(format!("{dir}/{tag}.meta"), res.meta);
                                eprintln!("extracted {} from {tag} ({} bytes, {})", entry.name, bytes.len(), entry.bundle);
                            }
                        }
                    }
                }
            }
            let label = match entry.kind {
                Kind::Ebx => format!("EBX  {}", entry.name),
                Kind::Res => {
                    let rtype = entry.resource_type.unwrap_or(0);
                    let name = resource_type_name(rtype).map(str::to_owned).unwrap_or_else(|| format!("{rtype:#010x}"));
                    if rtype == MESHSET || rtype == depot::RTYPE {
                        interesting = true;
                    }
                    format!("RES  {name:<22} {}", entry.name)
                }
                Kind::Chunk => format!("CHNK {}", entry.name),
            };
            by_bundle.entry((toc.clone(), entry.bundle.clone())).or_default().push(label);
        }
    }
    if filter != "all" && !interesting {
        return Ok(());
    }
    println!("##### {}", mod_root.display());
    for ((toc, bundle), entries) in by_bundle {
        let keep: Vec<&String> = entries.iter().filter(|e| match filter {
            "meshset" => e.contains("MeshSet") || e.starts_with("EBX"),
            "depot" => e.contains("ShaderBlockDepot") || e.contains("0x73312045"),
            _ => true,
        }).collect();
        if keep.is_empty() {
            continue;
        }
        println!("  {toc} :: {bundle} ({} supplied entries)", entries.len());
        for e in keep.iter().take(40) {
            println!("      {e}");
        }
    }
    Ok(())
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 3 {
        return Err("Usage: mod-layout <ReSkate Data> <oo2core_9_win64.dll> <mods folder or mod folder> [meshset|depot|all]".into());
    }
    let filter = args.get(3).map(String::as_str).unwrap_or("all");
    let oodle = unsafe { Oodle::load(Path::new(&args[1]), Version::V9)? };
    let base = Folder::open(Path::new(&args[0]))?;
    let root = Path::new(&args[2]);
    if root.join("layout.toc").exists() {
        return report(root, &base, &oodle, filter);
    }
    let mut dirs: Vec<_> = fs::read_dir(root)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        if dir.join("layout.toc").exists() && dir.join("Win32").exists() {
            if let Err(error) = report(&dir, &base, &oodle, filter) {
                eprintln!("{}: {error}", dir.display());
            }
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("mod-layout failed: {error}");
        std::process::exit(1);
    }
}
