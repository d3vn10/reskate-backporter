//! Dumps a cosmetic's mesh and textures to a folder, the way ReSkate Studio's "Export GLB" does for a skinned item:
//! `<name>.glb` (one primitive per non-shadow section of LOD 0, with positions, normals, UV sets, joints, weights; the
//! render skeleton as the node hierarchy) and `<name>.textures/*.png` (every texture the mesh's shader block names,
//! decoded as stored: base colour, normal, mask and so on; Studio additionally composites these with the appearance
//! preset, which this tool does not).
//!
//! Usage: cosmetic-export <Data> <oo2core_9_win64.dll> <item EBX name, e.g. items/cust_shoes/own_x> <output dir>
//! Writes `report.txt` beside the files: what was found, counts, bounds, the depot's texture parameters.

use std::{collections::BTreeSet, env, error::Error, fmt::Write as _, fs, path::Path};

use frostbite_formats::{
    bundle::Kind,
    depot,
    ebx::{self, Value},
    folder::{Folder, Source},
    meshset::{self, usage},
    tangent, texture, MESHSET,
};
use primase_core::TexFormat;
use primase_foundations::compress::oodle::{Oodle, Version};
use primase_texcodec::{Decoder as TextureDecoder, TexDecoder};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const RENDER_SKELETON: &str = "characters/maincharacters/common/animbase/animbase_default_renderskeleton";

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

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 4 {
        return Err("Usage: cosmetic-export <Data> <oodle.dll> <item EBX name> <output dir>".into());
    }
    let oodle = unsafe { Oodle::load(Path::new(&args[1]), Version::V9)? };
    let folder = Folder::open(Path::new(&args[0]))?;
    let src = Source { folder: &folder, base: Some(&folder), oodle: Some(&oodle) };
    let item_name = args[2].to_ascii_lowercase();
    let out_dir = Path::new(&args[3]);
    let stem = item_name.rsplit('/').next().unwrap_or("cosmetic").to_owned();
    let mut report = String::new();

    // 1. The item and its mesh name.
    let mut item = None;
    let mut meshsets = Vec::new();
    let mut skeleton_entry = None;
    for toc in folder.tocs.iter().filter(|t| {
        let l = t.to_ascii_lowercase();
        !l.contains("/levels/") && !l.contains("/loc/")
    }) {
        let listing = src.listing(toc)?;
        for entry in listing.entries() {
            let lower = entry.name.to_ascii_lowercase();
            if entry.kind == Kind::Ebx && lower == item_name && item.is_none() {
                item = Some(entry.clone());
            }
            if entry.kind == Kind::Res && entry.resource_type == Some(MESHSET) {
                meshsets.push(entry);
            }
        }
    }
    for toc in folder.tocs.iter().filter(|t| t.to_ascii_lowercase().contains("bam_levelroot")) {
        let listing = src.listing(toc)?;
        for entry in listing.entries() {
            if entry.kind == Kind::Ebx && entry.name.eq_ignore_ascii_case(RENDER_SKELETON) && skeleton_entry.is_none() {
                skeleton_entry = Some(entry.clone());
            }
        }
    }
    let item = item.ok_or("item EBX not found")?;
    let doc = ebx::read(&src.payload(item.file, item.size as usize)?)?;
    let mut mesh_asset = None;
    let mut preset_asset = None;
    for instance in &doc.instances {
        let Some(object) = &instance.object else { continue };
        if let Some(Value::Array(paths, _)) = object.field("AssetPaths") {
            for p in paths {
                let Value::Object(o) = p else { continue };
                let id = o.field("AssetTypeId").and_then(|v| if let Value::Int(i) = v { Some(*i) } else if let Value::UInt(u) = v { Some(*u as i64) } else { None });
                let name = o.field("AssetName").and_then(text);
                match (id, name) {
                    (Some(2), Some(n)) => mesh_asset = Some(n),
                    (Some(3), Some(n)) => preset_asset = Some(n),
                    _ => {}
                }
            }
        }
    }
    let mesh_asset = mesh_asset.ok_or("the item has no mesh AssetPath")?;
    let _ = writeln!(report, "item {} ; mesh asset {mesh_asset} ; preset {preset_asset:?}", item.name);

    // 2. The MeshSet: its name is `<dir>/<asset name>_mesh`; require a unique resource id.
    let suffix = format!("/{}_mesh", mesh_asset.to_ascii_lowercase());
    let matches: Vec<_> = meshsets.iter().filter(|e| e.name.to_ascii_lowercase().ends_with(&suffix)).collect();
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

    // 3. LOD 0 geometry.
    let lod = mesh.lods.first().ok_or("no LOD")?;
    let bundle = src.bundle(&entry.toc, &entry.bundle)?;
    let (file, size) = bundle.chunk(&src, &lod.chunk)?;
    let geometry = src.payload(file, size)?;
    let vertex_bytes = lod.vertex_bytes as usize;
    let index_bytes = lod.index_bytes as usize;
    let _ = writeln!(report, "  LOD0 chunk {} bytes (vertices {vertex_bytes}, indices {index_bytes})", geometry.len());
    if geometry.len() < vertex_bytes + index_bytes {
        return Err("geometry chunk is shorter than its declared buffers".into());
    }
    let (vertices, indices) = (&geometry[..vertex_bytes], &geometry[vertex_bytes..vertex_bytes + index_bytes]);

    // 4. The render skeleton.
    let skeleton_entry = skeleton_entry.ok_or("render skeleton EBX not found")?;
    let skeleton_doc = ebx::read(&src.payload(skeleton_entry.file, skeleton_entry.size as usize)?)?;
    let sk = skeleton_doc.instances.first().and_then(|i| i.object.as_ref()).ok_or("skeleton instance is not read")?;
    let arr = |name: &str| -> Result<&Vec<Value>> {
        match sk.field(name) {
            Some(Value::Array(items, _)) => Ok(items),
            _ => Err(format!("skeleton has no {name}").into()),
        }
    };
    let bone_names: Vec<String> = arr("BoneNames")?.iter().filter_map(text).collect();
    let hierarchy: Vec<i64> = arr("Hierarchy")?.iter().map(|v| match v { Value::Int(i) => *i, Value::UInt(u) => *u as i64, _ => -1 }).collect();
    let matrix = |v: &Value| -> Result<[f32; 16]> {
        let Value::Object(o) = v else { return Err("pose is not an object".into()) };
        let col = |k: &str| -> Result<[f32; 3]> {
            let Some(Value::Object(c)) = o.field(k) else { return Err(format!("pose has no {k}").into()) };
            let f = |a: &str| match c.field(a) { Some(Value::Float(x)) => Ok(*x as f32), _ => Err::<f32, Box<dyn Error>>(format!("no {a}").into()) };
            Ok([f("x")?, f("y")?, f("z")?])
        };
        let (r, u, f, t) = (col("right")?, col("up")?, col("forward")?, col("trans")?);
        Ok([r[0], r[1], r[2], 0.0, u[0], u[1], u[2], 0.0, f[0], f[1], f[2], 0.0, t[0], t[1], t[2], 1.0])
    };
    let local_poses: Vec<[f32; 16]> = arr("LocalPose")?.iter().map(matrix).collect::<Result<_>>()?;
    let inverse_binds: Vec<[f32; 16]> = arr("InverseModelPose")?.iter().map(matrix).collect::<Result<_>>()?;
    if bone_names.len() != hierarchy.len() || bone_names.len() != local_poses.len() || bone_names.len() != inverse_binds.len() {
        return Err("skeleton arrays have different lengths".into());
    }
    let _ = writeln!(report, "skeleton {}: {} joints", RENDER_SKELETON, bone_names.len());

    // 5. Build the GLB.
    let mut buffer: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut primitives = Vec::new();
    let mut keys = BTreeSet::new();
    for (si, section) in lod.sections.iter().enumerate() {
        if section.name.to_ascii_lowercase().ends_with("_shadow") {
            continue;
        }
        keys.insert(section.key);
        let n = section.vertices as usize;
        let decl = &section.decl;
        let element = |u: u8| decl.element(u);
        let stream_base = |s: u8| section.stream_offset(usize::from(s));
        let read_at = |u: u8, v: usize, len: usize| -> Option<&[u8]> {
            let e = element(u)?;
            if e.stream == 255 { return None; }
            let base = stream_base(e.stream)?;
            let stride = usize::from(*decl.strides.get(usize::from(e.stream))?);
            let at = base + v * stride + usize::from(e.offset);
            vertices.get(at..at + len)
        };
        let mut positions = Vec::with_capacity(n * 3);
        let mut normals = Vec::with_capacity(n * 3);
        let mut uv0 = Vec::with_capacity(n * 2);
        let mut uv1 = Vec::with_capacity(n * 2);
        let mut joints0 = Vec::with_capacity(n * 4);
        let mut joints1 = Vec::with_capacity(n * 4);
        let mut weights0 = Vec::with_capacity(n * 4);
        let mut weights1 = Vec::with_capacity(n * 4);
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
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
            for (usage_id, out) in [(usage::BLEND_INDICES, &mut joints0), (3u8, &mut joints1)] {
                match read_at(usage_id, v, 8) {
                    Some(t) => {
                        for k in 0..4 {
                            let local = usize::from(u16::from_le_bytes([t[2 * k], t[2 * k + 1]]));
                            // A section's vertices name bones by their index into the section's bone list.
                            let global = section.bones.get(local).copied().unwrap_or(local as u16);
                            out.push(global);
                        }
                    }
                    None => out.extend_from_slice(&[0; 4]),
                }
            }
            for (usage_id, out) in [(usage::BLEND_WEIGHTS, &mut weights0), (5u8, &mut weights1)] {
                match read_at(usage_id, v, 4) {
                    Some(t) => out.extend(t.iter().map(|b| f32::from(*b) / 255.0)),
                    None => out.extend_from_slice(&[0.0; 4]),
                }
            }
        }
        // Indices: the section's triangles, relative to its first vertex.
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
            "  section {si} {}: {n} vertices, {} triangles, index range {lo}..{hi}, key {:#018x}, stride {}, bones {}; bounds {min:?} {max:?}",
            section.name, section.primitives, section.key, section.stride, section.bones.len(),
        );
        // Indices may be absolute in the LOD's vertex buffer; rebase to the section's first vertex when they are.
        let stride_total = usize::from(section.stride).max(1);
        let section_first_vertex = section.vertex_offset as usize / stride_total;
        if hi as usize >= n && lo as usize >= section_first_vertex {
            for t in &mut tris {
                *t -= section_first_vertex as u32;
            }
            let _ = writeln!(report, "    indices were absolute; rebased by {section_first_vertex}");
        }
        let pv = view(&mut buffer, &mut views, &f32s(&positions), Some(34962));
        let nv = view(&mut buffer, &mut views, &f32s(&normals), Some(34962));
        let u0 = view(&mut buffer, &mut views, &f32s(&uv0), Some(34962));
        let u1 = view(&mut buffer, &mut views, &f32s(&uv1), Some(34962));
        let j0 = view(&mut buffer, &mut views, &joints0.iter().flat_map(|j| j.to_le_bytes()).collect::<Vec<_>>(), Some(34962));
        let w0 = view(&mut buffer, &mut views, &f32s(&weights0), Some(34962));
        let j1 = view(&mut buffer, &mut views, &joints1.iter().flat_map(|j| j.to_le_bytes()).collect::<Vec<_>>(), Some(34962));
        let w1 = view(&mut buffer, &mut views, &f32s(&weights1), Some(34962));
        let iv = view(&mut buffer, &mut views, &tris.iter().flat_map(|t| t.to_le_bytes()).collect::<Vec<_>>(), Some(34963));
        let a_pos = accessor(&mut accessors, pv, 5126, n, "VEC3", Some((min, max)));
        let a_nrm = accessor(&mut accessors, nv, 5126, n, "VEC3", None);
        let a_u0 = accessor(&mut accessors, u0, 5126, n, "VEC2", None);
        let a_u1 = accessor(&mut accessors, u1, 5126, n, "VEC2", None);
        let a_j0 = accessor(&mut accessors, j0, 5123, n, "VEC4", None);
        let a_w0 = accessor(&mut accessors, w0, 5126, n, "VEC4", None);
        let a_j1 = accessor(&mut accessors, j1, 5123, n, "VEC4", None);
        let a_w1 = accessor(&mut accessors, w1, 5126, n, "VEC4", None);
        let a_idx = accessor(&mut accessors, iv, 5125, tris.len(), "SCALAR", None);
        primitives.push(serde_json::json!({
            "name": format!("RS_LOD0_SECTION{si}_{}", section.name),
            "primitives": [{"attributes": {"POSITION": a_pos, "NORMAL": a_nrm, "TEXCOORD_0": a_u0, "TEXCOORD_1": a_u1,
                "JOINTS_0": a_j0, "WEIGHTS_0": a_w0, "JOINTS_1": a_j1, "WEIGHTS_1": a_w1}, "indices": a_idx, "mode": 4}],
        }));
    }
    // Nodes: the skeleton joints with their local poses, then one node per mesh.
    let mut nodes: Vec<serde_json::Value> = bone_names
        .iter()
        .zip(&local_poses)
        .map(|(name, m)| serde_json::json!({"name": name, "matrix": m.to_vec(), "children": [] }))
        .collect();
    let mut roots = Vec::new();
    for (i, parent) in hierarchy.iter().enumerate() {
        if *parent >= 0 {
            nodes[*parent as usize]["children"].as_array_mut().unwrap().push(i.into());
        } else {
            roots.push(i);
        }
    }
    for node in &mut nodes {
        if node["children"].as_array().is_some_and(Vec::is_empty) {
            node.as_object_mut().unwrap().remove("children");
        }
    }
    let skin_joints: Vec<usize> = (0..bone_names.len()).collect();
    let ibm_bytes: Vec<u8> = inverse_binds.iter().flat_map(|m| f32s(m)).collect();
    let ibm_view = view(&mut buffer, &mut views, &ibm_bytes, None);
    let ibm_accessor = accessor(&mut accessors, ibm_view, 5126, inverse_binds.len(), "MAT4", None);
    let mut mesh_nodes = Vec::new();
    for (i, _) in primitives.iter().enumerate() {
        nodes.push(serde_json::json!({"name": format!("mesh{i}"), "mesh": i, "skin": 0}));
        mesh_nodes.push(nodes.len() - 1);
    }
    let mut scene_nodes = roots;
    scene_nodes.extend(mesh_nodes);
    let json = serde_json::json!({
        "asset": {"version": "2.0", "generator": "reskate-backporter cosmetic-export"},
        "scene": 0, "scenes": [{"nodes": scene_nodes}],
        "nodes": nodes, "meshes": primitives, "skins": [{"joints": skin_joints, "inverseBindMatrices": ibm_accessor}],
        "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": buffer.len()}],
    });
    let mut json_bytes = serde_json::to_vec(&json)?;
    while json_bytes.len() % 4 != 0 { json_bytes.push(b' '); }
    while buffer.len() % 4 != 0 { buffer.push(0); }
    let mut glb = Vec::new();
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&((12 + 8 + json_bytes.len() + 8 + buffer.len()) as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(buffer.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"BIN\0");
    glb.extend_from_slice(&buffer);
    fs::create_dir_all(out_dir)?;
    fs::write(out_dir.join(format!("{stem}.glb")), &glb)?;

    // 6. Textures named by the shader block of the exported sections.
    let textures_dir = out_dir.join(format!("{stem}.textures"));
    fs::create_dir_all(&textures_dir)?;
    let ebx_by_guid = src.ebx_index(&entry.toc, &entry.bundle)?;
    let listing = src.listing(&entry.toc)?;
    let depot_entry = listing
        .entries()
        .find(|e| e.bundle == entry.bundle && e.kind == Kind::Res && e.resource_type == Some(depot::RTYPE));
    let mut exported = BTreeSet::new();
    if let Some(de) = depot_entry {
        let res = src.resource(&de.toc, &de.bundle, de.resource_id.ok_or("depot has no rid")?)?;
        let d = depot::read(&res.bytes, &res.meta)?;
        let _ = writeln!(report, "depot {} : {} entries", res.name, d.entries.len());
        let decoder = TextureDecoder::default();
        for key in &keys {
            let Some((_, block_index)) = d.entries.iter().find(|(k, _)| k == key) else {
                let _ = writeln!(report, "  key {key:#018x}: no depot entry");
                continue;
            };
            let block = &d.blocks[*block_index];
            let _ = writeln!(report, "  key {key:#018x}: block with {} parameters", depot::params(&block.data)?.len());
            for p in depot::params(&block.data)? {
                let Some(t) = p.texture_ref(&block.data) else { continue };
                let mut g = [0u8; 16];
                g.copy_from_slice(&t[17..33]);
                // The reference stores the file GUID with its first three groups byte-swapped.
                let mut guid = g;
                guid[0..4].reverse();
                guid[4..6].reverse();
                guid[6..8].reverse();
                let canon = |x: &[u8; 16]| *x;
                let found = ebx_by_guid.get(&canon(&g)).or_else(|| ebx_by_guid.get(&guid));
                let Some(tex_entry) = found else {
                    let _ = writeln!(report, "    param {:#06x}: texture {} not in this bundle", p.extra, guid_text(&g));
                    continue;
                };
                if !exported.insert(tex_entry.name.clone()) {
                    continue;
                }
                let tex_doc = ebx::read(&src.payload(tex_entry.file, tex_entry.size)?)?;
                let rid = tex_doc.instances.iter().filter_map(|i| i.object.as_ref()).find_map(|o| match o.field("Resource") {
                    Some(Value::Resource(r)) => Some(*r),
                    _ => None,
                });
                let Some(rid) = rid else {
                    let _ = writeln!(report, "    param {:#06x}: {} has no Resource", p.extra, tex_entry.name);
                    continue;
                };
                let tres = src.resource(&entry.toc, &entry.bundle, rid)?;
                let header = texture::read(&tres.bytes)?;
                let format = match header.format {
                    18 | 20 => TexFormat::Rgba8Unorm,
                    23 | 24 => TexFormat::Bgra8Unorm,
                    54..=57 => TexFormat::Bc1,
                    58 | 59 => TexFormat::Bc2,
                    60 | 61 => TexFormat::Bc3,
                    66 | 67 => TexFormat::Bc7,
                    other => {
                        let _ = writeln!(report, "    {}: format {other} not decoded", tex_entry.name);
                        continue;
                    }
                };
                // Prefer the whole chunk of the TOC's chunk table (every mip); a bundle's manifest row holds only the
                // resident tail of a streamed texture.
                let (tfile, tsize) = match bundle.toc_chunk(&src, &header.chunk)? {
                    Some(whole) => whole,
                    None => bundle.chunk(&src, &header.chunk)?,
                };
                let pixels = src.payload(tfile, tsize)?;
                let all_mips: usize = header.mip_sizes[..usize::from(header.mip_count).min(15)].iter().map(|m| *m as usize).sum();
                let first = if pixels.len() >= all_mips { 0 } else { usize::from(header.first_mip) };
                let (w, h) = (u32::from(header.width) >> first, u32::from(header.height) >> first);
                let mip_size = header.mip_sizes[first] as usize;
                let level = pixels.get(..mip_size).ok_or("texture chunk shorter than its first stored mip")?;
                let rgba = decoder.decode_rgba8(format, w.max(1), h.max(1), level)?;
                let base = tex_entry.name.rsplit('/').next().unwrap_or("texture");
                let path = textures_dir.join(format!("{base}.png"));
                let file = fs::File::create(&path)?;
                let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w.max(1), h.max(1));
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header()?.write_image_data(&rgba)?;
                let _ = writeln!(report, "    param {:#06x}: {} -> {base}.png ({w}x{h}, format {}, first mip {first})", p.extra, tex_entry.name, header.format);
            }
        }
    } else {
        let _ = writeln!(report, "no shader block depot in the mesh's bundle");
    }
    fs::write(out_dir.join("report.txt"), &report)?;
    println!("{report}");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("cosmetic-export failed: {error}");
        std::process::exit(1);
    }
}
