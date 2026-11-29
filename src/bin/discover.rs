#![allow(dead_code)]

#[path = "../main.rs"]
mod backporter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    backporter::run_discovery(std::env::args_os().skip(1).collect())
}
