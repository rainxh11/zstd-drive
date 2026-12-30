fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-arg-bin=zd-windows=/DELAYLOAD:winfsp-x64.dll");
    }
}
