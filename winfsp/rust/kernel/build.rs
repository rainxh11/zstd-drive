use std::{env, path::PathBuf};

fn main() {
    assert_eq!(
        env::var("TARGET").unwrap(),
        "x86_64-pc-windows-msvc",
        "the kernel ABI is x64 MSVC"
    );
    println!("cargo:rerun-if-env-changed=WINFSP_WDK");
    println!("cargo:rerun-if-env-changed=LIBCLANG_PATH");
    println!("cargo:rerun-if-changed=build.rs");
    let root = env::var_os("WINFSP_WDK")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/winfsp-lab/wdk")
        });
    let include = root.join("c/Include/10.0.26100.0");
    assert!(
        include.join("km/ntifs.h").exists(),
        "set WINFSP_WDK to extracted Microsoft.Windows.WDK.x64 10.0.26100.6584"
    );
    let mut builder=bindgen::Builder::default()
        .header_contents("wdk.h", "#include <ntifs.h>\n#include <mountdev.h>\n#include <ntddstor.h>\n#include <wdmsec.h>\n")
        .clang_args(["--target=x86_64-pc-windows-msvc","-x","c","-fms-extensions","-fms-compatibility",
            "-D_AMD64_","-DAMD64","-D_WIN64","-D_WIN32_WINNT=0x0A00","-DNTDDI_VERSION=0x0A00000C",
            "-D_WIN32","-DUNICODE","-D_UNICODE","-DNDEBUG","-DWINNT=1","-Wno-everything"])
        .use_core().generate_comments(false).derive_debug(false)
        .layout_tests(true).generate_inline_functions(false)
        .allowlist_type("SECURITY_DESCRIPTOR|IRP|IO_STACK_LOCATION|DRIVER_OBJECT|DEVICE_OBJECT|FILE_OBJECT|MDL|VPB|FAST_IO_DISPATCH|CACHE_MANAGER_CALLBACKS|FSRTL_ADVANCED_FCB_HEADER|FSRTL_COMMON_FCB_HEADER|FILE_LOCK|IO_CSQ|IO_CSQ_IRP_CONTEXT|SECTION_OBJECT_POINTERS|CC_FILE_SIZES|UNICODE_STRING|IO_STATUS_BLOCK|ERESOURCE|FAST_MUTEX|KAPC_STATE|KEVENT|KQUEUE|KTIMER|KDPC|KSPIN_LOCK|WORK_QUEUE_ITEM|FILE_SYSTEM_CONTROL|MOUNTDEV_.*|FILE_.*_INFORMATION|FSRTL_.*_SILO_.*")
        .allowlist_function("(Io|Iof|Ke|Kf|Cc|Mm|FsRtl|Ex|Ps|Ob|Obf|Se|Wdmlib|Rtl|Zw|ProbeFor)[A-Z].*")
        .allowlist_var("(IRP_.*|IO_TYPE_.*|FO_.*|DO_.*|FILE_.*|FSRTL_.*|POOL_FLAG_.*|STATUS_.*|IO_.*|SL_.*|PASSIVE_LEVEL|APC_LEVEL|DISPATCH_LEVEL|MmSystemRangeStart|FsRtlLegalAnsiCharacterArray)")
        .opaque_type("_KTHREAD|_ETHREAD|_EPROCESS|_KPROCESS|_CONTEXT|_KTRAP_FRAME")
        .blocklist_function("__.*")
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));
    for folder in ["km", "km/crt", "shared"] {
        builder = builder.clang_arg(format!("-I{}", include.join(folder).display()));
    }
    builder
        .generate()
        .expect("parse WDK declarations")
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("wdk.rs"))
        .unwrap();
}
