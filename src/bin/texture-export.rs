//! Exports texture assets (EBX `TextureAsset` plus its RES header and pixel chunk) to PNG files by exact asset name.
//! Meant for the thumbnails `catalog-export` lists (`thumbnail/tool/<x>`, `<x>_lrg`), but it takes any texture names.
//!
//! Usage: texture-export <Data> <oo2core_9_win64.dll> <output dir> [options]
//!   --name <asset name>     exact EBX name (repeatable, comma-separated allowed)
//!   --names <file>          names to export: a text file with one name per line, or a .json file (every string that
//!                           starts with one of the --prefix values, or contains '/' if there is none, is taken; works
//!                           on the site's cosmetics.json and on catalog.json)
//!   --prefix <p>            also export every EBX whose name starts with this (repeatable)
//!   --min-dim <n>           skip textures smaller than n pixels on a side (default 8; the 4x4 ones are placeholders)
//!   --max-dim <n>           shrink (box filter, powers of two) so the longer side is at most n pixels (default: none)
//!   --overwrite             rewrite files that exist (default: skip them, so a run can be resumed)
//! Files are written to <output dir>/<asset name>.png (the asset path becomes the folder path) and a tab-separated
//! `texture-export.tsv` (name, width, height, format, status) lists every name tried.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use frostbite_formats::{
    bundle::Kind,
    ebx::{self, Value},
    folder::{Folder, Source},
    texture,
};
use primase_core::TexFormat;
use primase_foundations::compress::oodle::{Oodle, Version};
use primase_texcodec::{Decoder as TextureDecoder, TexDecoder};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Options {
    names: BTreeSet<String>,
    prefixes: Vec<String>,
    name_files: Vec<PathBuf>,
    min_dim: u32,
    max_dim: Option<u32>,
    overwrite: bool,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut o = Options { names: BTreeSet::new(), prefixes: Vec::new(), name_files: Vec::new(), min_dim: 8, max_dim: None, overwrite: false };
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let mut value = || -> Result<String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{flag} needs a value").into())
        };
        match flag {
            "--name" => o.names.extend(value()?.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty())),
            "--names" => o.name_files.push(PathBuf::from(value()?)),
            "--prefix" => o.prefixes.extend(value()?.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty())),
            "--min-dim" => o.min_dim = value()?.parse()?,
            "--max-dim" => o.max_dim = Some(value()?.parse()?),
            "--overwrite" => o.overwrite = true,
            other => return Err(format!("unknown option {other}").into()),
        }
        i += 1;
    }
    Ok(o)
}

fn collect_strings(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(a) => a.iter().for_each(|v| collect_strings(v, out)),
        serde_json::Value::Object(m) => m.values().for_each(|v| collect_strings(v, out)),
        _ => {}
    }
}

/// Names from a text list or a JSON file (see the module docs).
fn read_names(path: &Path, prefixes: &[String]) -> Result<Vec<String>> {
    let text = fs::read_to_string(path)?;
    let mut raw = Vec::new();
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        collect_strings(&serde_json::from_str(&text)?, &mut raw);
    } else {
        raw.extend(text.lines().map(str::to_owned));
    }
    Ok(raw
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && !s.contains(' '))
        .filter(|s| if prefixes.is_empty() { s.contains('/') } else { prefixes.iter().any(|p| s.starts_with(p.as_str())) })
        .collect())
}

fn texformat(format: u32) -> Option<TexFormat> {
    Some(match format {
        18 | 20 => TexFormat::Rgba8Unorm,
        23 | 24 => TexFormat::Bgra8Unorm,
        54..=57 => TexFormat::Bc1,
        58 | 59 => TexFormat::Bc2,
        60 | 61 => TexFormat::Bc3,
        66 | 67 => TexFormat::Bc7,
        _ => return None,
    })
}

/// Halves the image (2x2 box filter) until its longer side is at most `max`.
fn shrink(mut rgba: Vec<u8>, mut w: u32, mut h: u32, max: u32) -> (Vec<u8>, u32, u32) {
    while w.max(h) > max && w > 1 && h > 1 {
        let (nw, nh) = (w / 2, h / 2);
        let mut out = Vec::with_capacity((nw * nh * 4) as usize);
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let at = |dx: u32, dy: u32| u32::from(rgba[(((y * 2 + dy) * w + x * 2 + dx) * 4 + c) as usize]);
                    out.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8);
                }
            }
        }
        rgba = out;
        w = nw;
        h = nh;
    }
    (rgba, w, h)
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 3 || args[..3].iter().any(|a| a.starts_with("--")) {
        return Err("Usage: texture-export <Data> <oo2core_9_win64.dll> <output dir> [--name N] [--names FILE] [--prefix P] [--min-dim N] [--max-dim N] [--overwrite]".into());
    }
    let mut opts = parse(&args[3..])?;
    for file in opts.name_files.clone() {
        let names = read_names(&file, &opts.prefixes)?;
        println!("{}: {} names", file.display(), names.len());
        opts.names.extend(names);
    }
    if opts.names.is_empty() && opts.prefixes.is_empty() {
        return Err("nothing to export: give --name, --names or --prefix".into());
    }
    let out_dir = PathBuf::from(&args[2]);
    fs::create_dir_all(&out_dir)?;

    let oodle = unsafe { Oodle::load(Path::new(&args[1]), Version::V9)? };
    let folder = Folder::open(Path::new(&args[0]))?;
    let src = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };

    // One pass over the manifests: the first location of every wanted name.
    let wanted = |name: &str| {
        let l = name.to_ascii_lowercase();
        opts.names.contains(&l) || opts.prefixes.iter().any(|p| l.starts_with(p.as_str()))
    };
    let mut found: BTreeMap<String, frostbite_formats::listing::Listed> = BTreeMap::new();
    for toc in folder.tocs.iter().filter(|t| {
        let l = t.to_ascii_lowercase();
        !l.contains("/levels/") && !l.contains("/loc/")
    }) {
        let listing = src.listing(toc)?;
        for entry in listing.entries().filter(|e| e.kind == Kind::Ebx && wanted(&e.name)) {
            found.entry(entry.name.to_ascii_lowercase()).or_insert_with(|| entry.clone());
        }
    }
    println!("{} wanted by name or prefix, {} found in the manifests", opts.names.len().max(found.len()), found.len());

    let decoder = TextureDecoder::default();
    let mut tsv = String::from("name\twidth\theight\tformat\tstatus\n");
    let (mut written, mut skipped, mut failed) = (0usize, 0usize, 0usize);
    let mut all: BTreeSet<String> = opts.names.clone();
    all.extend(found.keys().cloned());
    for (n, name) in all.iter().enumerate() {
        if n % 250 == 0 && n > 0 {
            println!("  {n}/{} ({written} written)", all.len());
        }
        let status = (|| -> Result<(u32, u32, u32, &'static str)> {
            let entry = found.get(name).ok_or("not in any manifest")?;
            let path = out_dir.join(format!("{name}.png"));
            let doc = ebx::read(&src.payload(entry.file, entry.size as usize)?)?;
            let rid = doc
                .instances
                .iter()
                .filter_map(|i| i.object.as_ref())
                .find_map(|o| match o.field("Resource") {
                    Some(Value::Resource(r)) => Some(*r),
                    _ => None,
                })
                .ok_or("no Resource field (not a texture asset)")?;
            let res = src.resource(&entry.toc, &entry.bundle, rid)?;
            let header = texture::read(&res.bytes)?;
            let (w, h) = (u32::from(header.width), u32::from(header.height));
            if w.max(h) < opts.min_dim {
                return Ok((w, h, header.format, "skipped: smaller than --min-dim"));
            }
            if path.exists() && !opts.overwrite {
                return Ok((w, h, header.format, "skipped: file exists"));
            }
            let format = texformat(header.format).ok_or_else(|| format!("format {} not decoded", header.format))?;
            let bundle = src.bundle(&entry.toc, &entry.bundle)?;
            // The TOC's chunk table holds every mip; a bundle's manifest may hold only the resident tail.
            let (tfile, tsize) = match bundle.toc_chunk(&src, &header.chunk)? {
                Some(whole) => whole,
                None => bundle.chunk(&src, &header.chunk)?,
            };
            let pixels = src.payload(tfile, tsize)?;
            let all_mips: usize = header.mip_sizes[..usize::from(header.mip_count).min(15)].iter().map(|m| *m as usize).sum();
            let first = if pixels.len() >= all_mips { 0 } else { usize::from(header.first_mip) };
            let (w, h) = ((w >> first).max(1), (h >> first).max(1));
            let level = pixels.get(..header.mip_sizes[first] as usize).ok_or("chunk shorter than the first stored mip")?;
            let rgba = decoder.decode_rgba8(format, w, h, level)?;
            let (rgba, ow, oh) = match opts.max_dim {
                Some(max) => shrink(rgba, w, h, max),
                None => (rgba, w, h),
            };
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut enc = png::Encoder::new(std::io::BufWriter::new(fs::File::create(&path)?), ow, oh);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&rgba)?;
            Ok((ow, oh, header.format, "written"))
        })();
        match status {
            Ok((w, h, f, s)) => {
                if s == "written" { written += 1 } else { skipped += 1 }
                let _ = writeln!(tsv, "{name}\t{w}\t{h}\t{f}\t{s}");
            }
            Err(e) => {
                failed += 1;
                let _ = writeln!(tsv, "{name}\t\t\t\tfailed: {e}");
            }
        }
    }
    fs::write(out_dir.join("texture-export.tsv"), tsv)?;
    println!("written {written}, skipped {skipped}, failed {failed}. Report: {}", out_dir.join("texture-export.tsv").display());
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("texture-export failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_halves_until_it_fits() {
        let (px, w, h) = shrink(vec![200; 8 * 8 * 4], 8, 8, 2);
        assert_eq!((w, h, px.len()), (2, 2, 16));
        assert!(px.iter().all(|v| *v == 200));
        let (_, w, h) = shrink(vec![0; 4 * 4 * 4], 4, 4, 100);
        assert_eq!((w, h), (4, 4));
    }

    #[test]
    fn names_from_json_and_text() {
        let dir = std::env::temp_dir().join(format!("texexp-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("m.json"), r#"{"items":[{"gameThumb":"thumbnail/tool/A_1","name":"Some Name","gamePath":"items/x/y"}]}"#).unwrap();
        fs::write(dir.join("n.txt"), "Thumbnail/Tool/B_2\n\n  thumbnail/tool/c_3 \n").unwrap();
        let p = vec!["thumbnail/tool/".to_owned()];
        assert_eq!(read_names(&dir.join("m.json"), &p).unwrap(), vec!["thumbnail/tool/a_1"]);
        assert_eq!(read_names(&dir.join("n.txt"), &p).unwrap(), vec!["thumbnail/tool/b_2", "thumbnail/tool/c_3"]);
        assert_eq!(read_names(&dir.join("m.json"), &[]).unwrap().len(), 2); // no prefix: anything with a '/'
    }

    #[test]
    fn options() {
        let o = parse(&["--name".into(), "A/B,c/d".into(), "--max-dim".into(), "256".into(), "--overwrite".into()]).unwrap();
        assert_eq!(o.names.len(), 2);
        assert_eq!(o.max_dim, Some(256));
        assert!(o.overwrite);
        assert!(parse(&["--bogus".into()]).is_err());
    }
}
