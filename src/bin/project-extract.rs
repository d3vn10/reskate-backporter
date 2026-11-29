//! Writes every EBX/RES payload of an FBPROJECT to a folder (`<kind>_<name with / as __>.ebx|.res|.meta`), so they can be
//! inspected with `ebx-dump <file>` or compared with another project's.
//!
//! Usage: project-extract <project.fbproject> <output dir>

use std::{env, error::Error, fs, path::Path};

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

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        return Err("Usage: project-extract <project.fbproject> <output dir>".into());
    }
    let bytes = fs::read(&args[0])?;
    let out = Path::new(&args[1]);
    fs::create_dir_all(out)?;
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
    let mut index = String::new();
    for _ in 0..count {
        let raw_kind = c.u32()?;
        let name = c.string()?;
        c.string()?;
        let res_type = c.u32()?;
        let rid = c.u64()?;
        let meta_len = c.u64()? as usize;
        let meta = c.take(meta_len)?.to_vec();
        c.take(32)?;
        c.take(24)?;
        let bundles = c.strings()?;
        c.strings()?;
        c.strings()?;
        c.take(1)?;
        let size = c.u64()? as usize;
        let data = c.take(size)?;
        let kind = raw_kind & 0xff;
        let file = format!("{kind}_{}", name.replace(['/', char::from(92u8)], "__"));
        match kind {
            1 => fs::write(out.join(format!("{file}.ebx")), data)?,
            2 => {
                fs::write(out.join(format!("{file}.res")), data)?;
                fs::write(out.join(format!("{file}.meta")), &meta)?;
            }
            _ => {}
        }
        index.push_str(&format!(
            "kind {kind} {} type {res_type:#x} rid {rid:#x} {size} bytes bundles {:?}\n",
            name, bundles.iter().map(|b| b.rsplit('/').next().unwrap_or(b).to_owned()).collect::<Vec<_>>()
        ));
    }
    fs::write(out.join("index.txt"), index)?;
    println!("wrote {count} assets to {}", out.display());
    Ok(())
}
