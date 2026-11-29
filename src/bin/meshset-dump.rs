//! Dumps MeshSet structure so a carried mesh can be compared with one the game already holds.
//!
//! Usage: meshset-dump <ReSkate Data> <oo2core_9_win64.dll> <project.fbproject | mesh name in ReSkate> [...]
//! An argument ending in `.fbproject` dumps every MeshSet in that project; any other argument is a MeshSet resource
//! name looked up in ReSkate's `items.toc` bundles (first match).

use std::{env, error::Error, fs, path::Path};

use frostbite_formats::{
    bundle::Kind,
    folder::{Folder, Source},
    meshset, MESHSET,
};
use primase_foundations::compress::oodle::{Oodle, Version};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let out = self.bytes.get(self.at..self.at + n).ok_or("project ends early")?;
        self.at += n;
        Ok(out)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn string(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    fn strings(&mut self) -> Result<Vec<String>> {
        let n = self.u32()?;
        (0..n).map(|_| self.string()).collect()
    }
}

/// (name, kind, bytes of chunk name) of every chunk entry of a project (the names as stored, GUID text).
fn project_chunk_names(path: &Path) -> Result<Vec<String>> {
    let bytes = fs::read(path)?;
    let mut c = Cursor { bytes: &bytes, at: 0 };
    c.take(8)?;
    c.u32()?;
    c.string()?;
    c.u32()?;
    for _ in 0..6 {
        c.string()?;
    }
    c.take(40)?;
    let count = c.u32()?;
    let mut out = Vec::new();
    for _ in 0..count {
        let raw_kind = c.u32()?;
        let name = c.string()?;
        c.string()?;
        c.u32()?;
        c.u64()?;
        let meta = c.u64()? as usize;
        c.take(meta)?;
        c.take(32)?;
        c.take(24)?;
        c.strings()?;
        c.strings()?;
        c.strings()?;
        c.take(1)?;
        let size = c.u64()? as usize;
        c.take(size)?;
        if raw_kind & 0xff == 3 {
            out.push(name.replace('-', "").to_ascii_lowercase());
        }
    }
    Ok(out)
}

/// A chunk GUID's bytes in the project's text form (the first three groups byte-swapped), without dashes.
fn project_guid_text(chunk: &[u8; 16]) -> String {
    let mut b = *chunk;
    b[0..4].reverse();
    b[4..6].reverse();
    b[6..8].reverse();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// (name, resource type, metadata, payload) of every RES entry of a project.
fn project_resources(path: &Path) -> Result<Vec<(String, u32, [u8; 16], Vec<u8>)>> {
    let bytes = fs::read(path)?;
    let mut c = Cursor { bytes: &bytes, at: 0 };
    if c.take(8)? != b"RSPROJT1" {
        return Err("not an RSPROJT1 project".into());
    }
    c.u32()?;
    c.string()?;
    c.u32()?;
    for _ in 0..6 {
        c.string()?;
    }
    c.take(40)?;
    let count = c.u32()?;
    let mut out = Vec::new();
    for _ in 0..count {
        let raw_kind = c.u32()?;
        let name = c.string()?;
        c.string()?;
        let res_type = c.u32()?;
        c.u64()?;
        let meta = c.u64()? as usize;
        let meta_bytes = c.take(meta)?.to_vec();
        c.take(32)?;
        c.take(24)?;
        c.strings()?;
        c.strings()?;
        c.strings()?;
        c.take(1)?;
        let size = c.u64()? as usize;
        let data = c.take(size)?.to_vec();
        if raw_kind & 0xff == 2 {
            if let Ok(meta16) = <[u8; 16]>::try_from(meta_bytes.as_slice()) {
                out.push((name, res_type, meta16, data));
            }
        }
    }
    Ok(out)
}

fn describe(label: &str, name: &str, m: &meshset::MeshSet) {
    println!("== {label}: {name}");
    println!(
        "   header {:#x} bytes, type {:?}, layout flags {:#x}, lod record {:#x}, lods {}, bone ids {:?}, bounds {:?}",
        m.header.len(),
        m.mesh_type(),
        m.layout_flags(),
        m.lod_size(),
        m.lods.len(),
        m.bone_ids.as_ref().map(|v| v.len()),
        m.bone_bounds.as_ref().map(|v| v.len()),
    );
    for (i, lod) in m.lods.iter().enumerate() {
        let chunk: String = lod.chunk.iter().map(|b| format!("{b:02x}")).collect();
        println!(
            "   lod {i}: flags {:#x}, {} sections, idx {}B x {}B, vtx {}B, chunk {chunk}, masks {}, map {}",
            lod.flags(),
            lod.sections.len(),
            lod.index_size,
            lod.index_bytes,
            lod.vertex_bytes,
            lod.bone_masks.is_some(),
            lod.bone_map.as_ref().map(|v| v.len()).unwrap_or(0),
        );
        for (j, s) in lod.sections.iter().enumerate() {
            let usages: Vec<String> = s.decl.elements.iter().map(|e| format!("{}:{:#x}", e.usage, e.format)).collect();
            println!(
                "      sec {j}: {} flags {:#x} stride {} prim {} verts {} bones {} key {:#018x} decl [{}]",
                s.name, s.flags, s.stride, s.primitives, s.vertices, s.bones.len(), s.key, usages.join(" "),
            );
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 3 {
        return Err("Usage: meshset-dump <ReSkate Data> <oodle.dll> <project.fbproject | mesh name> [...]".into());
    }
    let oodle = unsafe { Oodle::load(Path::new(&args[1]), Version::V9)? };
    let folder = Folder::open(Path::new(&args[0]))?;
    let src = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };
    let mut wanted: Vec<String> = Vec::new();
    for arg in &args[2..] {
        if arg.ends_with(".fbproject") {
            for (name, res_type, meta, data) in project_resources(Path::new(arg))? {
                if res_type == frostbite_formats::TEXTURE && env::var("TEXTURES").is_ok() {
                    let chunks = project_chunk_names(Path::new(arg))?;
                    match frostbite_formats::texture::read(&data) {
                        Ok(h) => {
                            let guid = project_guid_text(&h.chunk);
                            println!(
                                "tex {} fmt {} {}x{} mips {} first {} chunk {} in project: {}",
                                name.rsplit('/').next().unwrap_or(&name), h.format, h.width, h.height, h.mip_count,
                                h.first_mip, guid, chunks.contains(&guid),
                            );
                        }
                        Err(error) => println!("tex {name}: unreadable ({error})"),
                    }
                }
                if res_type == MESHSET && env::var("TEXTURES").is_err() {
                    match meshset::read_resource(&data, &meta) {
                        Ok(m) => describe("project", &name, &m),
                        Err(error) => println!("== project: {name}: unreadable ({error})"),
                    }
                }
            }
        } else {
            wanted.push(arg.to_ascii_lowercase());
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let mut found = vec![false; wanted.len()];
    for toc in folder.tocs.iter().filter(|t| t.to_ascii_lowercase().ends_with("items.toc")) {
        let listing = src.listing(toc)?;
        for entry in listing.entries().filter(|e| e.kind == Kind::Res && e.resource_type == Some(MESHSET)) {
            let lower = entry.name.to_ascii_lowercase();
            for (i, want) in wanted.iter().enumerate() {
                if found[i] || !lower.ends_with(want.as_str()) {
                    continue;
                }
                let Some(rid) = entry.resource_id else { continue };
                let Ok(res) = src.resource(&entry.toc, &entry.bundle, rid) else { continue };
                if let Ok(m) = meshset::read_resource(&res.bytes, &res.meta) {
                    describe("ReSkate", &entry.name, &m);
                    println!("   bundle {}", entry.bundle);
                    found[i] = true;
                }
            }
        }
    }
    for (i, f) in found.iter().enumerate() {
        if !f {
            println!("not found in ReSkate: {}", wanted[i]);
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("meshset-dump failed: {error}");
        std::process::exit(1);
    }
}
