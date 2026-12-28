//! Gives the example and the real recording test the manifest of a Windows 10 program, as the app
//! has it: Media Foundation writes and reads files differently for programs without one.

fn main() {
    println!("cargo:rerun-if-changed=examples/app.manifest");
    let folder = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        for kind in ["examples", "tests"] {
            println!("cargo:rustc-link-arg-{kind}=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-{kind}=/MANIFESTINPUT:{folder}/examples/app.manifest");
        }
    }
}
