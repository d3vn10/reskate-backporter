use std::{env, error::Error, fs, path::Path};

use frostbite_formats::{
    cas::Cas,
    fbmod::{self, Body, ChunkInfo, Entry, Fbmod, ResInfo, Stored},
};
use primase_foundations::compress::{Compressor, oodle::{Oodle, Version}};
use primase_reskate::write::quickdrop::{bundle_hash, GAME_VERSION, PROFILE};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self { Self { bytes, at: 0 } }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(len).ok_or("FBPROJECT offset overflow")?;
        let value = self.bytes.get(self.at..end).ok_or("Truncated FBPROJECT")?;
        self.at = end;
        Ok(value)
    }

    fn u8(&mut self) -> Result<u8> { Ok(self.take(1)?[0]) }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }

    fn string(&mut self) -> Result<String> {
        let len = usize::try_from(self.u32()?)?;
        Ok(std::str::from_utf8(self.take(len)?)?.to_owned())
    }

    fn strings(&mut self) -> Result<Vec<String>> {
        let count = usize::try_from(self.u32()?)?;
        if count > 1_000_000 { return Err("Unreasonable FBPROJECT string-list count".into()); }
        (0..count).map(|_| self.string()).collect()
    }

    fn finish(self) -> Result<()> {
        if self.at != self.bytes.len() {
            return Err(format!("FBPROJECT has {} trailing bytes", self.bytes.len() - self.at).into());
        }
        Ok(())
    }
}

struct ProjectAsset {
    kind: u32,
    added: bool,
    name: String,
    user_data: String,
    res_type: u32,
    res_rid: u64,
    res_meta: Vec<u8>,
    bundles: Vec<String>,
    superbundles: Vec<String>,
    data: Vec<u8>,
    range_start: u32,
    range_end: u32,
    logical_offset: u32,
    logical_size: u32,
    h32: u32,
    first_mip: i32,
}

struct Project {
    profile: String,
    game_version: u32,
    title: String,
    author: String,
    category: String,
    mod_version: String,
    description: String,
    link: String,
    assets: Vec<ProjectAsset>,
}

fn read_project(path: &Path) -> Result<Project> {
    let bytes = fs::read(path)?;
    let mut c = Cursor::new(&bytes);
    if c.take(8)? != b"RSPROJT1" { return Err("Not a ReSkate Studio FBPROJECT file".into()); }
    let version = c.u32()?;
    if version != 2 { return Err(format!("Unsupported FBPROJECT version {version}").into()); }
    let profile = c.string()?;
    let game_version = c.u32()?;
    let title = c.string()?;
    let author = c.string()?;
    let category = c.string()?;
    let mod_version = c.string()?;
    let description = c.string()?;
    let link = c.string()?;
    c.take(40)?; // Studio project header/reserved fields.

    let count = usize::try_from(c.u32()?)?;
    if count > 1_000_000 { return Err("Unreasonable FBPROJECT asset count".into()); }
    let mut assets = Vec::with_capacity(count);

    for _ in 0..count {
        let raw_kind = c.u32()?;
        let kind = raw_kind & 0xff;
        let added = raw_kind & 0x100 != 0;
        if !(1..=3).contains(&kind) {
            return Err(format!("Unsupported FBPROJECT resource kind {kind}").into());
        }
        let name = c.string()?;
        let user_data = c.string()?;
        let res_type = c.u32()?;
        let res_rid = c.u64()?;
        let meta_len = usize::try_from(c.u64()?)?;
        let res_meta = c.take(meta_len)?.to_vec();
        let first_id: [u8; 16] = c.take(16)?.try_into()?;
        let second_id: [u8; 16] = c.take(16)?.try_into()?;
        let valid_guid_fields = match kind {
            1 => first_id != [0; 16] && second_id == [0; 16],
            2 => first_id == [0; 16] && second_id == [0; 16],
            // Studio stores the chunk GUID in the second field. Accept the
            // earlier backporter layout too, which duplicated it in both.
            3 => second_id != [0; 16]
                && (first_id == [0; 16] || first_id == second_id),
            _ => false,
        };
        if !valid_guid_fields {
            return Err(format!(
                "Invalid GUID fields for FBPROJECT asset {name} (kind={kind}, first={}, second={})",
                first_id.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(""),
                second_id.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(""),
            ).into());
        }
        let range_start = c.u32()?;
        let range_end = c.u32()?;
        let logical_offset = c.u32()?;
        let logical_size = c.u32()?;
        let h32 = c.u32()?;
        let first_mip = c.i32()?;
        let bundles = c.strings()?;
        let superbundles = c.strings()?;
        let _links = c.strings()?;
        c.u8()?; // Studio project asset flag/reserved byte.
        let data_len = usize::try_from(c.u64()?)?;
        let data = c.take(data_len)?.to_vec();

        if kind != 2 && (!res_meta.is_empty() || res_type != 0 || res_rid != 0) {
            return Err(format!("Non-RES asset {name} contains RES metadata").into());
        }
        assets.push(ProjectAsset {
            kind, added, name, user_data, res_type, res_rid, res_meta,
            bundles, superbundles, data, range_start, range_end, logical_offset,
            logical_size, h32, first_mip,
        });
    }
    c.finish()?;

    if profile != PROFILE {
        return Err(format!("Project profile is {profile:?}, expected {PROFILE:?}").into());
    }
    Ok(Project { profile, game_version, title, author, category, mod_version, description, link, assets })
}

fn project_asset_name_hash(name: &str) -> u32 {
    // ReSkate Studio's Fnv1.HashString: seed 5381, multiply by 33, XOR each UTF-8 byte.
    name.as_bytes()
        .iter()
        .fold(5381u32, |hash, byte| hash.wrapping_mul(33) ^ u32::from(*byte))
}

fn unique_bundle_names(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut unique = Vec::new();
    for name in names {
        if !unique.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&name)) {
            unique.push(name);
        }
    }
    unique
}

fn add_oodle_payload(
    output: &mut Fbmod,
    decoded: &[u8],
    oodle: &Oodle,
) -> Result<usize> {
    // ReSkate Studio uses the Frostbite CAS writer policy: independent 64 KiB
    // Kraken level-4 blocks, falling back to raw blocks when compression does
    // not make a block smaller.
    let encoded = Cas { oodle: Some(oodle) }.compress(decoded)?;
    if let Some(index) = output.payloads.iter().position(|payload| payload == &encoded) {
        return Ok(index);
    }
    output.payloads.push(encoded);
    Ok(output.payloads.len() - 1)
}

fn project_to_fbmod(project: Project, oodle: &Oodle) -> Result<Fbmod> {
    // Match Frosty/ReSkate Studio's project loader: EBX and RES assets are
    // indexed by Fnv1.HashString(Name), then a newly-created chunk inherits
    // the base bundle associations of the asset named by its H32.
    let mut h32_assets: std::collections::HashMap<u32, (String, Vec<String>)> =
        std::collections::HashMap::new();
    for asset in project.assets.iter().filter(|asset| asset.kind == 1 || asset.kind == 2) {
        h32_assets.entry(project_asset_name_hash(&asset.name))
            .or_insert_with(|| (asset.name.clone(), asset.bundles.clone()));
    }

    let mut output = Fbmod {
        version: fbmod::VERSION,
        profile: project.profile,
        game_version: if project.game_version == 0 { GAME_VERSION } else { project.game_version },
        title: project.title,
        author: project.author,
        category: project.category,
        mod_version: project.mod_version,
        description: project.description,
        link: project.link,
        entries: ["Icon", "Screenshot0", "Screenshot1", "Screenshot2", "Screenshot3"]
            .into_iter()
            .map(|name| Entry {
                name: name.to_owned(),
                stored: None,
                bundles: Vec::new(),
                body: Body::Embedded,
            })
            .collect(),
        payloads: Vec::new(),
    };

    for asset in project.assets {
        // Chunk entries have no common modify-bundle list in Studio's FBMOD.
        // Their AddedBundles come from the project's explicit chunk bundles
        // plus the H32-linked EBX/RES asset's base bundle associations.
        let bundle_hashes = if asset.kind == 3 {
            Vec::new()
        } else {
            asset.bundles.iter().map(|name| bundle_hash(name)).collect()
        };
        let chunk_added_bundle_names = if asset.kind == 3 {
            let inferred = h32_assets.get(&asset.h32).map(|(_, bundles)| bundles.clone())
                .unwrap_or_default();
            unique_bundle_names(inferred.into_iter().chain(asset.bundles.iter().cloned()))
        } else {
            Vec::new()
        };
        if asset.kind == 3 {
            match h32_assets.get(&asset.h32) {
                Some((owner, bundles)) => println!(
                    "Chunk {} H32={:#010X} resolves to {} with bundles [{}]; added bundles [{}]",
                    asset.name,
                    asset.h32,
                    owner,
                    bundles.join(", "),
                    chunk_added_bundle_names.join(", "),
                ),
                None => println!(
                    "Chunk {} H32={:#010X} has no matching EBX/RES asset in the FBPROJECT; explicit added bundles [{}]",
                    asset.name,
                    asset.h32,
                    chunk_added_bundle_names.join(", "),
                ),
            }
        }
        let payload_index = add_oodle_payload(&mut output, &asset.data, oodle)?;
        let stored = Some(Stored {
            index: payload_index,
            size: u64::try_from(asset.data.len())?,
            flags: if asset.added { 8 } else { 0 },
            handler: 0,
            user: asset.user_data,
        });
        let body = match asset.kind {
            1 => Body::Ebx,
            2 => Body::Res(ResInfo {
                res_type: asset.res_type,
                rid: asset.res_rid,
                meta: asset.res_meta,
            }),
            3 => Body::Chunk(ChunkInfo {
                range_start: asset.range_start,
                range_end: asset.range_end,
                logical_offset: asset.logical_offset,
                logical_size: asset.logical_size,
                h32: asset.h32,
                first_mip: asset.first_mip,
                added_bundles: chunk_added_bundle_names.iter().map(|name| bundle_hash(name)).collect(),
            }),
            _ => unreachable!(),
        };
        output.entries.push(Entry {
            name: asset.name,
            stored,
            bundles: bundle_hashes,
            body,
        });
    }
    Ok(output)
}

// ReSkate Studio's FBMOD writer emits this identifying byte sequence at a
// stable header location. Normalize the converter output to the Studio marker.
fn apply_studio_marker(bytes: &mut [u8]) -> Result<()> {
    const OFFSET: usize = 0x2CD;
    const CONVERTER_BYTES: [u8; 3] = [0xDD, 0x4B, 0x3E];
    const STUDIO_BYTES: [u8; 3] = [0x5D, 0x8B, 0x30];

    let marker = bytes.get_mut(OFFSET..OFFSET + STUDIO_BYTES.len())
        .ok_or("FBMOD is too short to contain the ReSkate Studio marker")?;
    if marker == STUDIO_BYTES {
        return Ok(());
    }
    if marker != CONVERTER_BYTES {
        return Err(format!(
            "Unexpected FBMOD bytes at {OFFSET:#X}: {:02X?}", marker
        ).into());
    }
    marker.copy_from_slice(&STUDIO_BYTES);
    Ok(())
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err("Usage: cargo run --bin fbproject-to-fbmod -- <input.fbproject> <output.fbmod> <oo2core_9_win64.dll>".into());
    }
    let input = Path::new(&args[0]);
    let output = Path::new(&args[1]);
    let oodle_path = Path::new(&args[2]);
    let oodle = unsafe { Oodle::load(oodle_path, Version::V9)? };
    let project = read_project(input)?;
    let asset_count = project.assets.len();
    let mod_file = project_to_fbmod(project, &oodle)?;
    let mut bytes = fbmod::write(&mod_file)?;
    let parsed = fbmod::read(&bytes)?;
    if parsed != mod_file { return Err("FBMOD read-back validation changed the generated mod".into()); }
    apply_studio_marker(&mut bytes)?;
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(output, bytes)?;
    println!("Created: {}", output.display());
    println!("Assets: {asset_count}");
    println!("Payloads: {}", mod_file.payloads.len());
    println!("Game version: {}", mod_file.game_version);
    println!("Title: {}", mod_file.title);
    println!("Author: {}", mod_file.author);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("FBPROJECT conversion failed: {error}");
        std::process::exit(1);
    }
}
