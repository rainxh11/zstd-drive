use std::{env, fs, path::PathBuf};
fn main() {
    let token = "../../ui-design-system/tokens.json";
    println!("cargo:rerun-if-changed={token}");
    let t: serde_json::Value = serde_json::from_slice(&fs::read(token).unwrap()).unwrap();
    assert_eq!(t["revision"], 1);
    assert_eq!(t["unit"], "DIP");
    assert_eq!(t["alpha"]["tint"], 0.78);
    assert_eq!(t["window"]["initial"], serde_json::json!([808, 560]));
    assert_eq!(t["window"]["minimum"], serde_json::json!([440, 440]));
    let mut constants = String::new();
    for (name, color) in t["colors"].as_object().unwrap() {
        let rgb =
            u32::from_str_radix(color.as_str().unwrap().strip_prefix('#').unwrap(), 16).unwrap();
        constants.push_str(&format!("pub const {}:u32={rgb};\n", name.to_uppercase()));
    }
    for group in ["window", "alpha", "control", "radius", "tray", "motionMs"] {
        for (name, val) in t[group].as_object().unwrap() {
            if let Some(value) = val.as_f64() {
                constants.push_str(&format!(
                    "pub const {}_{}:f32={value:?};\n",
                    group.to_uppercase(),
                    name.to_uppercase()
                ));
            }
        }
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    if env::var_os("CARGO_FEATURE_SETUP").is_some() {
        println!("cargo:rerun-if-env-changed=ZDRIVE_SETUP_ARCHIVE");
        println!("cargo:rerun-if-env-changed=ZDRIVE_SETUP_SHA256");
        let payload = out.join("payload.zip");
        if let Some(archive) = env::var_os("ZDRIVE_SETUP_ARCHIVE") {
            println!(
                "cargo:rerun-if-changed={}",
                PathBuf::from(&archive).display()
            );
            fs::copy(archive, payload).unwrap();
        } else {
            fs::write(payload, []).unwrap();
        }
    }
    fs::write(out.join("tokens.rs"), constants).unwrap();
    println!("cargo:rerun-if-changed=icons");
    let mut icons = String::from("fn icon_bytes(name:&str)->Option<&'static [u8]>{match name{\n");
    let mut files: Vec<_> = fs::read_dir("icons")
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for path in files {
        if path.extension().is_none_or(|ext| ext != "svg") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
        let svg = fs::read_to_string(&path).unwrap();
        assert!(svg.contains("stroke=\"currentColor\"") && svg.contains("viewBox=\"0 0 24 24\""));
        icons.push_str(&format!("\"{name}\"=>Some(include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"),\"/icons/{name}.svg\"))),\n"));
    }
    icons.push_str("_=>None}}");
    fs::write(out.join("icons.rs"), icons).unwrap();
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        println!("cargo:rerun-if-changed=../../ui-design-system/tray/ZstdDrive-tray.ico");
        println!("cargo:rerun-if-changed=tray.rc");
        embed_resource::compile("tray.rc", embed_resource::NONE)
            .manifest_required()
            .unwrap();
    }
}
