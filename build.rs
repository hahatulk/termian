use std::{env, fmt::Write, fs, path::PathBuf, process::Command};

fn xcrun(args: &[&str]) -> String {
    let output = Command::new("xcrun")
        .args(args)
        .output()
        .expect("run xcrun");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("xcrun output")
        .trim()
        .into()
}

fn write_ui_format() {
    let path = "assets/app/languages.tsv";
    println!("cargo:rerun-if-changed={path}");
    let catalog = fs::read_to_string(path).expect("read language catalog");
    let mut output = String::from("#[macro_export]\nmacro_rules! ui_format {\n");
    for line in catalog.lines() {
        let columns: Vec<_> = line.split('\t').collect();
        let [english, _, german, spanish, french, chinese] = columns.as_slice() else {
            panic!("expected six languages in: {line}");
        };
        if !english.contains('{') {
            continue;
        }
        writeln!(output, "({english:?}, $russian:literal $(, $($args:tt)*)?) => {{{{").unwrap();
        output.push_str("use $crate::language::Language;\nmatch $crate::language::current() {\n");
        for (locale, template) in [
            ("English", format!("{english:?}")),
            ("Russian", "$russian".into()),
            ("German", format!("{german:?}")),
            ("Spanish", format!("{spanish:?}")),
            ("French", format!("{french:?}")),
            ("SimplifiedChinese", format!("{chinese:?}")),
        ] {
            writeln!(output, "Language::{locale} => format!({template} $(, $($args)*)?),").unwrap();
        }
        output.push_str("}\n}};\n");
    }
    output.push_str("}\n");
    let path = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("ui_format.rs");
    fs::write(path, output).expect("write localized formats");
}

fn android_desktop() {
    println!("cargo:rerun-if-env-changed=TERMIAN_ANDROID_RDP");
    let root = PathBuf::from(env::var_os("TERMIAN_ANDROID_RDP").expect("Run scripts/build-android.sh"));
    let source = "remote-desktop/src/freerdp.c";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut cc = cc::Build::new();
    cc.include(root.join("include/freerdp3"))
        .include(root.join("include/winpr3"))
        .flag("-std=gnu11")
        .file(source)
        .compile("termian_rdp");
    println!("cargo:rustc-link-search=native={}", root.join("lib").display());
    println!("cargo:rustc-link-search=native={}", root.display());
    for name in ["freerdp-client3", "remdesk-common", "rdpsnd-common", "freerdp3", "winpr3", "ssl", "crypto", "json-c"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    for name in ["OpenSLES", "android", "log", "z", "m", "dl"] {
        println!("cargo:rustc-link-lib={name}");
    }
    let runtime = cc.get_compiler().to_command().arg("--print-libgcc-file-name")
        .output().expect("Find NDK compiler runtime");
    assert!(runtime.status.success());
    println!("cargo:rustc-link-arg={}", String::from_utf8(runtime.stdout).unwrap().trim());
    println!("cargo:rustc-link-arg=-Wl,--no-undefined");
}

fn main() {
    write_ui_format();
    println!("cargo:rustc-check-cfg=cfg(termian_embedded_desktop)");
    println!("cargo:rerun-if-env-changed=TERMIAN_REMOTE_DESKTOP_EXE");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if let Some(path) = env::var_os("TERMIAN_REMOTE_DESKTOP_EXE") {
            let path = PathBuf::from(path).canonicalize().expect("Remote Desktop executable");
            println!("cargo:rerun-if-changed={}", path.display());
            println!("cargo:rustc-env=TERMIAN_REMOTE_DESKTOP_EXE={}", path.display());
            println!("cargo:rustc-cfg=termian_embedded_desktop");
        }
    }
    println!("cargo:rerun-if-changed=src/store/macos.swift");
    println!("cargo:rerun-if-changed=src/vpn/system/Client.swift");
    println!("cargo:rerun-if-changed=src/vpn/system/Helper.m");
    println!("cargo:rerun-if-changed=src/vpn/system/Provider.swift");
    println!("cargo:rerun-if-changed=src/vpn/system/Bridge.h");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => {
            let assets =
                PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
                    .join("assets/app");
            println!("cargo:rerun-if-changed=assets/app/icon.ico");
            println!("cargo:rerun-if-changed=assets/app/termian.rc");
            embed_resource::compile_for(
                "assets/app/termian.rc",
                ["termian-native"],
                embed_resource::ParamsIncludeDirs([assets]),
            )
            .manifest_required()
            .expect("compile Termian Windows icon");
            return;
        }
        Ok("android") => return android_desktop(),
        Ok("macos") => {}
        _ => return,
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"]);
    let swiftc = PathBuf::from(xcrun(&["--sdk", "macosx", "--find", "swiftc"]));
    let swift_libraries = swiftc
        .parent()
        .expect("Swift bin directory")
        .join("../lib/swift/macosx");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("CARGO_CFG_TARGET_ARCH");
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let version = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into());
    let status = Command::new("xcrun")
        .args([
            "--sdk", "macosx", "clang", "-target", &format!("{arch}-apple-macosx{version}"),
            "-Os", "-fobjc-arc", "-framework", "Foundation", "-framework", "Security",
            "-framework", "SystemConfiguration", "src/vpn/system/Helper.m", "-o",
        ])
        .arg(out.join("termian-vpn-helper"))
        .status()
        .expect("run clang");
    assert!(status.success(), "Termian VPN helper failed to compile");
    let compile = |module: &str, library: &str, sources: &[&str]| {
        let status = Command::new(&swiftc)
            .args([
                "-parse-as-library",
                "-O",
                "-emit-library",
                "-static",
                "-target",
                &format!("{arch}-apple-macosx{version}"),
                "-sdk",
                &sdk,
                "-module-name",
                module,
            ])
            .args(sources)
            .arg("-o")
            .arg(out.join(library))
            .status()
            .expect("run swiftc");
        assert!(status.success(), "{module} failed to compile");
    };
    compile(
        "TermianVault",
        "libtermian_vault.a",
        &["src/store/macos.swift", "src/vpn/system/Client.swift"],
    );
    if env::var_os("CARGO_FEATURE_MACOS_VPN_PROVIDER").is_some() {
        compile(
            "TermianVPN",
            "libtermian_provider.a",
            &["-import-objc-header", "src/vpn/system/Bridge.h", "src/vpn/system/Provider.swift"],
        );
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!(
        "cargo:rustc-link-search=native={}",
        swift_libraries.display()
    );
    println!("cargo:rustc-link-lib=static=termian_vault");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
