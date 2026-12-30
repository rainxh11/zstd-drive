#[path = "src/kit.rs"]
mod kit;
use std::{env, fs, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=ZDRIVE_DRIVER_KIT");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut image = Vec::new();
    let mut id = String::new();
    if let Some(dir) = env::var_os("ZDRIVE_DRIVER_KIT") {
        let dir = PathBuf::from(dir)
            .canonicalize()
            .expect("driver kit directory");
        for file in [
            "driver.sha256",
            "winfsp.sxs",
            "winfsp-x64.dll",
            "zstddrive.sys",
        ] {
            println!("cargo:rerun-if-changed={}", dir.join(file).display());
        }
        image = fs::read(dir.join("zstddrive.sys")).unwrap();
        let hash = kit::digest(&image);
        assert_eq!(hash, fs::read_to_string(dir.join("driver.sha256")).unwrap());
        id = format!("0ZDrive{}", &hash[..16]);
        assert_eq!(id, fs::read_to_string(dir.join("winfsp.sxs")).unwrap());
        let dll = fs::read(dir.join("winfsp-x64.dll")).unwrap();
        assert_eq!(kit::digest(&dll), kit::DLL);
    }
    println!("cargo:rustc-env=ZDRIVE_INSTANCE={id}");
    println!("cargo:rustc-env=ZDRIVE_IMAGE_HASH={}", kit::digest(&image));
    fs::write(out.join("driver.sys"), image).unwrap();
}
