//! Lists every entry of the bundles whose name contains a substring, from `items.toc` of an install's Data folder.
//!
//! Usage: bundle-list <Data> <oo2core_9_win64.dll> <bundle name substring> [toc substring, default items.toc]

use std::{env, error::Error, path::Path};

use frostbite_formats::{
    bundle::Kind,
    folder::{Folder, Source},
    listing::resource_type_name,
};
use primase_foundations::compress::oodle::{Oodle, Version};

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 3 {
        return Err("Usage: bundle-list <Data> <oodle.dll> <bundle substring> [toc substring]".into());
    }
    let toc_filter = args.get(3).map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "items.toc".into());
    let want = args[2].to_ascii_lowercase();
    let oodle = unsafe { Oodle::load(Path::new(&args[1]), Version::V9)? };
    let folder = Folder::open(Path::new(&args[0]))?;
    let src = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };
    for toc in folder.tocs.iter().filter(|t| t.to_ascii_lowercase().ends_with(&toc_filter)) {
        let listing = src.listing(toc)?;
        let mut last = String::new();
        for entry in listing.entries().filter(|e| e.bundle.to_ascii_lowercase().contains(&want)) {
            if entry.bundle != last {
                println!("## {} :: {}", toc, entry.bundle);
                last = entry.bundle.clone();
            }
            let kind = match entry.kind {
                Kind::Ebx => "EBX ".to_owned(),
                Kind::Res => {
                    let rtype = entry.resource_type.unwrap_or(0);
                    format!("RES {}", resource_type_name(rtype).map(str::to_owned).unwrap_or_else(|| format!("{rtype:#010x}")))
                }
                Kind::Chunk => "CHNK".to_owned(),
            };
            println!("  {kind:<26} {} ({} bytes)", entry.name, entry.size);
            if let (Ok(want), Ok(dir)) = (env::var("EXTRACT_NAME"), env::var("EXTRACT_DIR")) {
                if entry.kind == Kind::Res && entry.name.to_ascii_lowercase().ends_with(&want.to_ascii_lowercase()) {
                    if let Some(rid) = entry.resource_id {
                        if let Ok(res) = src.resource(&entry.toc, &entry.bundle, rid) {
                            let tag = entry.name.rsplit('/').next().unwrap_or("res");
                            let _ = std::fs::write(format!("{dir}/{tag}.res"), &res.bytes);
                            let _ = std::fs::write(format!("{dir}/{tag}.meta"), res.meta);
                            println!("      extracted {tag} ({} bytes)", res.bytes.len());
                        }
                    }
                }
            }
            if entry.kind == Kind::Res && entry.size <= 64 && env::var("HEX").is_ok() {
                if let Some(rid) = entry.resource_id {
                    if let Ok(res) = src.resource(&entry.toc, &entry.bundle, rid) {
                        let hex: String = res.bytes.iter().map(|b| format!("{b:02x}")).collect();
                        let meta: String = res.meta.iter().map(|b| format!("{b:02x}")).collect();
                        println!("      rid {rid:#018x} bytes {hex} meta {meta}");
                    }
                }
            }
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("bundle-list failed: {error}");
        std::process::exit(1);
    }
}
