//! Same as `reskate-backporter catalog-export`; see `src/catalog.rs` for options.
#![allow(dead_code)]

#[path = "../main.rs"]
mod backporter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    backporter::run_catalog_export(std::env::args_os().skip(1).collect())
}
