//! Builds the table of tools into the app: the one that `MILLRYTE_TABLE` names, or the one in this repository.
//! `scripts/bundle-mac.sh` names one with the versions of the tools that it bundles.

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-env-changed=MILLRYTE_TABLE");
    let table = std::env::var_os("MILLRYTE_TABLE")
        .map_or_else(|| "resources/millryte.json".into(), PathBuf::from);
    println!("cargo::rerun-if-changed={}", table.display());
    let to = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("table.json");
    // Written anew, so that it does not take over the time of the file.
    let text = std::fs::read(&table).unwrap_or_else(|e| panic!("{}: {e}", table.display()));
    std::fs::write(to, text).unwrap();
}
