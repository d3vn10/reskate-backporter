//! Prints a ShaderBlockDepot resource file (`.res` + `.meta`, as `mod-layout` extracts them): each key, its block's
//! parameters (key identity and type) and the texture asset GUIDs its texture parameters name.
//!
//! Usage: depot-dump <file.res> <file.meta>

use std::{env, error::Error, fs};

use frostbite_formats::depot;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let data = fs::read(&args[0])?;
    let meta: [u8; 16] = fs::read(&args[1])?.try_into().map_err(|_| "meta is not 16 bytes")?;
    let d = depot::read(&data, &meta)?;
    println!("version {} entries {} blocks {}", d.version, d.entries.len(), d.blocks.len());
    if let Ok(file) = env::var("NAMES") {
        let names: Vec<String> = fs::read_to_string(file)?.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect();
        let b = &d.blocks[d.entries.last().map(|e| e.1).unwrap_or(0)];
        let params = depot::params(&b.data)?;
        for name in &names {
            let present = params.iter().any(|p| p.key().is_named(name.to_ascii_lowercase().as_bytes()));
            println!("{} {name}", if present { "in block " } else { "MISSING  " });
        }
        return Ok(());
    }
    for (key, block) in &d.entries {
        let b = &d.blocks[*block];
        let params = depot::params(&b.data)?;
        println!("key {key:#018x} block {block} hash {:#x} params {}", b.hash, params.len());
        for p in &params {
            if let Some(t) = p.texture_ref(&b.data) {
                let g = &t[17..33];
                let mut c = [0u8; 16];
                c.copy_from_slice(g);
                c[0..4].reverse();
                c[4..6].reverse();
                c[6..8].reverse();
                let text: String = c.iter().map(|x| format!("{x:02x}")).collect();
                println!("    tex identity {:#06x} -> {text}", p.extra);
            }
        }
    }
    Ok(())
}
