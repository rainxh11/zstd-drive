use std::{env, path::PathBuf};

fn main() {
    assert_eq!(
        env::var("TARGET").unwrap(),
        "x86_64-pc-windows-msvc",
        "the kernel ABI is x64 MSVC"
    );
    println!("cargo:rerun-if-env-changed=ZD_WDK");
    println!("cargo:rerun-if-env-changed=LIBCLANG_PATH");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ZD_ZSTD");
    if let Some(path) = env::var_os("ZD_ZSTD") {
        println!(
            "cargo:rerun-if-changed={}",
            PathBuf::from(&path).join("zd_zstd.lib").display()
        );
        println!(
            "cargo:rustc-link-search=native={}",
            PathBuf::from(path).display()
        );
        println!("cargo:rustc-link-lib=static=zd_zstd");
    }
    let root = env::var_os("ZD_WDK").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/winfsp-lab/wdk")
    });
    let include = root.join("c/Include/10.0.26100.0");
    assert!(
        include.join("km/ntifs.h").exists(),
        "set ZD_WDK to extracted Microsoft.Windows.WDK.x64 10.0.26100.6584"
    );
    let mut builder=bindgen::Builder::default()
        .header_contents("wdk.h", "#include <fltKernel.h>\n")
        .clang_args(["--target=x86_64-pc-windows-msvc","-x","c","-fms-extensions","-fms-compatibility",
            "-D_AMD64_","-DAMD64","-D_WIN64","-D_WIN32_WINNT=0x0A00","-DNTDDI_VERSION=0x0A00000C",
            "-D_WIN32","-DUNICODE","-D_UNICODE","-DNDEBUG","-DWINNT=1","-Wno-everything"])
        .use_core().generate_comments(false).derive_debug(false)
        .layout_tests(true).generate_inline_functions(false)
        .allowlist_type("FLT_REGISTRATION|FLT_OPERATION_REGISTRATION|FLT_CALLBACK_DATA|FLT_RELATED_OBJECTS|FLT_FILE_NAME_INFORMATION|FLT_TAG_DATA_BUFFER|OBJECT_ATTRIBUTES|LARGE_INTEGER")
        .allowlist_function("Flt(QueryInformationFile|SetInformationFile|AllocateContext|ReleaseContext|SetStreamHandleContext|GetStreamHandleContext|LockUserBuffer|CancelFileOpen|FsControlFile|RegisterFilter|StartFiltering|UnregisterFilter|GetFileNameInformation|ReleaseFileNameInformation|CreateCommunicationPort|BuildDefaultSecurityDescriptor|FreeSecurityDescriptor|CloseCommunicationPort|CloseClientPort|ReissueSynchronousIo|SetCallbackDataDirty)|MmMapLockedPagesSpecifyCache|RtlInitUnicodeString|PsGetCurrentProcessId|KeGetCurrentIrql|KeBugCheckEx|KeEnterCriticalRegion|KeLeaveCriticalRegion|ExAcquirePushLockExclusiveEx|ExReleasePushLockExclusiveEx|ExAllocatePool2|ExFreePoolWithTag")
        .allowlist_var("FLT_.*|IRP_MJ_.*|FILE_OPEN_REPARSE_POINT|FO_FILE_OPEN_CANCELLED|OBJ_.*|POOL_FLAG_.*|FILE_(RANDOM_ACCESS|SYNCHRONOUS_IO_.*|NO_INTERMEDIATE_BUFFERING|DELETE_ON_CLOSE|DIRECTORY_FILE|OPEN_BY_FILE_ID|DEVICE_DISK_FILE_SYSTEM)")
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
