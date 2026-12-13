use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=mac/Enclave.swift");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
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
