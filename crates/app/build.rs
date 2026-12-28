//! Puts the icon, the hands, the manifest and the version into the program.

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/app.ico");
    let version = env!("CARGO_PKG_VERSION");
    let numbers = format!("VERSION_NUMBERS={},0", version.replace('.', ","));
    let text = format!("VERSION_TEXT=\"{version}\"");
    embed_resource::compile("app.rc", [numbers, text])
        .manifest_required()
        .expect("the resource compiler failed");
}
