use std::{env, error::Error, fs, path::Path};

use frostbite_formats::{
    cas,
    fbmod::{self, Fbmod},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 2 {
        return Err("Usage: cargo run --bin compare-fbmods -- <first.fbmod> <second.fbmod>".into());
    }
    let first_path = Path::new(&args[0]);
    let second_path = Path::new(&args[1]);
    let first_bytes = fs::read(first_path)?;
    let second_bytes = fs::read(second_path)?;

    println!("First:  {} ({} bytes)", first_path.display(), first_bytes.len());
    println!("Second: {} ({} bytes)", second_path.display(), second_bytes.len());

    let common_len = first_bytes.len().min(second_bytes.len());
    if let Some(offset) = first_bytes[..common_len]
        .iter()
        .zip(&second_bytes[..common_len])
        .position(|(a, b)| a != b)
    {
        println!("RESULT: DIFFERENT");
        println!("First differing offset: 0x{offset:X} ({offset})");
        println!("First file byte:  0x{:02X}", first_bytes[offset]);
        println!("Second file byte: 0x{:02X}", second_bytes[offset]);
        let start = offset.saturating_sub(8);
        let end = (offset + 9).min(common_len);
        println!("First context:  {}", hex(&first_bytes[start..end]));
        println!("Second context: {}", hex(&second_bytes[start..end]));
    } else if first_bytes.len() != second_bytes.len() {
        println!("RESULT: DIFFERENT");
        println!("The first {common_len} bytes match, but the files have different lengths.");
        println!("Length difference: {} bytes", first_bytes.len().abs_diff(second_bytes.len()));
    } else {
        println!("RESULT: IDENTICAL");
        println!("Every byte matches.");
        return Ok(());
    }

    match (fbmod::read(&first_bytes), fbmod::read(&second_bytes)) {
        (Ok(first), Ok(second)) => report_structural_differences(&first, &second),
        (a, b) => {
            println!("\nStructural analysis unavailable:");
            if let Err(error) = a { println!("  First FBMOD: {error}"); }
            if let Err(error) = b { println!("  Second FBMOD: {error}"); }
        }
    }
    Ok(())
}

fn report_structural_differences(first: &Fbmod, second: &Fbmod) {
    println!("\nParsed FBMOD differences:");
    let mut differences = 0usize;

    macro_rules! compare_header {
        ($field:ident) => {
            if first.$field != second.$field {
                differences += 1;
                println!("  Header {} differs: {:?} != {:?}", stringify!($field), first.$field, second.$field);
            }
        };
    }

    compare_header!(version);
    compare_header!(profile);
    compare_header!(game_version);
    compare_header!(title);
    compare_header!(author);
    compare_header!(category);
    compare_header!(mod_version);
    compare_header!(description);
    compare_header!(link);

    if first.entries.len() != second.entries.len() {
        differences += 1;
        println!("  Entry count differs: {} != {}", first.entries.len(), second.entries.len());
    }

    for index in 0..first.entries.len().max(second.entries.len()) {
        match (first.entries.get(index), second.entries.get(index)) {
            (Some(a), Some(b)) => {
                let mut fields = Vec::new();
                if a.name != b.name { fields.push(format!("name: {:?} != {:?}", a.name, b.name)); }
                if a.kind() != b.kind() { fields.push(format!("kind: {:?} != {:?}", a.kind(), b.kind())); }
                if a.stored != b.stored { fields.push(format!("stored: {:?} != {:?}", a.stored, b.stored)); }
                if a.bundles != b.bundles { fields.push(format!("bundles: {:?} != {:?}", a.bundles, b.bundles)); }
                if a.body != b.body { fields.push(format!("body: {:?} != {:?}", a.body, b.body)); }
                if !fields.is_empty() {
                    differences += fields.len();
                    println!("  Entry [{index}] {:?}:", a.name);
                    for field in fields { println!("    {field}"); }
                    if a.kind() == b.kind() && matches!(a.body, frostbite_formats::fbmod::Body::Chunk(_)) {
                        println!(
                            "    Entry bundle hashes (modify): first={:?}, second={:?}",
                            a.bundles.iter().map(|value| format!("0x{value:08X}")).collect::<Vec<_>>(),
                            b.bundles.iter().map(|value| format!("0x{value:08X}")).collect::<Vec<_>>(),
                        );
                        if let (
                            frostbite_formats::fbmod::Body::Chunk(first_chunk),
                            frostbite_formats::fbmod::Body::Chunk(second_chunk),
                        ) = (&a.body, &b.body) {
                            println!(
                                "    Chunk added-bundle hashes: first={:?}, second={:?}",
                                first_chunk.added_bundles.iter().map(|value| format!("0x{value:08X}")).collect::<Vec<_>>(),
                                second_chunk.added_bundles.iter().map(|value| format!("0x{value:08X}")).collect::<Vec<_>>(),
                            );
                        }
                    }
                }
            }
            (Some(a), None) => {
                differences += 1;
                println!("  Entry [{index}] only in first: {:?}", a.name);
            }
            (None, Some(b)) => {
                differences += 1;
                println!("  Entry [{index}] only in second: {:?}", b.name);
            }
            (None, None) => {}
        }
    }

    if first.payloads.len() != second.payloads.len() {
        differences += 1;
        println!("  Payload count differs: {} != {}", first.payloads.len(), second.payloads.len());
    }
    for index in 0..first.payloads.len().max(second.payloads.len()) {
        match (first.payloads.get(index), second.payloads.get(index)) {
            (Some(a), Some(b)) if a != b => {
                differences += 1;
                let common = a.len().min(b.len());
                let first_diff = a[..common].iter().zip(&b[..common]).position(|(x, y)| x != y);
                println!(
                    "  Payload [{index}] differs: {} vs {} encoded bytes; first payload offset: {}",
                    a.len(), b.len(),
                    first_diff.map_or_else(
                        || format!("length boundary at {common}"),
                        |at| format!("0x{at:X} ({at})"),
                    )
                );
                println!("    First CAS blocks:  {}", cas_summary(a));
                println!("    Second CAS blocks: {}", cas_summary(b));
            }
            (Some(a), None) => {
                differences += 1;
                println!("  Payload [{index}] only in first ({} bytes)", a.len());
            }
            (None, Some(b)) => {
                differences += 1;
                println!("  Payload [{index}] only in second ({} bytes)", b.len());
            }
            _ => {}
        }
    }

    if differences == 0 {
        println!("  Parsed fields and encoded payloads are identical; the difference is in FBMOD framing/layout.");
    } else {
        println!("  {differences} parsed field/payload difference(s) found.");
    }
}

fn cas_summary(bytes: &[u8]) -> String {
    match cas::blocks(bytes) {
        Ok(blocks) => blocks.iter()
            .map(|block| format!(
                "codec={:#04X}, decoded={}, stored={}",
                block.kind, block.decoded_size, block.payload.len()
            ))
            .collect::<Vec<_>>()
            .join("; "),
        Err(error) => format!("invalid CAS ({error})"),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" ")
}

fn main() {
    if let Err(error) = run() {
        eprintln!("FBMOD comparison failed: {error}");
        std::process::exit(1);
    }
}
