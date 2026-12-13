//! Stage the already-built desktop binary, licenses and platform resources.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

fn run(cmd: &mut Command) -> Result<()> {
    ensure!(cmd.status()?.success(), "Packaging command failed: {cmd:?}");
    Ok(())
}

fn notices(stage: &Path, target: &str) -> Result<()> {
    let meta = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            target,
            "--locked",
            "--offline",
        ])
        .output()?;
    ensure!(
        meta.status.success(),
        "Run cargo fetch --target {target} first"
    );
    let data: serde_json::Value = serde_json::from_slice(&meta.stdout)?;
    let mut file = fs::File::create(stage.join("THIRD-PARTY.txt"))?;
    for dep in data["packages"].as_array().context("metadata")? {
        if dep["source"].is_null() {
            continue;
        }
        let name = dep["name"].as_str().context("name")?;
        writeln!(
            file,
            "\n== {name} {} · {} ==\n{}",
            dep["version"], dep["license"], dep["repository"]
        )?;
        let root = Path::new(dep["manifest_path"].as_str().context("manifest")?)
            .parent()
            .context("directory")?;
        let mut files = vec![];
        for entry in fs::read_dir(root)? {
            let path = entry?.path();
            let base = path.file_name().unwrap().to_string_lossy().to_uppercase();
            if path.is_file()
                && ["LICENSE", "LICENCE", "NOTICE", "COPYING", "COPYRIGHT"]
                    .iter()
                    .any(|prefix| base.starts_with(prefix))
            {
                files.push(path)
            }
        }
        if name == "epaint_default_fonts" {
            for path in fs::read_dir(root.join("fonts"))? {
                let path = path?.path();
                if path.extension().is_some_and(|x| x == "txt") {
                    files.push(path)
                }
            }
        }
        files.sort();
        for path in files {
            writeln!(file, "{}", String::from_utf8_lossy(&fs::read(path)?))?;
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let target = args
        .next()
        .context("usage: package <target-triple> <release binary>")?;
    let binary = PathBuf::from(args.next().context("missing binary path")?);
    let work = tempfile::tempdir()?;
    let stage = work.path();
    let version = env!("CARGO_PKG_VERSION");
    let platform = match target.as_str() {
        "aarch64-apple-darwin" => {
            let app = stage.join("LanBridge.app");
            let contents = app.join("Contents");
            fs::create_dir_all(contents.join("MacOS"))?;
            fs::create_dir_all(contents.join("Resources"))?;
            fs::copy(binary, contents.join("MacOS/LanBridge"))?;
            fs::copy(
                "mac/LanBridge.icns",
                contents.join("Resources/LanBridge.icns"),
            )?;
            fs::write(
                contents.join("Info.plist"),
                include_str!("../mac/Info.plist")
                    .replace("__VERSION__", version)
                    .replace("__BUILD__", version.split('-').next().unwrap()),
            )?;
            run(Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-", "--timestamp=none"])
                .arg(&app))?;
            run(Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", "--deep"])
                .arg(&app))?;
            fs::copy("mac/使用说明.txt", stage.join("使用说明.txt"))?;
            "macOS-arm64"
        }
        "x86_64-pc-windows-gnu" | "x86_64-pc-windows-msvc" => {
            fs::copy(binary, stage.join("LanBridge.exe"))?;
            "Windows-x64"
        }
        _ => anyhow::bail!("Unsupported target"),
    };
    for file in ["README.md", "LICENSE.txt"] {
        fs::copy(file, stage.join(file))?;
    }
    notices(stage, &target)?;
    let temp = tempfile::tempdir_in(".")?;
    let name = format!("LanBridge-{platform}-{version}.zip");
    let zip = temp.path().canonicalize()?.join(&name);
    if cfg!(windows) {
        run(Command::new("tar.exe")
            .current_dir(stage)
            .args(["-a", "-c", "-f"])
            .arg(&zip)
            .arg("."))?;
    } else {
        run(Command::new("/usr/bin/zip")
            .current_dir(stage)
            .args(["-X", "-q", "-r"])
            .arg(&zip)
            .arg("."))?;
        run(Command::new("/usr/bin/unzip").arg("-tq").arg(&zip))?;
    }
    let digest = Sha256::digest(fs::read(&zip)?);
    fs::rename(&zip, &name)?;
    println!("{digest:x}  {name}");
    Ok(())
}
