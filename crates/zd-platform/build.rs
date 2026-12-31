#[path = "src/kit.rs"]
mod kit;
use std::{env, fs, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=ZDRIVE_DRIVER_KIT");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut image = Vec::new();
    let mut runtime = Vec::new();
    if let Some(dir) = env::var_os("ZDRIVE_DRIVER_KIT") {
        let dir = PathBuf::from(dir)
            .canonicalize()
            .expect("driver kit directory");
        for file in ["driver.sha256", "winfsp-x64.dll", "zstddrive.sys"] {
            println!("cargo:rerun-if-changed={}", dir.join(file).display());
        }
        image = fs::read(dir.join("zstddrive.sys")).unwrap();
        let hash = kit::digest(&image);
        assert_eq!(hash, fs::read_to_string(dir.join("driver.sha256")).unwrap());
        runtime = fs::read(dir.join("winfsp-x64.dll")).unwrap();
        assert!(!runtime.is_empty() && !image.is_empty());
    }
    println!(
        "cargo:rustc-env=ZDRIVE_RUNTIME_HASH={}",
        kit::digest(&runtime)
    );
    println!("cargo:rustc-env=ZDRIVE_IMAGE_HASH={}", kit::digest(&image));
    println!("cargo:rustc-env=ZDRIVE_BUNDLED={}", !image.is_empty());
    fs::write(out.join("driver.sys"), image).unwrap();
}
