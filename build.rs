use std::{env, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => return windows_icon(&out),
        Ok("macos") => println!("cargo:rerun-if-changed=mac/Enclave.swift"),
        _ => return,
    }
    let sdk = Command::new("xcrun")
        .arg("--show-sdk-path")
        .output()
        .expect("macOS SDK required");
    assert!(sdk.status.success(), "Install the Xcode Command Line Tools");
    let sdk = String::from_utf8(sdk.stdout).unwrap();
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => panic!("Unsupported macOS architecture"),
    };
    let status = Command::new("xcrun")
        .args([
            "swiftc",
            "-parse-as-library",
            "-O",
            "-emit-library",
            "-static",
            "-module-name",
            "LanBridgeEnclave",
            "-target",
            &format!("{arch}-apple-macosx11.0"),
            "-sdk",
            sdk.trim(),
            "-module-cache-path",
        ])
        .arg(out.join("module-cache"))
        .args(["mac/Enclave.swift", "-o"])
        .arg(out.join("libLanBridgeEnclave.a"))
        .status()
        .expect("Swift compiler required");
    assert!(
        status.success(),
        "Could not compile the Apple CryptoKit bridge"
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        sdk.trim()
    );
    // The static Swift library also references toolchain compatibility shims.
    let swiftc = Command::new("xcrun")
        .args(["--find", "swiftc"])
        .output()
        .expect("Swift compiler required");
    assert!(swiftc.status.success(), "Cannot locate swiftc");
    let swiftc = PathBuf::from(String::from_utf8(swiftc.stdout).unwrap().trim());
    let lib = swiftc
        .ancestors()
        .nth(2)
        .expect("Swift toolchain")
        .join("lib/swift/macosx");
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=LanBridgeEnclave");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}

// Explorer and pinned shortcuts read the EXE resource before a window exists.
fn windows_icon(out: &std::path::Path) {
    println!("cargo:rerun-if-changed=src/LanBridge.ico");
    println!("cargo:rerun-if-changed=src/LanBridge.rc");
    let script = "src/LanBridge.rc";
    let resource = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rerun-if-env-changed=RC");
        let compiler = env::var_os("RC")
            .map(PathBuf::from)
            .or_else(|| {
                let sdk =
                    find_msvc_tools::find_windows_sdk(&env::var("CARGO_CFG_TARGET_ARCH").ok()?)?;
                sdk.path()
                    .map(|dir| dir.join("rc.exe"))
                    .find(|path| path.is_file())
            })
            .unwrap_or_else(|| "rc.exe".into());
        let file = out.join("LanBridge.res");
        let status = Command::new(compiler)
            .args(["/nologo", "/fo"])
            .arg(&file)
            .arg(script)
            .status()
            .expect("Install the Windows SDK resource compiler or set RC");
        assert!(
            status.success(),
            "Failed to compile the Windows icon with rc.exe"
        );
        file
    } else {
        println!("cargo:rerun-if-env-changed=WINDRES");
        let file = out.join("LanBridge.o");
        let compiler = env::var_os("WINDRES").unwrap_or_else(|| "windres".into());
        let status = Command::new(compiler)
            .args(["-F", "pe-x86-64", "-O", "coff", "-i", script, "-o"])
            .arg(&file)
            .status()
            .expect("Install MinGW windres or set WINDRES");
        assert!(
            status.success(),
            "Failed to compile the Windows icon with windres"
        );
        file
    };
    println!("cargo:rustc-link-arg-bin=LanBridge={}", resource.display());
}
