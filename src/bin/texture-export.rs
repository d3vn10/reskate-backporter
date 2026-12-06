//! Exports texture assets (the texture RES header plus its pixel chunk) to PNG files. Textures are picked by name, by
//! id, or in bulk, straight from the bundle manifests, so it works on any build the manifests can be listed for.
//!
//! Usage: texture-export <Data> <oo2core_9_win64.dll> <output dir> [selectors] [options]
//! Selectors (combine freely; at least one):
//!   --name <asset name>     exact texture name (repeatable, comma-separated allowed), e.g. thumbnail/tool/own_x
//!   --names <file>          names from a text file (one per line) or a .json file (every string that starts with one
//!                           of the --prefix values, or contains '/' if there is none; works on the site's
//!                           cosmetics.json and on catalog.json)
//!   --prefix <p>            every texture whose name starts with this (repeatable)
//!   --contains <s>          every texture whose name contains this (repeatable)
//!   --thumbnails            every item thumbnail: the same as --prefix thumbnail/
//!   --rid <id>              a texture resource id, hex (0x...) or decimal (repeatable)
//!   --guid <guid>           a texture EBX file GUID, dashed or 32 hex digits, either byte order (repeatable)
//!   --chunk <guid>          the GUID of a texture's pixel chunk, either byte order (repeatable)
//! Options:
//!   --baseline <file>       skip names listed in an earlier run's texture-export.tsv / textures.tsv (or any text file
//!                           whose first column is a name): exports only textures that are new in this build
//!   --list                  write textures.tsv (name, rid, file GUID if known, size, format, chunk, bundle) and decode
//!                           nothing; fast, for comparing builds
//!   --min-dim <n>           skip textures smaller than n pixels on a side (default 8; the 4x4 ones are placeholders)
//!   --max-dim <n>           shrink (box filter, powers of two) so the longer side is at most n pixels (default: none)
//!   --overwrite             rewrite files that exist (default: skip them, so a run can be resumed)
//! Files are written to <output dir>/<asset name>.png (the asset path becomes the folder path) and a tab-separated
//! `texture-export.tsv` (name, width, height, format, status) lists every texture tried. A TOC that cannot be listed
//! is reported and skipped, so one unreadable superbundle of a newer build does not stop the run. A pixel format the
//! tool does not decode is reported with its number (see `texformat`) rather than guessed.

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
    ebx,
    folder::{Folder, Source},
    listing::Listed,
    texture, TEXTURE,
};
use primase_core::TexFormat;
use primase_foundations::compress::oodle::{Oodle, Version};
use primase_texcodec::{Decoder as TextureDecoder, TexDecoder};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Default)]
struct Options {
    names: BTreeSet<String>,
    prefixes: Vec<String>,
    contains: Vec<String>,
    name_files: Vec<PathBuf>,
    rids: BTreeSet<u64>,
    guids: BTreeSet<[u8; 16]>,
    chunks: BTreeSet<[u8; 16]>,
    baseline: Vec<PathBuf>,
    list: bool,
    min_dim: u32,
    max_dim: Option<u32>,
    overwrite: bool,
}

/// A GUID from its dashed text form or 32 hex digits, as written (no byte swapping).
fn parse_guid(text: &str) -> Result<[u8; 16]> {
    let hex: String = text.chars().filter(|c| *c != '-' && *c != '{' && *c != '}').collect();
    if hex.len() != 32 {
        return Err(format!("{text}: a GUID needs 32 hex digits").into());
    }
    let mut g = [0u8; 16];
    for (i, b) in g.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| format!("{text}: not hex"))?;
    }
    Ok(g)
}

/// The other byte order of a GUID: its first three groups reversed (text form vs. the bytes as stored).
fn swap_guid(g: &[u8; 16]) -> [u8; 16] {
    let mut s = *g;
    s[0..4].reverse();
    s[4..6].reverse();
    s[6..8].reverse();
    s
}

fn hex(g: &[u8; 16]) -> String {
    g.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_rid(text: &str) -> Result<u64> {
    let t = text.trim();
    Ok(match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16)?,
        None => t.parse()?,
    })
}

fn parse(args: &[String]) -> Result<Options> {
    let mut o = Options { min_dim: 8, ..Options::default() };
    let list = |v: String| v.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let mut value = || -> Result<String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{flag} needs a value").into())
        };
        match flag {
            "--name" => o.names.extend(list(value()?)),
            "--names" => o.name_files.push(PathBuf::from(value()?)),
            "--prefix" => o.prefixes.extend(list(value()?)),
            "--contains" => o.contains.extend(list(value()?)),
            "--thumbnails" => o.prefixes.push("thumbnail/".into()),
            "--rid" => for v in list(value()?) { o.rids.insert(parse_rid(&v)?); },
            "--guid" => for v in list(value()?) { let g = parse_guid(&v)?; o.guids.insert(g); o.guids.insert(swap_guid(&g)); },
            "--chunk" => for v in list(value()?) { let g = parse_guid(&v)?; o.chunks.insert(g); o.chunks.insert(swap_guid(&g)); },
            "--baseline" => o.baseline.push(PathBuf::from(value()?)),
            "--list" => o.list = true,
            "--min-dim" => o.min_dim = value()?.parse()?,
            "--max-dim" => o.max_dim = Some(value()?.parse()?),
            "--overwrite" => o.overwrite = true,
            other => return Err(format!("unknown option {other}").into()),
        }
        i += 1;
    }
    Ok(o)
}

/// Names in the first column of earlier reports (header rows and blank lines ignored).
fn read_baseline(path: &Path) -> Result<BTreeSet<String>> {
    Ok(fs::read_to_string(path)?
        .lines()
        .filter_map(|l| l.split('\t').next())
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty() && n != "name")
        .collect())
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

const USAGE: &str = "Usage: texture-export <Data> <oo2core_9_win64.dll> <output dir> [--name N] [--names FILE] [--prefix P] \
[--contains S] [--thumbnails] [--rid ID] [--guid GUID] [--chunk GUID] [--baseline FILE] [--list] [--min-dim N] [--max-dim N] [--overwrite]";

/// One texture found in the manifests: its RES entry, and its EBX file GUID when that was read.
struct Found {
    res: Listed,
    guid: Option<[u8; 16]>,
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 3 || args[..3].iter().any(|a| a.starts_with("--")) {
        return Err(USAGE.into());
    }
    let mut opts = parse(&args[3..])?;
    for file in opts.name_files.clone() {
        let names = read_names(&file, &opts.prefixes)?;
        println!("{}: {} names", file.display(), names.len());
        opts.names.extend(names);
    }
    if opts.names.is_empty() && opts.prefixes.is_empty() && opts.contains.is_empty() && opts.rids.is_empty()
        && opts.guids.is_empty() && opts.chunks.is_empty()
    {
        return Err(format!("nothing to export: give a selector\n{USAGE}").into());
    }
    let mut skip = BTreeSet::new();
    for file in &opts.baseline {
        let names = read_baseline(file)?;
        println!("baseline {}: {} names", file.display(), names.len());
        skip.extend(names);
    }
    let out_dir = PathBuf::from(&args[2]);
    fs::create_dir_all(&out_dir)?;

    let oodle = unsafe { Oodle::load(Path::new(&args[1]), Version::V9)? };
    let folder = Folder::open(Path::new(&args[0]))?;
    let src = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };

    let by_name = |name: &str| {
        let l = name.to_ascii_lowercase();
        opts.names.contains(&l)
            || opts.prefixes.iter().any(|p| l.starts_with(p.as_str()))
            || opts.contains.iter().any(|c| l.contains(c.as_str()))
    };
    let mut report = String::new();
    // One pass over the manifests: the first location of every selected texture RES.
    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    let (mut tocs_failed, mut chunk_candidates) = (0usize, 0usize);
    for toc in folder.tocs.iter().filter(|t| {
        let l = t.to_ascii_lowercase();
        !l.contains("/levels/") && !l.contains("/loc/")
    }) {
        let listing = match src.listing(toc) {
            Ok(l) => l,
            Err(e) => {
                tocs_failed += 1;
                let _ = writeln!(report, "toc {toc}: not listed: {e}");
                continue;
            }
        };
        let owned: Vec<Listed> = listing.entries().collect();
        let entries: Vec<&Listed> = owned.iter().collect();
        // Bundles that hold a wanted pixel chunk: only their textures need their headers read.
        let chunk_bundles: BTreeSet<&str> = if opts.chunks.is_empty() {
            BTreeSet::new()
        } else {
            entries
                .iter()
                .filter(|e| e.kind == Kind::Chunk && opts.chunks.iter().any(|g| e.name.eq_ignore_ascii_case(&hex(g))))
                .map(|e| e.bundle.as_str())
                .collect()
        };
        // Texture EBX documents by (bundle, name), for --guid.
        let ebx_docs: BTreeMap<(&str, String), &Listed> = if opts.guids.is_empty() {
            BTreeMap::new()
        } else {
            entries
                .iter()
                .filter(|e| e.kind == Kind::Ebx)
                .map(|e| ((e.bundle.as_str(), e.name.to_ascii_lowercase()), *e))
                .collect()
        };
        for e in entries.iter().filter(|e| e.kind == Kind::Res && e.resource_type == Some(TEXTURE)) {
            let name = e.name.to_ascii_lowercase();
            if found.contains_key(&name) {
                continue;
            }
            let mut take = by_name(&name) || e.resource_id.is_some_and(|r| opts.rids.contains(&r));
            let mut guid = None;
            if !take && chunk_bundles.contains(e.bundle.as_str()) {
                chunk_candidates += 1;
                if let Ok(res) = src.resource(&e.toc, &e.bundle, e.resource_id.unwrap_or_default()) {
                    take = texture::read(&res.bytes).is_ok_and(|h| opts.chunks.contains(&h.chunk));
                }
            }
            if !take {
                if let Some(doc) = ebx_docs.get(&(e.bundle.as_str(), name.clone())) {
                    if let Ok(g) = src.payload(doc.file, doc.size as usize).and_then(|b| Ok(ebx::read_file_guid(&b)?)) {
                        take = opts.guids.contains(&g);
                        guid = Some(g);
                    }
                }
            }
            if take {
                found.insert(name, Found { res: (*e).clone(), guid });
            }
        }
    }
    let before = found.len();
    found.retain(|name, _| !skip.contains(name));
    println!(
        "{} textures selected ({} skipped by --baseline); {} TOCs could not be listed{}",
        found.len(),
        before - found.len(),
        tocs_failed,
        if opts.chunks.is_empty() { String::new() } else { format!("; {chunk_candidates} headers read for --chunk") }
    );
    for name in opts.names.iter().filter(|n| !found.contains_key(*n) && !skip.contains(*n)) {
        let _ = writeln!(report, "{name}: no texture resource of this name in any manifest");
    }

    if opts.list {
        let mut tsv = String::from("name\trid\tguid\twidth\theight\tformat\tmips\tchunk\ttoc\tbundle\n");
        for (name, f) in &found {
            let rid = f.res.resource_id.unwrap_or_default();
            let header = src.resource(&f.res.toc, &f.res.bundle, rid).ok().and_then(|r| texture::read(&r.bytes).ok());
            let guid = f.guid.map(|g| hex(&swap_guid(&g))).unwrap_or_default();
            let _ = match header {
                Some(h) => writeln!(tsv, "{name}\t{rid:#018x}\t{guid}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", h.width, h.height, h.format, h.mip_count, hex(&h.chunk), f.res.toc, f.res.bundle),
                None => writeln!(tsv, "{name}\t{rid:#018x}\t{guid}\t\t\t\t\t\t{}\t{}", f.res.toc, f.res.bundle),
            };
        }
        fs::write(out_dir.join("textures.tsv"), tsv)?;
        if !report.is_empty() {
            fs::write(out_dir.join("texture-export.txt"), &report)?;
        }
        println!("listed {}. Report: {}", found.len(), out_dir.join("textures.tsv").display());
        return Ok(());
    }

    let decoder = TextureDecoder::default();
    let mut tsv = String::from("name\twidth\theight\tformat\tstatus\n");
    let (mut written, mut skipped, mut failed) = (0usize, 0usize, 0usize);
    let mut formats: BTreeMap<u32, usize> = BTreeMap::new();
    for (n, (name, f)) in found.iter().enumerate() {
        if n % 250 == 0 && n > 0 {
            println!("  {n}/{} ({written} written)", found.len());
        }
        let status = (|| -> Result<(u32, u32, u32, &'static str)> {
            let entry = &f.res;
            let path = out_dir.join(format!("{name}.png"));
            let res = src.resource(&entry.toc, &entry.bundle, entry.resource_id.ok_or("no resource id")?)?;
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
            Ok((w, h, fmt, s)) => {
                *formats.entry(fmt).or_default() += 1;
                if s == "written" { written += 1 } else { skipped += 1 }
                let _ = writeln!(tsv, "{name}\t{w}\t{h}\t{fmt}\t{s}");
            }
            Err(e) => {
                failed += 1;
                let _ = writeln!(tsv, "{name}\t\t\t\tfailed: {e}");
            }
        }
    }
    fs::write(out_dir.join("texture-export.tsv"), tsv)?;
    if !report.is_empty() {
        fs::write(out_dir.join("texture-export.txt"), &report)?;
    }
    let formats: Vec<String> = formats.iter().map(|(f, n)| format!("{f}:{n}")).collect();
    println!(
        "written {written}, skipped {skipped}, failed {failed}; formats {}. Report: {}",
        formats.join(" "),
        out_dir.join("texture-export.tsv").display()
    );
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
    fn ids_and_selectors() {
        let g = parse_guid("06e547cf-2a16-a729-ea52-76cc2875e799").unwrap();
        assert_eq!(hex(&g), "06e547cf2a16a729ea5276cc2875e799");
        assert_eq!(hex(&swap_guid(&g)), "cf47e506162a29a7ea5276cc2875e799");
        assert_eq!(swap_guid(&swap_guid(&g)), g);
        assert!(parse_guid("123").is_err());
        assert_eq!(parse_rid("0x10").unwrap(), 16);
        assert_eq!(parse_rid("42").unwrap(), 42);
        let o = parse(&["--thumbnails".into(), "--rid".into(), "0x1,2".into(), "--guid".into(), "06e547cf2a16a729ea5276cc2875e799".into(),
            "--chunk".into(), "06e547cf-2a16-a729-ea52-76cc2875e799".into(), "--list".into(), "--contains".into(), "Adidas".into()]).unwrap();
        assert_eq!(o.prefixes, vec!["thumbnail/"]);
        assert_eq!(o.rids.len(), 2);
        assert_eq!(o.guids.len(), 2); // both byte orders
        assert!(o.chunks.contains(&g) && o.chunks.contains(&swap_guid(&g)));
        assert_eq!(o.contains, vec!["adidas"]);
        assert!(o.list);
    }

    #[test]
    fn baseline_first_column() {
        let dir = std::env::temp_dir().join(format!("texexp-b-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("t.tsv"), "name\twidth\nThumbnail/Tool/A\t256\n\nthumbnail/tool/b\n").unwrap();
        let b = read_baseline(&dir.join("t.tsv")).unwrap();
        assert_eq!(b.into_iter().collect::<Vec<_>>(), vec!["thumbnail/tool/a", "thumbnail/tool/b"]);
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
