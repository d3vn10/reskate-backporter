//! Checks a backporter FBPROJECT's EBX documents against the types ReSkate's own documents use.
//!
//! For every type descriptor (name, GUID, signature) a project document carries, reports whether some ReSkate
//! document carries the same descriptor. A descriptor ReSkate never uses with that GUID and signature means the
//! document was written against a different build's type layout. Also lists each EBX with its root type, whether
//! it is added or modifies a ReSkate asset, and its bundles.
//!
//! Usage: project-check <project.fbproject> <ReSkate Data> <oo2core_9_win64.dll> [toc substring ...]
//! The TOC filter defaults to every TOC outside levels/ and loc/.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fs,
    path::Path,
};

use frostbite_formats::{
    bundle::Kind,
    ebx,
    folder::{Folder, Source},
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

struct ProjectEbx {
    added: bool,
    name: String,
    bundles: Vec<String>,
    data: Vec<u8>,
}

fn read_project(path: &Path) -> Result<Vec<ProjectEbx>> {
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
        c.u32()?;
        c.u64()?;
        let meta = c.u64()? as usize;
        c.take(meta)?;
        c.take(32)?;
        c.take(24)?;
        let bundles = c.strings()?;
        c.strings()?;
        c.strings()?;
        c.take(1)?;
        let size = c.u64()? as usize;
        let data = c.take(size)?.to_vec();
        if raw_kind & 0xff == 1 {
            out.push(ProjectEbx { added: raw_kind & 0x100 != 0, name, bundles, data });
        }
    }
    Ok(out)
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 3 {
        return Err("Usage: project-check <project.fbproject> <ReSkate Data> <oo2core_9_win64.dll> [toc substring ...]".into());
    }
    let project = read_project(Path::new(&args[0]))?;
    let filters: Vec<String> = args[3..].iter().map(|f| f.to_ascii_lowercase()).collect();
    let oodle = unsafe { Oodle::load(Path::new(&args[2]), Version::V9)? };
    let folder = Folder::open(Path::new(&args[1]))?;
    let src = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };

    // type name -> set of (GUID, signature) ReSkate's documents carry
    let mut reskate_types: BTreeMap<String, BTreeSet<([u8; 16], u32)>> = BTreeMap::new();
    let mut seen_files = BTreeSet::new();
    let mut documents = 0usize;
    for toc in &folder.tocs {
        let lower = toc.to_ascii_lowercase();
        let selected = if filters.is_empty() {
            !lower.contains("/levels/") && !lower.contains("/loc/")
        } else {
            filters.iter().any(|f| lower.contains(f.as_str()))
        };
        if !selected {
            continue;
        }
        eprintln!("Reading ReSkate types from {toc}...");
        let listing = src.listing(toc)?;
        for entry in listing.entries().filter(|e| e.kind == Kind::Ebx) {
            if !seen_files.insert((entry.file.0.encode(), entry.file.1)) {
                continue;
            }
            let Ok(bytes) = src.payload(entry.file, entry.size as usize) else { continue };
            let Ok(doc) = ebx::read(&bytes) else { continue };
            documents += 1;
            for t in &doc.types {
                reskate_types.entry(t.name.clone()).or_default().insert((t.guid, t.signature));
            }
        }
    }
    println!("ReSkate: {documents} documents, {} type names", reskate_types.len());

    let mut problems = 0usize;
    for item in &project {
        let doc = ebx::read(&item.data)?;
        let mut unknown = Vec::new();
        let mut changed = Vec::new();
        for t in &doc.types {
            match reskate_types.get(&t.name) {
                None => unknown.push(t.name.clone()),
                Some(set) if !set.contains(&(t.guid, t.signature)) => changed.push(t.name.clone()),
                _ => {}
            }
        }
        unknown.sort();
        unknown.dedup();
        changed.sort();
        changed.dedup();
        let status = if unknown.is_empty() && changed.is_empty() { "ok" } else { "SCHEMA" };
        if status != "ok" {
            problems += 1;
        }
        println!(
            "{status:6} {} {:<34} {}\n         bundles {:?}",
            if item.added { "added   " } else { "modifies" },
            doc.root_type,
            item.name,
            item.bundles,
        );
        if !unknown.is_empty() {
            println!("         types ReSkate never uses: {unknown:?}");
        }
        if !changed.is_empty() {
            println!("         types with a GUID/signature ReSkate never uses: {changed:?}");
        }
    }
    println!("{problems} of {} EBX documents carry type descriptors ReSkate does not use.", project.len());
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("project-check failed: {error}");
        std::process::exit(1);
    }
}
