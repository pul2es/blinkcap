//! Puts the public key of the updates into the program. Without a key updating is off.

use std::{env, fs, path::Path};

fn main() {
    // The folder and not the file: cargo would build again every time for a file that is missing.
    println!("cargo:rerun-if-changed=keys");
    println!("cargo:rerun-if-changed=build.rs");
    let key = fs::read_to_string("keys/update.pub").unwrap_or_default();
    let key = key.trim();
    // A damaged key would otherwise be noticed only by users whose updates never come.
    assert!(
        key.is_empty()
            || key
                .lines()
                .last()
                .is_some_and(|line| line.starts_with("RW")),
        "keys/update.pub is not a public key of minisign"
    );
    let out = env::var_os("OUT_DIR").expect("cargo sets it");
    fs::write(Path::new(&out).join("update.pub"), key).expect("the key is written");
}
