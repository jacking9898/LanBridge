//! On-demand GitHub updates. Never use the LAN pairing client or its private roots.
use reqwest::{
    StatusCode, Url,
    blocking::{Client, RequestBuilder, Response},
    header::{ACCEPT, LOCATION},
    redirect::Policy,
};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    time::Duration,
};
use tempfile::{NamedTempFile, TempPath};
use tokio_rustls::rustls;
use zeroize::Zeroizing;

const API: &str = "https://api.github.com/repos/jacking9898/LanBridge/releases";
pub const PAGE: &str = "https://github.com/jacking9898/LanBridge/releases";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_METADATA: u64 = 4 << 20;
pub(crate) const MAX_ZIP: u64 = 96 << 20;

#[derive(Debug, PartialEq)]
pub enum Error {
    Access,
    Message(&'static str),
}
type Result<T> = std::result::Result<T, Error>;
const NETWORK: Error = Error::Message("连接 GitHub 失败，请检查网络后重试。");
const RATE_LIMIT: Error = Error::Message("GitHub 暂时限制了请求，请稍后重试。");
const INVALID: Error = Error::Message("GitHub 返回的版本信息不完整，无法验证更新。");
const SIZE: Error = Error::Message("安装包大小不符，已停止更新。");
const STORAGE: Error = Error::Message("无法写入临时目录，请检查磁盘空间和权限。");

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

struct Candidate {
    id: u64,
    name: String,
    size: u64,
    version: String,
    digest: [u8; 32],
}

pub struct Package {
    pub path: TempPath,
    pub name: String,
    pub version: String,
    pub digest: [u8; 32],
}

impl Package {
    // Recheck the exact bytes being exported, without overwriting an existing file.
    pub fn save(&self, folder: &std::path::Path) -> anyhow::Result<()> {
        let mut file = NamedTempFile::new_in(folder)?;
        let mut input = std::fs::File::open(&self.path)?.take(MAX_ZIP + 1);
        let mut buf = [0; 65536];
        let mut hash = Sha256::new();
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            file.write_all(&buf[..n])?;
        }
        anyhow::ensure!(hash.finalize()[..] == self.digest, "安装包校验失败");
        file.as_file().sync_all()?;
        file.persist_noclobber(folder.join(&self.name))?;
        Ok(())
    }
}

fn platform() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("macOS-arm64"),
        ("windows", "x86_64") => Ok("Windows-x64"),
        _ => Err(Error::Message("此平台暂不支持自动更新。")),
    }
}

fn select(releases: Vec<Release>, current: &Version, target: &str) -> Result<Option<Candidate>> {
    let latest = releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let v = Version::parse(r.tag_name.strip_prefix('v')?).ok()?;
            let stable = !r.prerelease && v.pre.is_empty();
            let alpha = !current.pre.is_empty()
                && v.pre
                    .strip_prefix("alpha.")
                    .is_some_and(|n| n.parse::<u32>().is_ok());
            (v.build.is_empty() && (stable || alpha) && v > *current).then_some((v, r.assets))
        })
        .max_by(|a, b| a.0.cmp(&b.0));
    let Some((version, assets)) = latest else {
        return Ok(None);
    };
    let name = format!("LanBridge-{target}-{version}.zip");
    let mut matches = assets.into_iter().filter(|a| a.name == name);
    let asset = matches.next().ok_or(Error::Message(
        "新版尚未提供当前平台的 ZIP 包，请稍后重试。",
    ))?;
    if matches.next().is_some()
        || asset.id == 0
        || asset.state != "uploaded"
        || !(1..=MAX_ZIP).contains(&asset.size)
    {
        return Err(INVALID);
    }
    let hex = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(INVALID)?;
    let mut digest = [0; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| INVALID)?;
    }
    Ok(Some(Candidate {
        id: asset.id,
        name,
        version: version.to_string(),
        size: asset.size,
        digest,
    }))
}

fn client() -> Result<Client> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // Match the existing ring provider, without setting any process-wide defaults.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = rustls::ClientConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .map_err(|_| NETWORK)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Client::builder()
        .use_preconfigured_tls(tls)
        .user_agent(concat!("LanBridge/", env!("CARGO_PKG_VERSION")))
        .redirect(Policy::none())
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|_| NETWORK)
}

// Never attach credentials to a URL from release JSON or a redirect.
fn request(client: &Client, token: &str, asset: Option<u64>) -> RequestBuilder {
    let req = match asset {
        Some(id) => client
            .get(format!("{API}/assets/{id}"))
            .header(ACCEPT, "application/octet-stream"),
        None => client
            .get(format!("{API}?per_page=100"))
            .header(ACCEPT, "application/vnd.github+json")
            .timeout(Duration::from_secs(20)),
    }
    .header("X-GitHub-Api-Version", "2022-11-28");
    if token.is_empty() {
        req
    } else {
        req.bearer_auth(token)
    }
}

fn api(req: RequestBuilder) -> Result<Response> {
    let response = req.send().map_err(|_| NETWORK)?;
    match response.status() {
        StatusCode::FORBIDDEN
            if response
                .headers()
                .get("x-ratelimit-remaining")
                .is_some_and(|v| v == "0") =>
        {
            Err(RATE_LIMIT)
        }
        StatusCode::TOO_MANY_REQUESTS => Err(RATE_LIMIT),
        StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => {
            Err(Error::Access)
        }
        _ => Ok(response),
    }
}

fn cdn(location: &str) -> Result<Url> {
    let url = Url::parse(location).map_err(|_| INVALID)?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(INVALID);
    }
    Ok(url)
}

fn download(
    mut input: impl Read,
    candidate: Candidate,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Package> {
    let mut file = NamedTempFile::with_suffix(".zip").map_err(|_| STORAGE)?;
    let mut buffer = [0u8; 65536];
    let mut sha = Sha256::new();
    let mut count = 0;
    loop {
        let n = input.read(&mut buffer).map_err(|_| NETWORK)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > candidate.size {
            return Err(SIZE);
        }
        file.write_all(&buffer[..n]).map_err(|_| STORAGE)?;
        sha.update(&buffer[..n]);
        if !progress(count, candidate.size) {
            return Err(Error::Message("已取消下载。"));
        }
    }
    if count != candidate.size {
        return Err(SIZE);
    }
    if sha.finalize()[..] != candidate.digest {
        return Err(Error::Message("安装包 SHA-256 校验失败，已丢弃文件。"));
    }
    file.as_file().sync_all().map_err(|_| STORAGE)?;
    Ok(Package {
        path: file.into_temp_path(),
        name: candidate.name,
        version: candidate.version,
        digest: candidate.digest,
    })
}

pub fn check(
    token: Zeroizing<String>,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Option<Package>> {
    let target = platform()?;
    let client = client()?;
    let response = api(request(&client, token.trim(), None))?;
    if response.status() != StatusCode::OK {
        return Err(NETWORK);
    }
    let mut metadata = Vec::new();
    response
        .take(MAX_METADATA + 1)
        .read_to_end(&mut metadata)
        .map_err(|_| NETWORK)?;
    if metadata.len() as u64 > MAX_METADATA {
        return Err(INVALID);
    }
    let releases: Vec<Release> = serde_json::from_slice(&metadata).map_err(|_| INVALID)?;
    if releases.is_empty() {
        return Err(Error::Message("GitHub 上暂未发布版本。"));
    }
    let current = Version::parse(VERSION).map_err(|_| INVALID)?;
    let Some(candidate) = select(releases, &current, target)? else {
        return Ok(None);
    };
    if !progress(0, candidate.size) {
        return Err(Error::Message("已取消下载。"));
    }
    let mut response = api(request(&client, token.trim(), Some(candidate.id)))?;
    drop(token);
    if response.status() == StatusCode::FOUND {
        let location = response
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(INVALID)?;
        response = client.get(cdn(location)?).send().map_err(|_| NETWORK)?;
    }
    if response.status() != StatusCode::OK {
        return Err(NETWORK);
    }
    if response
        .content_length()
        .is_some_and(|n| n != candidate.size)
    {
        return Err(SIZE);
    }
    download(response, candidate, progress).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::AUTHORIZATION;

    fn release(v: &str) -> Release {
        Release {
            tag_name: format!("v{v}"),
            draft: false,
            prerelease: v.contains('-'),
            assets: ["Windows-x64", "macOS-arm64"]
                .into_iter()
                .enumerate()
                .map(|(index, system)| Asset {
                    id: 1 + index as u64,
                    name: format!("LanBridge-{system}-{v}.zip"),
                    state: "uploaded".into(),
                    size: 3,
                    digest: Some(format!("sha256:{:x}", Sha256::digest(b"zip"))),
                })
                .collect(),
        }
    }

    #[test]
    fn compares_channels_numerically_and_selects_platform() {
        let alpha = Version::parse("2.0.0-alpha.9").unwrap();
        let stable = Version::parse("2.0.0").unwrap();
        let mut draft = release("4.0.0");
        draft.draft = true;
        let versions = vec![
            draft,
            release("2.0.0-alpha.10"),
            release("2.0.0-alpha.9"),
            release("2.0.0-alpha.1"),
            release("3.0.0-beta.2"),
        ];
        let win = select(versions, &alpha, "Windows-x64").unwrap().unwrap();
        assert_eq!(win.version, "2.0.0-alpha.10");
        assert_eq!(win.id, 1);
        let mac = select(
            vec![release("2.0.0-alpha.17"), release("2.0.0")],
            &alpha,
            "macOS-arm64",
        )
        .unwrap()
        .unwrap();
        assert_eq!(mac.version, "2.0.0");
        assert_eq!(mac.id, 2);
        let mut tagged = release("4.0.0");
        tagged.prerelease = true;
        assert!(
            select(
                vec![
                    tagged,
                    release("3.0.0-alpha.1"),
                    release("2.0.0"),
                    release("1.3.4"),
                    release("2.0.0+new")
                ],
                &stable,
                "macOS-arm64"
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn rejects_wrong_missing_duplicate_and_unverifiable_assets() {
        let choose = |r| select(vec![r], &Version::new(1, 0, 0), "Windows-x64");
        for value in [
            None,
            Some("sha256:123".to_owned()),
            Some(format!("sha256:{}", "gg".repeat(32))),
        ] {
            let mut r = release("2.0.0");
            r.assets[0].digest = value;
            assert!(choose(r).is_err());
        }
        let mut r = release("2.0.0");
        r.assets[0].size = MAX_ZIP + 1;
        assert!(choose(r).is_err());
        let mut r = release("2.0.0");
        r.assets.remove(0);
        assert!(choose(r).is_err());
        let mut r = release("2.0.0");
        r.assets.push(release("2.0.0").assets.remove(0));
        assert!(choose(r).is_err());
    }

    #[test]
    fn private_authorization_is_scoped_to_the_fixed_api() {
        let client = client().unwrap();
        let req = request(&client, "example", Some(42)).build().unwrap();
        assert_eq!(req.url().as_str(), format!("{API}/assets/42"));
        assert!(req.headers()[AUTHORIZATION].is_sensitive());
        assert_eq!(req.headers()[ACCEPT], "application/octet-stream");
        let anonymous = request(&client, "", None).build().unwrap();
        assert!(!anonymous.headers().contains_key(AUTHORIZATION));
        assert_eq!(anonymous.url().as_str(), format!("{API}?per_page=100"));
        let url = cdn("https://release-assets.githubusercontent.com/assets/example").unwrap();
        let redirected = client.get(url).build().unwrap();
        assert!(!redirected.headers().contains_key(AUTHORIZATION));
        for invalid in [
            "http://objects.githubusercontent.com/a",
            "https://objects.githubusercontent.com:444/a",
            "https://objects.githubusercontent.com.invalid/a",
            "https://user@objects.githubusercontent.com/a",
            "https://api.github.com/repos/other",
            "https://127.0.0.1/",
            "file:///file.zip",
        ] {
            assert!(cdn(invalid).is_err());
        }
    }

    #[test]
    fn download_and_manual_export_verify_exact_bytes() -> anyhow::Result<()> {
        let pick = || {
            select(
                vec![release("2.0.0")],
                &Version::new(1, 0, 0),
                "Windows-x64",
            )
            .unwrap()
            .unwrap()
        };
        for data in ["zi", "zipp", "bad"] {
            assert!(download(data.as_bytes(), pick(), |_, _| true).is_err());
        }
        assert!(download(&b"zip"[..], pick(), |_, _| false).is_err());
        let package = download(&b"zip"[..], pick(), |n, total| n == total).unwrap();
        let out = tempfile::tempdir()?;
        package.save(out.path())?;
        assert_eq!(std::fs::read(out.path().join(&package.name))?, b"zip");
        assert!(package.save(out.path()).is_err());
        std::fs::write(&package.path, b"bad")?;
        assert!(package.save(tempfile::tempdir()?.path()).is_err());
        let path = package.path.to_path_buf();
        drop(package);
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    #[ignore = "contacts the upstream GitHub API without credentials"]
    fn anonymous_release_check() {
        match check(Default::default(), |_, _| true) {
            Ok(_) | Err(Error::Access) => (),
            Err(error) => panic!("GitHub check failed: {error:?}"),
        }
    }
}
