//! Read v1's per-user storage in place. Never fall back to an unencrypted file.
use anyhow::{Context, Result, ensure};
use std::path::PathBuf;
use zeroize::Zeroizing;

pub fn directory() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = PathBuf::from(std::env::var_os("HOME").context("找不到用户目录")?)
        .join("Library/Application Support");
    #[cfg(windows)]
    let base = windows_home("USERPROFILE")?;
    Ok(base.join(IDENTITY_DIR))
}

#[cfg(target_os = "macos")]
pub const IDENTITY_DIR: &str = "LanBridge/identity";
#[cfg(windows)]
pub const IDENTITY_DIR: &str = ".lanbridge/identity";

#[cfg(windows)]
fn windows_home(name: &str) -> Result<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("找不到当前用户的证书目录")
}

// Read the old, possibly redirected AppData only if no stable identity exists.
pub fn legacy_directory(test: bool) -> Result<Option<PathBuf>> {
    #[cfg(windows)]
    {
        let base = if test {
            std::env::temp_dir()
        } else {
            windows_home("LOCALAPPDATA")?
        };
        Ok(Some(base.join("LanBridge/identity")))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = test;
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
mod apple {
    use super::*;
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce, Tag, aead::AeadInPlace};
    use rand::RngCore;
    use std::ptr::{null, null_mut};
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainFindGenericPassword(
            search: *const (),
            sl: u32,
            s: *const u8,
            al: u32,
            a: *const u8,
            n: *mut u32,
            data: *mut *mut u8,
            item: *mut (),
        ) -> i32;
        fn SecKeychainItemFreeContent(attr: *mut (), data: *mut u8) -> i32;
    }
    fn legacy_key() -> Result<Zeroizing<[u8; 32]>> {
        let service = b"local.lanbridge.desktop";
        let account = b"LAN signer protection v1";
        let mut data = null_mut();
        let mut len = 0;
        let mut key = Zeroizing::new([0; 32]);
        // Security owns the returned bytes until SecKeychainItemFreeContent.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                null(),
                service.len() as _,
                service.as_ptr(),
                account.len() as _,
                account.as_ptr(),
                &mut len,
                &mut data,
                null_mut(),
            )
        };
        ensure!(
            status == 0,
            "无法读取原登录钥匙串（{status}），已保留原证书"
        );
        let valid = len == 32 && !data.is_null();
        unsafe {
            if valid {
                key.copy_from_slice(std::slice::from_raw_parts(data, 32));
            }
            SecKeychainItemFreeContent(null_mut(), data);
        }
        ensure!(valid, "钥匙串密钥格式异常");
        Ok(key)
    }
    use sha2::{Digest, Sha256};
    use std::{io::Write, path::Path};
    type Key = Zeroizing<[u8; 32]>;
    const MAX_HANDLE: usize = 4096;
    const HEADER: &[u8] = b"LBSE\x01";
    const WRAPPED_LEN: usize = 12 + 16 + 32;
    pub const CURRENT: &str = "host-authority-v3.bin";

    unsafe extern "C" {
        fn lanbridge_derive_key(
            handle: *mut u8,
            length: *mut i32,
            capacity: i32,
            output: *mut u8,
            interactive: i32,
        ) -> i32;
    }

    // An empty handle enrolls a new key. Existing handles must never be regenerated.
    fn derive(handle: &mut Vec<u8>) -> Result<Key> {
        ensure!(handle.len() <= MAX_HANDLE, "授权文件过长");
        let mut length = handle.len() as i32;
        handle.resize(MAX_HANDLE, 0);
        let mut output = Zeroizing::new([0; 32]);
        // Both buffers live throughout the synchronous Swift call. The bridge checks
        // capacity before writing a handle and returns exactly 32 bytes on success.
        let status = unsafe {
            lanbridge_derive_key(
                handle.as_mut_ptr(),
                &mut length,
                MAX_HANDLE as i32,
                output.as_mut_ptr(),
                1,
            )
        };
        ensure!(status != 1, "此 Mac 的安全隔区不可用，无法解锁证书");
        ensure!(status != 2, "无法加载本机授权数据，已保留证书");
        ensure!(
            status == 0,
            "未能解锁证书，请重试触控 ID 或使用 Mac 登录密码"
        );
        ensure!(
            (66..=MAX_HANDLE).contains(&(length as usize)),
            "授权数据长度异常"
        );
        handle.truncate(length as usize);
        Ok(output)
    }

    fn seal(key: &Key, data: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let mut sealed = vec![0; 28];
        rand::rngs::OsRng.fill_bytes(&mut sealed[..12]);
        let mut bytes = Zeroizing::new(data.to_vec());
        let tag = Aes256Gcm::new((&**key).into())
            .encrypt_in_place_detached(Nonce::from_slice(&sealed[..12]), aad, &mut bytes)
            .map_err(|_| anyhow::anyhow!("无法加密证书"))?;
        sealed[12..].copy_from_slice(&tag);
        sealed.extend_from_slice(&bytes);
        Ok(sealed)
    }
    fn unseal(key: &Key, data: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        ensure!(data.len() > 28, "证书存储不完整");
        let mut bytes = Zeroizing::new(data[28..].to_vec());
        Aes256Gcm::new((&**key).into())
            .decrypt_in_place_detached(
                Nonce::from_slice(&data[..12]),
                aad,
                &mut bytes,
                Tag::from_slice(&data[12..28]),
            )
            .map_err(|_| anyhow::anyhow!("证书或授权数据解密失败，未修改文件"))?;
        Ok(bytes)
    }

    // Store only a device-bound opaque handle and an authenticated, encrypted key.
    // Bind it to the exact encrypted authority so copied/mixed files fail closed.
    fn wrap(
        key: &Key,
        digest: &[u8; 32],
        auth: impl FnOnce(&mut Vec<u8>) -> Result<Key>,
    ) -> Result<Vec<u8>> {
        let mut handle = Vec::new();
        let wrapping = auth(&mut handle)?;
        let mut record = HEADER.to_vec();
        record.extend(handle);
        record.extend(seal(&wrapping, key.as_ref(), digest)?);
        Ok(record)
    }

    fn unwrap_key(
        record: &[u8],
        digest: &[u8; 32],
        auth: impl FnOnce(&mut Vec<u8>) -> Result<Key>,
    ) -> Result<Key> {
        let bytes = record.strip_prefix(HEADER).context("授权数据版本异常")?;
        ensure!(
            (66 + WRAPPED_LEN..=MAX_HANDLE + WRAPPED_LEN).contains(&bytes.len()),
            "授权数据不完整"
        );
        let (handle, sealed) = bytes.split_at(bytes.len() - WRAPPED_LEN);
        let wrapping = auth(&mut handle.to_vec())?;
        let mut key = Zeroizing::new([0; 32]);
        key.copy_from_slice(&unseal(&wrapping, sealed, digest)?);
        Ok(key)
    }

    #[derive(Default)]
    pub struct Session {
        cached: Option<([u8; 32], Key)>,
    }

    impl Session {
        pub fn clear(&mut self) {
            self.cached = None;
        }

        pub fn open<T>(
            &mut self,
            path: &Path,
            data: &[u8],
            validate: impl FnOnce(&[u8]) -> Result<T>,
        ) -> Result<T> {
            self.open_with(path, data, validate, legacy_key, derive)
        }

        fn open_with<T>(
            &mut self,
            path: &Path,
            data: &[u8],
            validate: impl FnOnce(&[u8]) -> Result<T>,
            legacy: impl FnOnce() -> Result<Key>,
            auth: impl FnOnce(&mut Vec<u8>) -> Result<Key>,
        ) -> Result<T> {
            let digest = Sha256::digest(data).into();
            if path.file_name().is_some_and(|name| name == CURRENT) {
                let body = data.strip_prefix(HEADER).context("证书文件版本异常")?;
                let size = u16::from_le_bytes(body.get(..2).context("证书文件不完整")?.try_into()?)
                    as usize;
                ensure!(
                    (66..=MAX_HANDLE).contains(&size) && body.len() > 2 + size + 28,
                    "证书文件长度异常"
                );
                let (handle, sealed) = body[2..].split_at(size);
                if let Some((id, key)) = &self.cached
                    && *id == digest
                {
                    return validate(&unseal(key, sealed, HEADER)?);
                }
                self.clear();
                let key = auth(&mut handle.to_vec())?;
                let result = validate(&unseal(&key, sealed, HEADER)?)?;
                self.cached = Some((digest, key));
                return Ok(result);
            }
            if let Some((id, key)) = &self.cached
                && *id == digest
            {
                return validate(&unseal(key, data, &[])?);
            }
            self.clear();
            let file = path.with_extension("touchid");
            match std::fs::symlink_metadata(&file) {
                Ok(meta) => {
                    ensure!(
                        meta.is_file()
                            && meta.len() <= (HEADER.len() + MAX_HANDLE + WRAPPED_LEN) as u64,
                        "授权文件异常"
                    );
                    let key = unwrap_key(&std::fs::read(file)?, &digest, auth)?;
                    let result = validate(&unseal(&key, data, &[])?)?;
                    self.cached = Some((digest, key));
                    Ok(result)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let key = legacy()?;
                    let result = validate(&unseal(&key, data, &[])?)?;
                    let record = wrap(&key, &digest, auth)?;
                    let mut tmp =
                        tempfile::NamedTempFile::new_in(file.parent().context("没有证书目录")?)?;
                    tmp.write_all(&record)?;
                    tmp.as_file().sync_all()?;
                    tmp.persist_noclobber(file)?;
                    self.cached = Some((digest, key));
                    Ok(result)
                }
                Err(e) => Err(e.into()),
            }
        }

        pub fn protect(&mut self, data: &[u8]) -> Result<Vec<u8>> {
            self.protect_with(data, derive)
        }

        fn protect_with(
            &mut self,
            data: &[u8],
            auth: impl FnOnce(&mut Vec<u8>) -> Result<Key>,
        ) -> Result<Vec<u8>> {
            let mut handle = Vec::new();
            let key = auth(&mut handle)?;
            let mut record = HEADER.to_vec();
            record.extend((handle.len() as u16).to_le_bytes());
            record.extend(handle);
            record.extend(seal(&key, data, HEADER)?);
            self.cached = Some((Sha256::digest(&record).into(), key));
            Ok(record)
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        fn check(data: &[u8]) -> Result<()> {
            ensure!(data == b"test authority", "wrong plaintext");
            Ok(())
        }
        fn no_legacy() -> Result<Key> {
            panic!("unexpected legacy access")
        }
        fn no_auth(_: &mut Vec<u8>) -> Result<Key> {
            panic!("unexpected prompt")
        }

        fn simulate(handle: &mut Vec<u8>) -> Result<Key> {
            if handle.is_empty() {
                handle.resize(80, 7);
            }
            ensure!(handle == &[7; 80], "bad handle");
            Ok(Zeroizing::new([9; 32]))
        }

        #[test]
        fn legacy_authorization_is_reused_until_clear() -> Result<()> {
            round_trip(simulate)
        }

        #[test]
        fn migration_and_unlock_fail_closed() -> Result<()> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("host-authority-v2.bin");
            let prompt = path.with_extension("touchid");
            let mut session = Session::default();
            let legacy = || Ok(Zeroizing::new([5; 32]));
            let deny = |_: &mut Vec<u8>| anyhow::bail!("cancelled");
            let sealed = seal(&legacy()?, b"test authority", &[])?;
            let mut bad = sealed.clone();
            bad[12] ^= 1;
            assert!(
                session
                    .open_with(&path, &bad, check, legacy, no_auth)
                    .is_err()
            );
            assert!(
                session
                    .open_with(
                        &path,
                        &sealed,
                        |_| -> Result<()> { anyhow::bail!("invalid") },
                        legacy,
                        no_auth
                    )
                    .is_err()
            );
            assert!(
                session
                    .open_with(&path, &sealed, check, legacy, deny)
                    .is_err()
            );
            assert!(session.cached.is_none() && !prompt.try_exists()?);
            session.open_with(&path, &sealed, check, legacy, simulate)?;
            session.clear();
            let original = std::fs::read(&prompt)?;
            assert!(
                session
                    .open_with(&path, &sealed, check, no_legacy, deny)
                    .is_err()
            );
            assert!(
                session
                    .open_with(&path, &bad, check, no_legacy, simulate)
                    .is_err()
            );
            assert!(session.cached.is_none() && std::fs::read(&prompt)? == original);
            std::fs::write(&prompt, b"broken")?;
            assert!(
                session
                    .open_with(&path, &sealed, check, no_legacy, no_auth)
                    .is_err()
            );
            assert!(session.cached.is_none());
            Ok(())
        }

        #[test]
        fn new_authority_never_needs_legacy_keychain() -> Result<()> {
            let path = Path::new(CURRENT);
            let mut session = Session::default();
            let mut file = session.protect_with(b"test authority", simulate)?;
            session.open_with(path, &file, check, no_legacy, no_auth)?;
            session.clear();
            session.open_with(path, &file, check, no_legacy, simulate)?;
            *file.last_mut().unwrap() ^= 1;
            assert!(
                session
                    .open_with(path, &file, check, no_legacy, simulate)
                    .is_err()
            );
            assert!(session.cached.is_none());
            assert!(
                session
                    .open_with(path, &file[..6], check, no_legacy, no_auth)
                    .is_err()
            );
            Ok(())
        }

        fn round_trip(auth: fn(&mut Vec<u8>) -> Result<Key>) -> Result<()> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("host-authority-v1.bin");
            let original = Zeroizing::new(rand::random::<[u8; 32]>());
            let sealed = seal(&original, b"test authority", &[])?;
            std::fs::write(&path, &sealed)?;
            let mut session = Session::default();
            session.open_with(&path, &sealed, check, || Ok(original.clone()), auth)?;
            ensure!(std::fs::read(&path)? == sealed, "changed original");
            let record = std::fs::read(path.with_extension("touchid"))?;
            assert!(
                !record
                    .windows(32)
                    .any(|window| window == original.as_slice())
            );
            session.open_with(&path, &sealed, check, no_legacy, no_auth)?;
            session.clear();
            assert!(session.cached.is_none());
            let mut reopened = Session::default();
            reopened.open_with(&path, &sealed, check, no_legacy, auth)?;
            reopened.open_with(&path, &sealed, check, no_legacy, no_auth)?;
            Ok(())
        }
        #[test]
        #[ignore = "Requires two interactive macOS approvals with a disposable identity"]
        fn enclave_round_trip() -> Result<()> {
            round_trip(derive)
        }

        #[test]
        #[ignore = "Requires local Secure Enclave hardware"]
        fn enclave_denies_silent_use() {
            let mut handle = vec![0; MAX_HANDLE];
            let mut length = 0;
            let mut output = Zeroizing::new([0u8; 32]);
            for _ in 0..2 {
                let status = unsafe {
                    lanbridge_derive_key(
                        handle.as_mut_ptr(),
                        &mut length,
                        MAX_HANDLE as i32,
                        output.as_mut_ptr(),
                        0,
                    )
                };
                assert!(length > 65);
                assert_eq!(status, 3);
                assert!(output.iter().all(|b| *b == 0));
            }
        }
    }
}
#[cfg(target_os = "macos")]
pub use apple::{CURRENT, Session};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    fn dpapi(data: &[u8], seal: bool) -> Result<Zeroizing<Vec<u8>>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len().try_into()?,
            pbData: data.as_ptr().cast_mut(),
        };
        let mut out = CRYPT_INTEGER_BLOB::default();
        // Current user, no optional entropy, matching v1 ProtectedData.
        let ok = unsafe {
            if seal {
                CryptProtectData(
                    &input,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            }
        };
        ensure!(
            ok != 0 && !out.pbData.is_null(),
            "当前 Windows 用户无法访问证书"
        );
        unsafe {
            use zeroize::Zeroize;
            let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let copy = Zeroizing::new(bytes.to_vec());
            bytes.zeroize();
            LocalFree(out.pbData.cast());
            Ok(copy)
        }
    }
    pub fn open(data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        dpapi(data, false)
    }
    pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
        Ok(dpapi(data, true)?.to_vec())
    }
}
#[cfg(windows)]
pub const CURRENT: &str = "host-authority-v2.bin";
#[cfg(windows)]
#[derive(Default)]
pub struct Session {}
#[cfg(windows)]
impl Session {
    pub fn clear(&mut self) {}
    pub fn open<T>(
        &mut self,
        _: &std::path::Path,
        data: &[u8],
        validate: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<T> {
        validate(&windows::open(data)?)
    }
    pub fn protect(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        windows::protect(data)
    }
}
