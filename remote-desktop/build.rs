use std::{env, path::PathBuf};

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/freerdp");
    let lib = root.join("lib");
    println!("cargo:rerun-if-changed=src/freerdp.c");
    println!("cargo:rerun-if-changed=src/usb.c");
    println!("cargo:rerun-if-changed={}", root.display());
    assert!(
        root.join("include/freerdp3/freerdp/freerdp.h").exists()
            && root.join("include/urbdrc/urbdrc_main.h").exists(),
        "Run cmake -P remote-desktop/freerdp.cmake from the repository root first"
    );
    let mut cc = cc::Build::new();
    cc.include(root.join("include/freerdp3"))
        .include(root.join("include/winpr3"))
        .include(root.join("include/urbdrc"))
        .file("src/usb.c")
        .file("src/freerdp.c");
    if cc.get_compiler().is_like_msvc() {
        cc.flag("/std:c11")
            .define("FREERDP_EXPORTS", None)
            .define("WIN32_LEAN_AND_MEAN", None)
            .define("_CRT_SECURE_NO_WARNINGS", None);
    } else {
        cc.flag("-std=gnu11");
    }
    cc.compile("termian_rdp");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let channels = if os == "windows" {
        root
    } else {
        lib.join("freerdp3")
    };
    let dirs = [lib, channels];
    for dir in &dirs {
        println!("cargo:rustc-link-search=native={}", dir.display());
    }
    for name in [
        "freerdp-client3",
        "urbdrc-common",
        "remdesk-common",
        "rdpsnd-common",
        "freerdp3",
        "winpr3",
    ] {
        if dirs.iter().any(|dir| {
            dir.join(format!("lib{name}.a")).exists() || dir.join(format!("{name}.lib")).exists()
        }) {
            println!("cargo:rustc-link-lib=static={name}");
        }
    }
    match os.as_str() {
        "macos" => {
            for name in ["usb-1.0", "ssl", "crypto", "json-c"] {
                println!("cargo:rustc-link-lib=static={name}");
            }
            for framework in [
                "VideoToolbox",
                "CoreMedia",
                "CoreVideo",
                "CoreFoundation",
                "Foundation",
                "IOKit",
                "CoreAudio",
                "AudioToolbox",
                "AVFoundation",
                "ApplicationServices",
                "Carbon",
                "CoreServices",
                "Cocoa",
            ] {
                println!("cargo:rustc-link-lib=framework={framework}");
            }
            for name in ["krb5", "k5crypto", "com_err", "z"] {
                println!("cargo:rustc-link-lib={name}");
            }
        }
        "windows" => {
            for name in ["libssl", "libcrypto", "libzs", "json-c", "libusb-1.0"] {
                println!("cargo:rustc-link-lib=static={name}");
            }
            for name in [
                "ws2_32", "wtsapi32", "userenv", "winmm", "setupapi", "ole32", "oleaut32",
                "secur32", "advapi32", "bcrypt", "crypt32", "ncrypt", "iphlpapi", "winhttp",
                "shlwapi", "shell32", "dnsapi", "user32", "gdi32", "winscard", "ntdll", "version",
                "uuid", "dwmapi", "comdlg32", "imm32", "cfgmgr32",
            ] {
                println!("cargo:rustc-link-lib={name}");
            }
        }
        _ => {
            for name in [
                "usb-1.0", "ssl", "crypto", "z", "json-c", "krb5", "k5crypto", "com_err", "asound",
                "icuuc", "m", "dl", "pthread",
            ] {
                println!("cargo:rustc-link-lib={name}");
            }
        }
    }
}
