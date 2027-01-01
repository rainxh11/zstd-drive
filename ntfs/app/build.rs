fn main() {
    // Packaged control commands never use a caller-controlled path to load kernel code.
    let source = std::path::Path::new("../filter/target/release/ZdFilter.signed.sys");
    println!("cargo:rerun-if-changed={}", source.display());
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("ZdFilter.sys");
    if source.is_file() {
        std::fs::copy(source, out).expect("Embed signed ZdFilter");
    } else {
        std::fs::write(out, []).unwrap();
    }

    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=../../ui-design-system/tray/ZstdDrive-tray.ico");
    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
