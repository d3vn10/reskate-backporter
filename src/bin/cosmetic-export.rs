//! Exports cosmetics' meshes as GLB files, one item or thousands per run, the way ReSkate Studio's "Export GLB" does
//! for a skinned item: one primitive per non-shadow section of LOD 0 (positions, normals, UV sets, joints, weights),
//! the render skeleton as the node hierarchy, and a material whose base colour is the section's colour texture
//! (the depot texture whose name ends in a colour suffix such as `_co`). Studio additionally composites textures with
//! the appearance preset (colourways, tints); this tool does not, so tinted items can look plain.
//!
//! Usage:
//!   cosmetic-export <Data> <oo2core_9_win64.dll> <output dir> [options]
//!     --name <item EBX name>  exact item name, e.g. items/cust_shoes/own_x (repeatable, comma-separated allowed)
//!     --names <file>          a text file with one item name per line, or a .json file: every string that starts with
//!                             a --prefix value (or `items/` when none is given) is taken, so the site's cosmetics.json
//!                             (gamePath) and catalog-export's catalog.json both work
//!     --prefix <p>            every item EBX whose name starts with this (repeatable)
//!     --static                no skeleton or skin: plain meshes in bind pose (smaller; what a web viewer needs)
//!     --no-embed              do not put textures in the GLB
//!     --png                   also write every depot texture as PNG to <item>.textures/
//!     --max-tex <n>           shrink embedded/PNG textures so the longer side is at most n pixels
//!     --flat                  write <output>/<file name>.glb instead of <output>/<item name>.glb
//!     --overwrite             rewrite GLBs that exist (default: skip them, so a run can be resumed)
//!   Writes cosmetic-export.tsv (item, status, sections, vertices, base colour texture, note) and
//!   cosmetic-export.txt (per-item details) in the output dir. Items without a mesh are listed as skipped.
//!
//!   cosmetic-export <Data> <oo2core_9_win64.dll> <item EBX name> <output dir>
//!     The original single-item form: same as --name <item> --flat --png, with report.txt.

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
    depot,
    ebx::{self, Value},
    folder::{EbxEntry, Folder, Source},
    listing::{Bundle, Listed},
    meshset::{self, usage},
    tangent, texture, MESHSET,
};
use primase_core::TexFormat;
use primase_foundations::compress::oodle::{Oodle, Version};
use primase_texcodec::{Decoder as TextureDecoder, TexDecoder};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const RENDER_SKELETON: &str = "characters/maincharacters/common/animbase/animbase_default_renderskeleton";
const USAGE: &str = "Usage: cosmetic-export <Data> <oodle.dll> <output dir> [--name N] [--names FILE] [--prefix P] \
[--static] [--no-embed] [--png] [--max-tex N] [--flat] [--overwrite]\n   or: cosmetic-export <Data> <oodle.dll> <item EBX name> <output dir>";

#[derive(Debug)]
struct Options {
    names: BTreeSet<String>,
    prefixes: Vec<String>,
    name_files: Vec<PathBuf>,
    skinned: bool,
    embed: bool,
    png: bool,
    max_tex: Option<u32>,
    flat: bool,
    overwrite: bool,
    legacy: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            names: BTreeSet::new(),
            prefixes: Vec::new(),
            name_files: Vec::new(),
            skinned: true,
            embed: true,
            png: false,
            max_tex: None,
            flat: false,
            overwrite: false,
            legacy: false,
        }
    }
}

/// Splits the command line into (Data, dll, output dir, options). Accepts the original 4-argument single-item form.
fn parse_args(args: &[String]) -> Result<(PathBuf, PathBuf, PathBuf, Options)> {
    if args.len() < 3 || args[..3].iter().any(|a| a.starts_with("--")) {
        return Err(USAGE.into());
    }
    let (data, dll) = (PathBuf::from(&args[0]), PathBuf::from(&args[1]));
    if args.len() == 4 && !args[3].starts_with("--") {
        let o = Options { names: [args[2].to_ascii_lowercase()].into(), flat: true, png: true, overwrite: true, legacy: true, ..Options::default() };
        return Ok((data, dll, PathBuf::from(&args[3]), o));
    }
    Ok((data, dll, PathBuf::from(&args[2]), parse(&args[3..])?))
}

fn parse(args: &[String]) -> Result<Options> {
    let mut o = Options::default();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let mut value = || -> Result<String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{flag} needs a value").into())
        };
        let list = |v: String| v.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
        match flag {
            "--name" => o.names.extend(list(value()?)),
            "--names" => o.name_files.push(PathBuf::from(value()?)),
            "--prefix" => o.prefixes.extend(list(value()?)),
            "--static" => o.skinned = false,
            "--no-embed" => o.embed = false,
            "--png" => o.png = true,
            "--max-tex" => o.max_tex = Some(value()?.parse()?),
            "--flat" => o.flat = true,
            "--overwrite" => o.overwrite = true,
            other => return Err(format!("unknown option {other}\n{USAGE}").into()),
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

/// Item names from a text list or a JSON file (see the module docs).
fn read_names(path: &Path, prefixes: &[String]) -> Result<Vec<String>> {
    let text = fs::read_to_string(path)?;
    let mut raw = Vec::new();
    let json = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if json {
        collect_strings(&serde_json::from_str(&text)?, &mut raw);
    } else {
        raw.extend(text.lines().map(str::to_owned));
    }
    let default = ["items/".to_owned()];
    let prefixes = if prefixes.is_empty() && json { &default[..] } else { prefixes };
    let mut out: Vec<String> = raw
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && !s.starts_with('#') && !s.contains(' '))
        .filter(|s| prefixes.is_empty() || prefixes.iter().any(|p| s.starts_with(p.as_str())))
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// The canonical texture role of a texture asset name, from its last `_suffix` (same table as the backporter's
/// `source_texture_role`). Unknown suffixes are not guessed.
fn texture_role(name: &str) -> Option<&'static str> {
    let file = name.rsplit(['/', '\\']).next()?;
    let (_, suffix) = file.rsplit_once('_')?;
    Some(match suffix.to_ascii_lowercase().as_str() {
        "co" | "color" | "colour" | "albedo" | "diff" | "diffuse" | "d" | "basecolor" => "co",
        "n" | "nm" | "nrm" | "norm" | "normal" => "n",
        "m" | "msk" | "mask" | "material" => "m",
        "r" | "rough" | "roughness" => "r",
        "s" | "sp" | "spec" | "specular" => "s",
        "ao" | "occlusion" | "ambientocclusion" => "ao",
        "mt" | "metal" | "metallic" => "metal",
        "e" | "em" | "emit" | "emissive" | "emission" => "em",
        "a" | "alpha" | "opacity" => "a",
        "orm" | "rma" | "mra" => "orm",
        _ => return None,
    })
}

/// Where the GLB for an item goes.
fn glb_path(out_dir: &Path, item: &str, flat: bool) -> PathBuf {
    let item = item.trim_matches('/');
    if flat {
        out_dir.join(format!("{}.glb", item.rsplit('/').next().unwrap_or("cosmetic")))
    } else {
        out_dir.join(format!("{item}.glb"))
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::Str(b) => Some(String::from_utf8_lossy(b).trim_end_matches('\0').to_owned()),
        _ => None,
    }
}

fn half(b: &[u8]) -> f32 {
    half::f16::from_le_bytes([b[0], b[1]]).to_f32()
}

fn guid_text(g: &[u8; 16]) -> String {
    g.iter().map(|b| format!("{b:02x}")).collect()
}

/// Appends `bytes` to the GLB buffer as a 4-aligned view; returns its index.
fn view(buffer: &mut Vec<u8>, views: &mut Vec<serde_json::Value>, bytes: &[u8], target: Option<u32>) -> usize {
    while buffer.len() % 4 != 0 {
        buffer.push(0);
    }
    let mut v = serde_json::json!({"buffer": 0, "byteOffset": buffer.len(), "byteLength": bytes.len()});
    if let Some(t) = target {
        v["target"] = t.into();
    }
    buffer.extend_from_slice(bytes);
    views.push(v);
    views.len() - 1
}

fn accessor(
    accessors: &mut Vec<serde_json::Value>,
    view: usize,
    component: u32,
    count: usize,
    kind: &str,
    bounds: Option<([f32; 3], [f32; 3])>,
) -> usize {
    let mut a = serde_json::json!({"bufferView": view, "componentType": component, "count": count, "type": kind});
    if let Some((min, max)) = bounds {
        a["min"] = min.to_vec().into();
        a["max"] = max.to_vec().into();
    }
    accessors.push(a);
    accessors.len() - 1
}

fn f32s(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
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

fn png_bytes(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(rgba)?;
    }
    Ok(out)
}

/// Wraps a glTF JSON document and its binary buffer as GLB bytes.
fn glb_bytes(json: &serde_json::Value, mut buffer: Vec<u8>) -> Result<Vec<u8>> {
    let mut json_bytes = serde_json::to_vec(json)?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    while buffer.len() % 4 != 0 {
        buffer.push(0);
    }
    let mut glb = Vec::with_capacity(28 + json_bytes.len() + buffer.len());
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&((12 + 8 + json_bytes.len() + 8 + buffer.len()) as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(buffer.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"BIN\0");
    glb.extend_from_slice(&buffer);
    Ok(glb)
}

/// The render skeleton: bone names, parents, local poses, inverse bind matrices.
struct Skeleton {
    names: Vec<String>,
    parents: Vec<i64>,
    local: Vec<[f32; 16]>,
    inverse_bind: Vec<[f32; 16]>,
}

fn read_skeleton(src: &Source<'_>, entry: &Listed) -> Result<Skeleton> {
    let doc = ebx::read(&src.payload(entry.file, entry.size as usize)?)?;
    let sk = doc.instances.first().and_then(|i| i.object.as_ref()).ok_or("skeleton instance is not read")?;
    let arr = |name: &str| -> Result<&Vec<Value>> {
        match sk.field(name) {
            Some(Value::Array(items, _)) => Ok(items),
            _ => Err(format!("skeleton has no {name}").into()),
        }
    };
    let matrix = |v: &Value| -> Result<[f32; 16]> {
        let Value::Object(o) = v else { return Err("pose is not an object".into()) };
        let col = |k: &str| -> Result<[f32; 3]> {
            let Some(Value::Object(c)) = o.field(k) else { return Err(format!("pose has no {k}").into()) };
            let f = |a: &str| match c.field(a) {
                Some(Value::Float(x)) => Ok(*x as f32),
                _ => Err::<f32, Box<dyn Error>>(format!("no {a}").into()),
            };
            Ok([f("x")?, f("y")?, f("z")?])
        };
        let (r, u, f, t) = (col("right")?, col("up")?, col("forward")?, col("trans")?);
        Ok([r[0], r[1], r[2], 0.0, u[0], u[1], u[2], 0.0, f[0], f[1], f[2], 0.0, t[0], t[1], t[2], 1.0])
    };
    let s = Skeleton {
        names: arr("BoneNames")?.iter().filter_map(text).collect(),
        parents: arr("Hierarchy")?.iter().map(|v| match v { Value::Int(i) => *i, Value::UInt(u) => *u as i64, _ => -1 }).collect(),
        local: arr("LocalPose")?.iter().map(matrix).collect::<Result<_>>()?,
        inverse_bind: arr("InverseModelPose")?.iter().map(matrix).collect::<Result<_>>()?,
    };
    if s.names.len() != s.parents.len() || s.names.len() != s.local.len() || s.names.len() != s.inverse_bind.len() {
        return Err("skeleton arrays have different lengths".into());
    }
    Ok(s)
}

/// Decodes a texture asset to RGBA8 at its largest stored mip: (pixels, width, height, format id, first mip).
fn decode_texture(
    src: &Source<'_>,
    bundle: &Bundle,
    toc: &str,
    bundle_name: &str,
    tex: &EbxEntry,
    decoder: &TextureDecoder,
) -> Result<(Vec<u8>, u32, u32, u32, usize)> {
    let doc = ebx::read(&src.payload(tex.file, tex.size)?)?;
    let rid = doc
        .instances
        .iter()
        .filter_map(|i| i.object.as_ref())
        .find_map(|o| match o.field("Resource") {
            Some(Value::Resource(r)) => Some(*r),
            _ => None,
        })
        .ok_or("no Resource field")?;
    let res = src.resource(toc, bundle_name, rid)?;
    let header = texture::read(&res.bytes)?;
    let format = texformat(header.format).ok_or_else(|| format!("format {} not decoded", header.format))?;
    // Prefer the whole chunk of the TOC's chunk table (every mip); a bundle's manifest row holds only the resident
    // tail of a streamed texture.
    let (file, size) = match bundle.toc_chunk(src, &header.chunk)? {
        Some(whole) => whole,
        None => bundle.chunk(src, &header.chunk)?,
    };
    let pixels = src.payload(file, size)?;
    let all_mips: usize = header.mip_sizes[..usize::from(header.mip_count).min(15)].iter().map(|m| *m as usize).sum();
    let first = if pixels.len() >= all_mips { 0 } else { usize::from(header.first_mip) };
    let (w, h) = ((u32::from(header.width) >> first).max(1), (u32::from(header.height) >> first).max(1));
    let level = pixels.get(..header.mip_sizes[first] as usize).ok_or("texture chunk shorter than its first stored mip")?;
    Ok((decoder.decode_rgba8(format, w, h, level)?, w, h, header.format, first))
}

/// Everything found once per run: item documents by name, MeshSets, the skeleton.
struct World<'a> {
    src: Source<'a>,
    items: BTreeMap<String, Listed>,
    meshsets: Vec<Listed>,
    skeleton: Option<Skeleton>,
    decoder: TextureDecoder,
}

struct Exported {
    sections: usize,
    vertices: usize,
    base_colour: Vec<String>,
}

/// Exports one item. `Ok(None)` means it has no mesh (stickers, profile items and the like).
fn export_item(world: &World<'_>, name: &str, out: &Path, opts: &Options, report: &mut String) -> Result<Option<Exported>> {
    let src = &world.src;
    let item = world.items.get(name).ok_or("item EBX not found")?;
    let doc = ebx::read(&src.payload(item.file, item.size as usize)?)?;
    let (mut mesh_asset, mut preset_asset) = (None, None);
    for object in doc.instances.iter().filter_map(|i| i.object.as_ref()) {
        if let Some(Value::Array(paths, _)) = object.field("AssetPaths") {
            for p in paths {
                let Value::Object(o) = p else { continue };
                let id = o.field("AssetTypeId").and_then(|v| match v {
                    Value::Int(i) => Some(*i),
                    Value::UInt(u) => Some(*u as i64),
                    _ => None,
                });
                match (id, o.field("AssetName").and_then(text)) {
                    (Some(2), Some(n)) => mesh_asset = Some(n),
                    (Some(3), Some(n)) => preset_asset = Some(n),
                    _ => {}
                }
            }
        }
    }
    let Some(mesh_asset) = mesh_asset else {
        let _ = writeln!(report, "item {name}: no mesh AssetPath");
        return Ok(None);
    };
    let _ = writeln!(report, "item {} ; mesh asset {mesh_asset} ; preset {preset_asset:?}", item.name);

    // The MeshSet: its name is `<dir>/<asset name>_mesh`; require a unique resource id.
    let suffix = format!("/{}_mesh", mesh_asset.to_ascii_lowercase());
    let matches: Vec<&Listed> = world.meshsets.iter().filter(|e| e.name.to_ascii_lowercase().ends_with(&suffix)).collect();
    let rids: BTreeSet<u64> = matches.iter().filter_map(|e| e.resource_id).collect();
    if rids.len() != 1 {
        return Err(format!("{} distinct MeshSets match {suffix}", rids.len()).into());
    }
    let entry = matches[0];
    let resource = src.resource(&entry.toc, &entry.bundle, entry.resource_id.ok_or("no rid")?)?;
    let mesh = meshset::read_resource(&resource.bytes, &resource.meta)?;
    let _ = writeln!(report, "meshset {} in {}", resource.name, entry.bundle);
    let _ = writeln!(
        report,
        "  type {:?}, {} LODs, header {:#x}, bone ids {:?}",
        mesh.mesh_type(), mesh.lods.len(), mesh.header.len(), mesh.bone_ids.as_ref().map(Vec::len),
    );

    // LOD 0 geometry.
    let lod = mesh.lods.first().ok_or("no LOD")?;
    let bundle = src.bundle(&entry.toc, &entry.bundle)?;
    let (file, size) = bundle.chunk(src, &lod.chunk)?;
    let geometry = src.payload(file, size)?;
    let (vertex_bytes, index_bytes) = (lod.vertex_bytes as usize, lod.index_bytes as usize);
    let _ = writeln!(report, "  LOD0 chunk {} bytes (vertices {vertex_bytes}, indices {index_bytes})", geometry.len());
    if geometry.len() < vertex_bytes + index_bytes {
        return Err("geometry chunk is shorter than its declared buffers".into());
    }
    let (vertices, indices) = (&geometry[..vertex_bytes], &geometry[vertex_bytes..vertex_bytes + index_bytes]);
    let skeleton = if opts.skinned { world.skeleton.as_ref() } else { None };

    // Textures of each section's shader block, by material key: decoded once per item.
    let ebx_by_guid = src.ebx_index(&entry.toc, &entry.bundle)?;
    let depot_entry = src
        .listing(&entry.toc)?
        .entries()
        .find(|e| e.bundle == entry.bundle && e.kind == Kind::Res && e.resource_type == Some(depot::RTYPE));
    let depot_data = match &depot_entry {
        Some(de) => {
            let res = src.resource(&de.toc, &de.bundle, de.resource_id.ok_or("depot has no rid")?)?;
            let d = depot::read(&res.bytes, &res.meta)?;
            let _ = writeln!(report, "depot {} : {} entries", res.name, d.entries.len());
            Some(d)
        }
        None => {
            let _ = writeln!(report, "no shader block depot in the mesh's bundle");
            None
        }
    };
    let textures_dir = out.with_extension("textures");
    let mut written_png = BTreeSet::new();
    // key -> the colour texture (name, PNG bytes), if any.
    let mut colour_by_key: BTreeMap<u64, Option<(String, Vec<u8>)>> = BTreeMap::new();
    let mut texture_for_key = |key: u64, report: &mut String| -> Result<Option<(String, Vec<u8>)>> {
        let Some(d) = &depot_data else { return Ok(None) };
        let Some((_, block_index)) = d.entries.iter().find(|(k, _)| *k == key) else {
            let _ = writeln!(report, "  key {key:#018x}: no depot entry");
            return Ok(None);
        };
        let block = &d.blocks[*block_index];
        let params = depot::params(&block.data)?;
        let _ = writeln!(report, "  key {key:#018x}: block with {} parameters", params.len());
        let mut colour = None;
        for p in params {
            let Some(t) = p.texture_ref(&block.data) else { continue };
            let mut g = [0u8; 16];
            g.copy_from_slice(&t[17..33]);
            // The reference stores the file GUID with its first three groups byte-swapped.
            let mut swapped = g;
            swapped[0..4].reverse();
            swapped[4..6].reverse();
            swapped[6..8].reverse();
            let Some(tex) = ebx_by_guid.get(&g).or_else(|| ebx_by_guid.get(&swapped)) else {
                let _ = writeln!(report, "    param {:#06x}: texture {} not in this bundle", p.extra, guid_text(&swapped));
                continue;
            };
            let role = texture_role(&tex.name);
            let want_colour = opts.embed && role == Some("co") && colour.is_none();
            let want_png = opts.png && !written_png.contains(&tex.name);
            if !want_colour && !want_png {
                let _ = writeln!(report, "    param {:#06x}: {} (role {})", p.extra, tex.name, role.unwrap_or("?"));
                continue;
            }
            let (rgba, w, h, format, first) = match decode_texture(src, &bundle, &entry.toc, &entry.bundle, tex, &world.decoder) {
                Ok(t) => t,
                Err(e) => {
                    let _ = writeln!(report, "    param {:#06x}: {}: {e}", p.extra, tex.name);
                    continue;
                }
            };
            let (rgba, w, h) = match opts.max_tex {
                Some(max) => shrink(rgba, w, h, max),
                None => (rgba, w, h),
            };
            let png = png_bytes(&rgba, w, h)?;
            let base = tex.name.rsplit('/').next().unwrap_or("texture").to_owned();
            if want_png {
                fs::create_dir_all(&textures_dir)?;
                fs::write(textures_dir.join(format!("{base}.png")), &png)?;
                written_png.insert(tex.name.clone());
            }
            let _ = writeln!(
                report,
                "    param {:#06x}: {} role {} ({w}x{h}, format {format}, first mip {first}){}",
                p.extra, tex.name, role.unwrap_or("?"), if want_colour { " -> base colour" } else { "" },
            );
            if want_colour {
                colour = Some((tex.name.clone(), png));
            }
        }
        Ok(colour)
    };

    // Build the GLB.
    let mut buffer: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut meshes = Vec::new();
    let mut materials: Vec<serde_json::Value> = Vec::new();
    let mut images: Vec<serde_json::Value> = Vec::new();
    let mut material_by_key: BTreeMap<u64, usize> = BTreeMap::new();
    let mut skinned_mesh: Vec<bool> = Vec::new();
    let mut total_vertices = 0;
    let mut base_colour = Vec::new();
    for (si, section) in lod.sections.iter().enumerate() {
        if section.name.to_ascii_lowercase().ends_with("_shadow") {
            continue;
        }
        let n = section.vertices as usize;
        let decl = &section.decl;
        let read_at = |u: u8, v: usize, len: usize| -> Option<&[u8]> {
            let e = decl.element(u)?;
            if e.stream == 255 {
                return None;
            }
            let base = section.stream_offset(usize::from(e.stream))?;
            let stride = usize::from(*decl.strides.get(usize::from(e.stream))?);
            let at = base + v * stride + usize::from(e.offset);
            vertices.get(at..at + len)
        };
        let mut positions = Vec::with_capacity(n * 3);
        let mut normals = Vec::with_capacity(n * 3);
        let mut uv0 = Vec::with_capacity(n * 2);
        let mut uv1 = Vec::with_capacity(n * 2);
        let mut joints = [Vec::with_capacity(n * 4), Vec::with_capacity(n * 4)];
        let mut weights = [Vec::with_capacity(n * 4), Vec::with_capacity(n * 4)];
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        // Skin only sections that carry blend data whose bones the skeleton has.
        let mut skin = skeleton.is_some() && read_at(usage::BLEND_INDICES, 0, 8).is_some() && read_at(usage::BLEND_WEIGHTS, 0, 4).is_some();
        for v in 0..n {
            let p = read_at(usage::POSITION, v, 8).ok_or("missing position")?;
            let pos = [half(&p[0..2]), half(&p[2..4]), half(&p[4..6])];
            for k in 0..3 {
                min[k] = min[k].min(pos[k]);
                max[k] = max[k].max(pos[k]);
            }
            positions.extend_from_slice(&pos);
            match read_at(usage::TANGENT_SPACE, v, 4) {
                Some(t) => normals.extend_from_slice(&tangent::decode([t[0], t[1], t[2], t[3]]).normal),
                None => normals.extend_from_slice(&[0.0, 1.0, 0.0]),
            }
            for (usage_id, out) in [(usage::TEXCOORD0, &mut uv0), (usage::TEXCOORD1, &mut uv1)] {
                match read_at(usage_id, v, 4) {
                    Some(t) => out.extend_from_slice(&[half(&t[0..2]), half(&t[2..4])]),
                    None => out.extend_from_slice(&[0.0, 0.0]),
                }
            }
            if !skin {
                continue;
            }
            for (set, usage_id) in [usage::BLEND_INDICES, 3u8].into_iter().enumerate() {
                match read_at(usage_id, v, 8) {
                    Some(t) => {
                        for k in 0..4 {
                            let local = usize::from(u16::from_le_bytes([t[2 * k], t[2 * k + 1]]));
                            // A section's vertices name bones by their index into the section's bone list.
                            joints[set].push(section.bones.get(local).copied().unwrap_or(local as u16));
                        }
                    }
                    None => joints[set].extend_from_slice(&[0; 4]),
                }
            }
            for (set, usage_id) in [usage::BLEND_WEIGHTS, 5u8].into_iter().enumerate() {
                match read_at(usage_id, v, 4) {
                    Some(t) => weights[set].extend(t.iter().map(|b| f32::from(*b) / 255.0)),
                    None => weights[set].extend_from_slice(&[0.0; 4]),
                }
            }
        }
        if skin && let Some(sk) = skeleton {
            let bones = sk.names.len() as u16;
            if joints.iter().flatten().any(|j| *j >= bones) {
                let _ = writeln!(report, "  section {si}: joint index past the skeleton's {bones} bones; exported unskinned");
                skin = false;
            }
        }
        // Indices: the section's triangles.
        let size = usize::from(lod.index_size);
        let first = section.start_index as usize;
        let count = section.primitives as usize * 3;
        let mut tris: Vec<u32> = Vec::with_capacity(count);
        for i in first..first + count {
            let raw = indices.get(i * size..i * size + size).ok_or("index out of range")?;
            tris.push(if size == 2 { u32::from(u16::from_le_bytes([raw[0], raw[1]])) } else { u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) });
        }
        let (lo, hi) = (tris.iter().min().copied().unwrap_or(0), tris.iter().max().copied().unwrap_or(0));
        let _ = writeln!(
            report,
            "  section {si} {}: {n} vertices, {} triangles, index range {lo}..{hi}, key {:#018x}, stride {}, bones {}, skinned {skin}; bounds {min:?} {max:?}",
            section.name, section.primitives, section.key, section.stride, section.bones.len(),
        );
        // Indices may be absolute in the LOD's vertex buffer; rebase to the section's first vertex when they are.
        let section_first_vertex = section.vertex_offset as usize / usize::from(section.stride).max(1);
        if hi as usize >= n && lo as usize >= section_first_vertex {
            for t in &mut tris {
                *t -= section_first_vertex as u32;
            }
            let _ = writeln!(report, "    indices were absolute; rebased by {section_first_vertex}");
        }
        if tris.iter().any(|t| *t as usize >= n) {
            return Err(format!("section {si}: index past its {n} vertices").into());
        }

        // Material for the section's key: base colour texture when found, else a plain grey.
        let material = match material_by_key.get(&section.key) {
            Some(m) => *m,
            None => {
                if !colour_by_key.contains_key(&section.key) {
                    let found = texture_for_key(section.key, report)?;
                    colour_by_key.insert(section.key, found);
                }
                let mut m = serde_json::json!({
                    "name": format!("key_{:016x}", section.key),
                    "pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.8, 0.8, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.8},
                    "doubleSided": true,
                });
                if let Some(Some((tex_name, png))) = colour_by_key.get(&section.key) {
                    let iv = view(&mut buffer, &mut views, png, None);
                    images.push(serde_json::json!({"bufferView": iv, "mimeType": "image/png", "name": tex_name}));
                    m["pbrMetallicRoughness"] = serde_json::json!({"baseColorTexture": {"index": images.len() - 1}, "metallicFactor": 0.0, "roughnessFactor": 0.8});
                    base_colour.push(tex_name.clone());
                }
                materials.push(m);
                material_by_key.insert(section.key, materials.len() - 1);
                materials.len() - 1
            }
        };

        let attr = |buffer: &mut Vec<u8>, views: &mut Vec<_>, accessors: &mut Vec<_>, bytes: Vec<u8>, ct: u32, kind: &str, b| {
            let v = view(buffer, views, &bytes, Some(34962));
            accessor(accessors, v, ct, n, kind, b)
        };
        let mut attributes = serde_json::json!({
            "POSITION": attr(&mut buffer, &mut views, &mut accessors, f32s(&positions), 5126, "VEC3", Some((min, max))),
            "NORMAL": attr(&mut buffer, &mut views, &mut accessors, f32s(&normals), 5126, "VEC3", None),
            "TEXCOORD_0": attr(&mut buffer, &mut views, &mut accessors, f32s(&uv0), 5126, "VEC2", None),
            "TEXCOORD_1": attr(&mut buffer, &mut views, &mut accessors, f32s(&uv1), 5126, "VEC2", None),
        });
        if skin {
            for set in 0..2 {
                let j: Vec<u8> = joints[set].iter().flat_map(|j| j.to_le_bytes()).collect();
                attributes[format!("JOINTS_{set}")] = attr(&mut buffer, &mut views, &mut accessors, j, 5123, "VEC4", None).into();
                attributes[format!("WEIGHTS_{set}")] = attr(&mut buffer, &mut views, &mut accessors, f32s(&weights[set]), 5126, "VEC4", None).into();
            }
        }
        let iv = view(&mut buffer, &mut views, &tris.iter().flat_map(|t| t.to_le_bytes()).collect::<Vec<_>>(), Some(34963));
        let a_idx = accessor(&mut accessors, iv, 5125, tris.len(), "SCALAR", None);
        meshes.push(serde_json::json!({
            "name": format!("RS_LOD0_SECTION{si}_{}", section.name),
            "primitives": [{"attributes": attributes, "indices": a_idx, "material": material, "mode": 4}],
        }));
        skinned_mesh.push(skin);
        total_vertices += n;
    }
    if meshes.is_empty() {
        return Err("LOD 0 has no non-shadow section".into());
    }

    // Nodes: the skeleton joints with their local poses (when any mesh is skinned), then one node per mesh.
    let mut nodes: Vec<serde_json::Value> = Vec::new();
    let mut scene_nodes = Vec::new();
    let mut skins = Vec::new();
    if let Some(sk) = skeleton.filter(|_| skinned_mesh.iter().any(|s| *s)) {
        nodes = sk.names.iter().zip(&sk.local).map(|(name, m)| serde_json::json!({"name": name, "matrix": m.to_vec()})).collect();
        for (i, parent) in sk.parents.iter().enumerate() {
            match usize::try_from(*parent).ok().filter(|p| *p < nodes.len()) {
                Some(p) => {
                    let children = nodes[p].as_object_mut().unwrap().entry("children").or_insert_with(|| serde_json::json!([]));
                    children.as_array_mut().unwrap().push(i.into());
                }
                None => scene_nodes.push(i),
            }
        }
        let ibm: Vec<u8> = sk.inverse_bind.iter().flat_map(|m| f32s(m)).collect();
        let ibm_view = view(&mut buffer, &mut views, &ibm, None);
        let ibm_accessor = accessor(&mut accessors, ibm_view, 5126, sk.inverse_bind.len(), "MAT4", None);
        skins.push(serde_json::json!({"joints": (0..sk.names.len()).collect::<Vec<_>>(), "inverseBindMatrices": ibm_accessor}));
    }
    for (i, skinned) in skinned_mesh.iter().enumerate() {
        let mut node = serde_json::json!({"name": format!("mesh{i}"), "mesh": i});
        if *skinned && !skins.is_empty() {
            node["skin"] = 0.into();
        }
        nodes.push(node);
        scene_nodes.push(nodes.len() - 1);
    }
    let mut json = serde_json::json!({
        "asset": {"version": "2.0", "generator": "reskate-backporter cosmetic-export"},
        "scene": 0, "scenes": [{"nodes": scene_nodes}],
        "nodes": nodes, "meshes": meshes, "materials": materials,
        "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": buffer.len()}],
    });
    if !skins.is_empty() {
        json["skins"] = skins.into();
    }
    if !images.is_empty() {
        json["textures"] = (0..images.len()).map(|i| serde_json::json!({"source": i, "sampler": 0})).collect::<Vec<_>>().into();
        json["samplers"] = serde_json::json!([{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}]);
        json["images"] = images.into();
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(out, glb_bytes(&json, buffer)?)?;
    Ok(Some(Exported { sections: skinned_mesh.len(), vertices: total_vertices, base_colour }))
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (data, dll, out_dir, mut opts) = parse_args(&args)?;
    for file in opts.name_files.clone() {
        let names = read_names(&file, &opts.prefixes)?;
        println!("{}: {} names", file.display(), names.len());
        opts.names.extend(names);
    }
    if opts.names.is_empty() && opts.prefixes.is_empty() {
        return Err(format!("nothing to export: give --name, --names or --prefix\n{USAGE}").into());
    }
    fs::create_dir_all(&out_dir)?;

    let oodle = unsafe { Oodle::load(&dll, Version::V9)? };
    let folder = Folder::open(&data)?;
    let src = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };

    // One pass over the manifests: wanted item documents, every MeshSet, the render skeleton.
    let wanted = |name: &str| opts.names.contains(name) || opts.prefixes.iter().any(|p| name.starts_with(p.as_str()));
    let mut items = BTreeMap::new();
    let mut meshsets = Vec::new();
    let mut skeleton_entry = None;
    for toc in folder.tocs.iter().filter(|t| {
        let l = t.to_ascii_lowercase();
        !l.contains("/levels/") && !l.contains("/loc/")
    }) {
        let listing = src.listing(toc)?;
        for entry in listing.entries() {
            if entry.kind == Kind::Ebx {
                let lower = entry.name.to_ascii_lowercase();
                if wanted(&lower) && !items.contains_key(&lower) {
                    items.insert(lower, entry);
                }
            } else if entry.kind == Kind::Res && entry.resource_type == Some(MESHSET) {
                meshsets.push(entry);
            }
        }
    }
    if opts.skinned {
        for toc in folder.tocs.iter().filter(|t| t.to_ascii_lowercase().contains("bam_levelroot")) {
            if let Some(e) = src.listing(toc)?.entries().find(|e| e.kind == Kind::Ebx && e.name.eq_ignore_ascii_case(RENDER_SKELETON)) {
                skeleton_entry = Some(e);
                break;
            }
        }
    }
    let mut report = String::new();
    let skeleton = match &skeleton_entry {
        Some(e) => {
            let sk = read_skeleton(&src, e)?;
            let _ = writeln!(report, "skeleton {RENDER_SKELETON}: {} joints", sk.names.len());
            Some(sk)
        }
        None if opts.skinned => {
            let _ = writeln!(report, "render skeleton not found: meshes are exported unskinned");
            None
        }
        None => None,
    };
    println!("{} items found ({} asked by name), {} MeshSets", items.len(), opts.names.len(), meshsets.len());
    let world = World { src, items, meshsets, skeleton, decoder: TextureDecoder::default() };

    let mut all: BTreeSet<String> = opts.names.clone();
    all.extend(world.items.keys().cloned());
    let mut tsv = String::from("item\tstatus\tsections\tvertices\tbase_colour\tnote\n");
    let (mut written, mut skipped, mut failed) = (0usize, 0usize, 0usize);
    for (n, name) in all.iter().enumerate() {
        if n % 100 == 0 && n > 0 {
            println!("  {n}/{} ({written} written, {skipped} skipped, {failed} failed)", all.len());
        }
        let out = glb_path(&out_dir, name, opts.flat);
        if out.exists() && !opts.overwrite {
            skipped += 1;
            let _ = writeln!(tsv, "{name}\tskipped\t\t\t\tfile exists");
            continue;
        }
        let mut item_report = String::new();
        match export_item(&world, name, &out, &opts, &mut item_report) {
            Ok(Some(e)) => {
                written += 1;
                let _ = writeln!(tsv, "{name}\twritten\t{}\t{}\t{}\t", e.sections, e.vertices, e.base_colour.join(","));
            }
            Ok(None) => {
                skipped += 1;
                let _ = writeln!(tsv, "{name}\tskipped\t\t\t\tno mesh");
            }
            Err(err) => {
                failed += 1;
                let _ = writeln!(item_report, "FAILED: {err}");
                let _ = writeln!(tsv, "{name}\tfailed\t\t\t\t{}", err.to_string().replace(['\t', '\n'], " "));
            }
        }
        report.push_str(&item_report);
        report.push('\n');
    }
    if opts.legacy {
        fs::write(out_dir.join("report.txt"), &report)?;
        println!("{report}");
    } else {
        fs::write(out_dir.join("cosmetic-export.txt"), &report)?;
        fs::write(out_dir.join("cosmetic-export.tsv"), &tsv)?;
    }
    println!("written {written}, skipped {skipped}, failed {failed}. Report: {}", out_dir.join(if opts.legacy { "report.txt" } else { "cosmetic-export.tsv" }).display());
    if opts.legacy && failed > 0 {
        return Err("export failed (see report.txt)".into());
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("cosmetic-export failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn legacy_and_bulk_forms() {
        let (_, _, out, o) = parse_args(&s(&["D", "o.dll", "Items/Cust_Shoes/Own_X", "outdir"])).unwrap();
        assert_eq!(out, PathBuf::from("outdir"));
        assert!(o.legacy && o.flat && o.png && o.skinned && o.embed);
        assert!(o.names.contains("items/cust_shoes/own_x"));

        let (_, _, out, o) = parse_args(&s(&["D", "o.dll", "out", "--name", "a/b,c/d", "--static", "--max-tex", "1024", "--no-embed"])).unwrap();
        assert_eq!(out, PathBuf::from("out"));
        assert!(!o.legacy && !o.flat && !o.skinned && !o.embed && !o.png);
        assert_eq!(o.names.len(), 2);
        assert_eq!(o.max_tex, Some(1024));

        assert!(parse_args(&s(&["D", "o.dll"])).is_err());
        assert!(parse_args(&s(&["D", "o.dll", "out", "--bogus"])).is_err());
        assert!(parse_args(&s(&["D", "o.dll", "out", "--max-tex"])).is_err());
    }

    #[test]
    fn names_from_site_manifest_and_text() {
        let dir = env::temp_dir().join(format!("cosexp-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("m.json"),
            r#"{"items":[{"gamePath":"items/Cust_Hats/own_a","gameThumb":"thumbnail/tool/own_a","name":"A b"},{"gamePath":"items/decks/d"}]}"#,
        )
        .unwrap();
        fs::write(dir.join("n.txt"), "# comment\nitems/x/y\n\n  Items/Z/W \n").unwrap();
        assert_eq!(read_names(&dir.join("m.json"), &[]).unwrap(), vec!["items/cust_hats/own_a", "items/decks/d"]);
        assert_eq!(read_names(&dir.join("m.json"), &s(&["items/decks/"])).unwrap(), vec!["items/decks/d"]);
        assert_eq!(read_names(&dir.join("n.txt"), &[]).unwrap(), vec!["items/x/y", "items/z/w"]);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn roles_and_paths() {
        assert_eq!(texture_role("characters/x/shirt_tshirt_co"), Some("co"));
        assert_eq!(texture_role("characters/x/shirt_tshirt_N"), Some("n"));
        assert_eq!(texture_role("characters/x/shirt_tshirt_lrg"), None);
        assert_eq!(texture_role("noseparator"), None);
        let out = Path::new("out");
        assert_eq!(glb_path(out, "items/cust_hats/own_a", false), Path::new("out/items/cust_hats/own_a.glb"));
        assert_eq!(glb_path(out, "items/cust_hats/own_a", true), Path::new("out/own_a.glb"));
    }

    #[test]
    fn glb_container_is_aligned() {
        let json = serde_json::json!({"asset": {"version": "2.0"}});
        let glb = glb_bytes(&json, vec![1, 2, 3]).unwrap();
        assert_eq!(&glb[0..4], b"glTF");
        assert_eq!(u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize, glb.len());
        let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        assert_eq!(json_len % 4, 0);
        let bin_len = u32::from_le_bytes(glb[20 + json_len..24 + json_len].try_into().unwrap()) as usize;
        assert_eq!(bin_len, 4);
        let png = png_bytes(&[255; 4 * 4], 2, 2).unwrap();
        assert_eq!(&png[1..4], b"PNG");
    }
}
