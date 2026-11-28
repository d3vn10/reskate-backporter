use std::{env, error::Error, fs, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 2 {
        return Err("Usage: cargo run --bin compare-fbmods -- <first.fbmod> <second.fbmod>".into());
    }
    let first_path = Path::new(&args[0]);
    let second_path = Path::new(&args[1]);
    let first = fs::read(first_path)?;
    let second = fs::read(second_path)?;

    println!("First:  {} ({} bytes)", first_path.display(), first.len());
    println!("Second: {} ({} bytes)", second_path.display(), second.len());

    let common_len = first.len().min(second.len());
    if let Some(offset) = first[..common_len].iter().zip(&second[..common_len]).position(|(a, b)| a != b) {
        println!("RESULT: DIFFERENT");
        println!("First differing offset: 0x{offset:X} ({offset})");
        println!("First file byte:  0x{:02X}", first[offset]);
        println!("Second file byte: 0x{:02X}", second[offset]);
        let start = offset.saturating_sub(8);
        let end = (offset + 9).min(common_len);
        println!("First context:  {}", hex(&first[start..end]));
        println!("Second context: {}", hex(&second[start..end]));
    } else if first.len() != second.len() {
        println!("RESULT: DIFFERENT");
        println!("The first {common_len} bytes match, but the files have different lengths.");
        println!("Length difference: {} bytes", first.len().abs_diff(second.len()));
    } else {
        println!("RESULT: IDENTICAL");
        println!("Every byte matches.");
    }
    Ok(())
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
