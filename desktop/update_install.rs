//! Only the desktop action can install an update. Never interpret archive paths
//! as destinations, run scripts from the archive, or overwrite user data.
use crate::update::MAX_ZIP;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};
use zip::ZipArchive;

type Archive = ZipArchive<Cursor<Vec<u8>>>;

#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
    Manual(&'static str),
}

struct Installed {
    current: PathBuf,
    previous: PathBuf,
}

static PENDING: Mutex<Option<Installed>> = Mutex::new(None);

fn verified(path: &Path, digest: &[u8; 32]) -> Result<Archive> {
    // Recheck exactly the bytes we parse, even if the download was replaced
    // between the completion of the background check and user confirmation.
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_ZIP + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_ZIP, "更新包过大");
    ensure!(Sha256::digest(&bytes)[..] == digest[..], "更新包校验失败");
    Ok(ZipArchive::new(Cursor::new(bytes))?)
}

fn extract(zip: &mut Archive, dir: &Path, name: &str) -> Result<PathBuf> {
    // tar.exe may include a leading ./ on Windows.
    let index = zip
        .index_for_name(name)
        .or_else(|| zip.index_for_name(&format!("./{name}")))
        .context("更新包缺少程序文件")?;
    let entry = zip.by_index(index)?;
    let size = entry.size();
    ensure!(
        entry.is_file() && (1..=MAX_ZIP).contains(&size),
        "无效的程序文件"
    );
    let path = dir.join(name);
    fs::create_dir_all(path.parent().context("无效安装目录")?)?;
    let mut file = fs::File::create_new(&path)?;
    ensure!(
        io::copy(&mut entry.take(size + 1), &mut file)? == size,
        "程序文件长度异常"
    );
    file.sync_all()?;
    Ok(path)
}

#[cfg(target_os = "macos")]
fn destination(exe: &Path) -> Result<PathBuf> {
    ensure!(
        exe.ends_with("LanBridge.app/Contents/MacOS/LanBridge")
            && !exe
                .components()
                .any(|part| part.as_os_str() == "AppTranslocation"),
        "请将 LanBridge.app 移到可写目录后再更新"
    );
    Ok(exe.ancestors().nth(3).unwrap().to_path_buf())
}

#[cfg(windows)]
fn destination(exe: &Path) -> Result<PathBuf> {
    ensure!(
        exe.ends_with("LanBridge.exe"),
        "请使用原名 LanBridge.exe 更新"
    );
    Ok(exe.to_path_buf())
}

#[cfg(target_os = "macos")]
fn stage(zip: &mut Archive, dir: &Path, version: &str) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let app = dir.join("LanBridge.app");
    let exe = extract(zip, dir, "LanBridge.app/Contents/MacOS/LanBridge")?;
    let mut header = [0; 8];
    fs::File::open(&exe)?.read_exact(&mut header)?;
    ensure!(
        &header == b"\xcf\xfa\xed\xfe\x0c\0\0\x01",
        "需要 macOS arm64 程序"
    );
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
    let plist = extract(zip, dir, "LanBridge.app/Contents/Info.plist")?;
    extract(
        zip,
        dir,
        "LanBridge.app/Contents/_CodeSignature/CodeResources",
    )?;
    extract(zip, dir, "LanBridge.app/Contents/Resources/LanBridge.icns")?;
    // An ad-hoc signature checks bundle consistency, not publisher identity.
    ensure!(
        Command::new("/usr/bin/codesign")
            .args([
                "--verify",
                "--strict",
                "--deep",
                "-R=identifier \"local.lanbridge.desktop\""
            ])
            .arg(&app)
            .output()?
            .status
            .success(),
        "近传应用签名校验失败"
    );
    for (key, value) in [
        ("CFBundleShortVersionString", version),
        ("CFBundleExecutable", "LanBridge"),
    ] {
        let result = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(&plist)
            .output()?;
        ensure!(
            result.status.success() && std::str::from_utf8(&result.stdout)?.trim() == value,
            "近传应用版本或入口不匹配"
        );
    }
    Ok(app)
}

#[cfg(any(windows, test))]
fn stage_windows(zip: &mut Archive, dir: &Path) -> Result<PathBuf> {
    use std::io::{Seek, SeekFrom};
    let exe = extract(zip, dir, "LanBridge.exe")?;
    let mut file = fs::File::open(&exe)?;
    let mut header = [0; 64];
    file.read_exact(&mut header)?;
    let offset = u32::from_le_bytes(header[60..64].try_into().unwrap());
    file.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut pe = [0; 6];
    file.read_exact(&mut pe)?;
    ensure!(
        &header[..2] == b"MZ" && &pe == b"PE\0\0\x64\x86",
        "需要 Windows x64 程序"
    );
    Ok(exe)
}

#[cfg(target_os = "macos")]
fn replace(current: &Path, staged: &Path) -> Result<PathBuf> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(current.as_os_str().as_bytes())?;
    let b = CString::new(staged.as_os_str().as_bytes())?;
    // SAFETY: both paths are live, NUL-terminated strings on the same volume.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(staged.to_path_buf())
}

#[cfg(windows)]
fn replace(current: &Path, staged: &Path) -> Result<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    // The running EXE can be renamed but not overwritten. Never replace any
    // file that appeared at the destination during the short rename interval.
    fn move_file(from: &Path, to: &Path) -> io::Result<()> {
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (a, b) = (wide(from), wide(to));
        // SAFETY: both NUL-terminated UTF-16 buffers remain live for this call.
        if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    let old = staged.with_extension("previous.exe");
    move_file(current, &old)?;
    if let Err(error) = move_file(staged, current) {
        move_file(&old, current).context("请从备份目录恢复旧版程序")?;
        return Err(error.into());
    }
    Ok(old)
}

pub fn install(archive: &Path, version: &str, digest: &[u8; 32]) -> Result<(), Error> {
    use Error::{Invalid, Manual};
    let mut pending = PENDING.lock().map_err(|_| Invalid("请重启近传后重试。"))?;
    if pending.is_some() {
        return Err(Invalid("正在安装，请等待近传重启。"));
    }
    let running = semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo SemVer");
    if !semver::Version::parse(version).is_ok_and(|next| next > running) {
        return Err(Invalid("版本号无效或不是更新版本，已停止安装。"));
    }
    let mut zip = verified(archive, digest)
        .map_err(|_| Invalid("安装包损坏或 SHA-256 校验失败，已停止安装。"))?;
    let mut builder = tempfile::Builder::new();
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    // Also verify the packaged app before offering a manual update when the
    // original is read-only, renamed, translocated, or a development build.
    builder.prefix(concat!("LanBridge-backup-", env!("CARGO_PKG_VERSION"), "-"));
    let target = env::current_exe()
        .ok()
        .and_then(|exe| destination(&exe).ok())
        .filter(|path| !path.is_symlink())
        .and_then(|path| Some((builder.tempdir_in(path.parent()?).ok()?, path)));
    let (dir, current) = match target {
        Some((dir, path)) => (dir, Some(path)),
        None => (
            builder
                .tempdir()
                .map_err(|_| Invalid("无法创建临时目录，请检查磁盘空间和权限。"))?,
            None,
        ),
    };
    #[cfg(target_os = "macos")]
    let staged = stage(&mut zip, dir.path(), version)
        .map_err(|_| Invalid("无法验证 Mac 应用的签名、版本或架构，已停止安装。"))?;
    #[cfg(windows)]
    let staged = stage_windows(&mut zip, dir.path())
        .map_err(|_| Invalid("无法验证 Windows x64 程序文件，已停止安装。"))?;
    let current = current.ok_or(Manual("此位置无法自动替换近传，请另存 ZIP 手动更新。"))?;
    // Do not let a temporary-directory destructor delete the old version,
    // including after a failed or interrupted rollback.
    let _backup = dir.keep();
    let previous = replace(&current, &staged)
        .map_err(|_| Manual("无法替换程序，请另存 ZIP，退出近传后手动更新。"))?;
    *pending = Some(Installed { current, previous });
    Ok(())
}

fn launch(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    ensure!(
        Command::new("/usr/bin/open")
            .arg("-n")
            .arg(path)
            .status()?
            .success(),
        "无法打开应用"
    );
    #[cfg(windows)]
    Command::new(path).spawn()?;
    Ok(())
}

// Called after the desktop and its server/runtime have shut down.
pub fn finish_restart() -> Result<()> {
    let Some(Installed { current, previous }) = PENDING.lock().unwrap().take() else {
        return Ok(());
    };
    restart(&current, &previous, launch)
}

fn restart(
    current: &Path,
    previous: &Path,
    mut launch: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    if let Err(error) = launch(current) {
        replace(current, previous)?;
        launch(current)?;
        return Err(error.context("启动失败，已恢复原版"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn invalid_packages_are_not_offered_for_manual_install() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let broken = temp.path().join("update.zip");
        fs::write(&broken, b"invalid zip")?;
        let digest = Sha256::digest(fs::read(&broken)?).into();
        for version in ["0.1.0", env!("CARGO_PKG_VERSION"), "bad", "999.0.0"] {
            assert!(matches!(
                install(&broken, version, &digest),
                Err(Error::Invalid(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn only_extracts_regular_requested_files_from_verified_bytes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let archive = temp.path().join("update.zip");
        let mut writer = ZipWriter::new(fs::File::create(&archive)?);
        let options = SimpleFileOptions::default();
        writer.start_file("../unrelated", options)?;
        writer.write_all(b"other")?;
        writer.start_file("./LanBridge.exe", options)?;
        writer.write_all(b"invalid executable")?;
        writer.add_symlink("link", "../unrelated", options)?;
        drop(writer.finish()?);
        let digest = Sha256::digest(fs::read(&archive)?).into();
        let mut zip = verified(&archive, &digest)?;
        let stage = temp.path().join("stage");
        assert!(extract(&mut zip, &stage, "link").is_err());
        assert!(stage_windows(&mut zip, &stage).is_err());
        assert_eq!(
            fs::read(stage.join("LanBridge.exe"))?,
            b"invalid executable"
        );
        assert!(!temp.path().join("unrelated").exists());
        fs::write(&archive, b"modified")?;
        assert!(verified(&archive, &digest).is_err());
        Ok(())
    }

    #[test]
    fn launch_failure_restores_previous_executable_and_keeps_siblings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let current = dir.path().join("app");
        let staged = dir.path().join("upgrade");
        let unrelated = dir.path().join("user-data");
        fs::write(&current, b"old")?;
        fs::write(&staged, b"new")?;
        fs::write(&unrelated, b"untouched")?;
        let previous = replace(&current, &staged)?;
        assert_eq!(fs::read(&previous)?, b"old");
        let mut attempts = vec![];
        let result = restart(&current, &previous, |path| {
            attempts.push(fs::read(path)?);
            ensure!(attempts.len() > 1, "simulated launch failure");
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(attempts, [b"new", b"old"]);
        assert_eq!(fs::read(current)?, b"old");
        assert_eq!(fs::read(unrelated)?, b"untouched");
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn rejects_development_or_translocated_paths() {
        assert!(destination(Path::new("/tmp/target/release/LanBridge")).is_err());
        assert!(
            destination(Path::new(
                "/AppTranslocation/LanBridge.app/Contents/MacOS/LanBridge"
            ))
            .is_err()
        );
        assert_eq!(
            destination(Path::new(
                "/Example Dir/LanBridge.app/Contents/MacOS/LanBridge"
            ))
            .unwrap(),
            Path::new("/Example Dir/LanBridge.app")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "set LANBRIDGE_PACKAGE_VERSION to a pair of local ZIPs"]
    fn check_packaged_binaries_without_launching_them() -> Result<()> {
        let version = env::var("LANBRIDGE_PACKAGE_VERSION")?;
        let temp = tempfile::tempdir()?;
        for platform in ["macOS-arm64", "Windows-x64"] {
            let path = PathBuf::from(format!("LanBridge-{platform}-{version}.zip"));
            let digest = Sha256::digest(fs::read(&path)?).into();
            let mut zip = verified(&path, &digest)?;
            if platform == "macOS-arm64" {
                let app = stage(&mut zip, temp.path(), &version)?;
                let old = temp.path().join("old.app");
                fs::create_dir(&old)?;
                let previous = replace(&old, &app)?;
                assert!(old.join("Contents/MacOS/LanBridge").is_file());
                assert_eq!(fs::read_dir(previous)?.count(), 0);
                assert!(stage(&mut zip, &temp.path().join("wrong"), "0.0.0").is_err());
            } else {
                stage_windows(&mut zip, temp.path())?;
            }
        }
        Ok(())
    }
}
