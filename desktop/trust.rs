//! Device trust is separate from discovery. Ports and temporary TLS leaves rotate.
use crate::{
    identity::{Identity, digest},
    known::Book,
    lan::Peer,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use rcgen::SigningKey;
use std::{collections::BTreeMap, fs, net::Ipv4Addr, path::PathBuf};
use tokio_rustls::rustls::pki_types::{CertificateDer, UnixTime};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Proof {
    root: String,
    leaf: String,
    signature: String,
}

// The host supplies a fresh random token for each pending request. Never send
// the token itself in the proof. Bind both roots and the guest's ECDH key.
fn transcript(host: &str, guest: &str, token: &str, key: &str) -> Vec<u8> {
    format!(
        "LanBridge desktop proof v1\n{host}\n{guest}\n{}\n{key}",
        digest(token.as_bytes())
    )
    .into_bytes()
}
impl Proof {
    pub fn sign(id: &Identity, host: &str, token: &str, key: &str) -> Result<Self> {
        let message = transcript(host, &digest(&id.root), token, key);
        Ok(Self {
            root: B64.encode(&id.root),
            leaf: B64.encode(&id.leaf),
            signature: B64.encode(id.signer.sign(&message)?),
        })
    }
    pub fn verify(&self, host: &str, token: &str, key: &str) -> Result<String> {
        let root = B64.decode(&self.root)?;
        let (rest, parsed) =
            x509_parser::parse_x509_certificate(&root).map_err(|_| anyhow::anyhow!("无效证书"))?;
        ensure!(
            rest.is_empty() && parsed.is_ca() && parsed.validity().is_valid(),
            "电脑证书无效或已过期"
        );
        let guest = digest(&root);
        let ca = CertificateDer::from(root);
        let anchor = webpki::anchor_from_trusted_cert(&ca)?;
        let leaf = CertificateDer::from(B64.decode(&self.leaf)?);
        let cert = webpki::EndEntityCert::try_from(&leaf)?;
        // The issuing root, not a self-reported address, identifies the client.
        cert.verify_for_usage(
            webpki::ALL_VERIFICATION_ALGS,
            &[anchor],
            &[],
            UnixTime::now(),
            webpki::KeyUsage::server_auth(),
            None,
            None,
        )?;
        cert.verify_signature(
            webpki::ring::ECDSA_P384_SHA384,
            &transcript(host, &guest, token, key),
            &B64.decode(&self.signature)?,
        )?;
        Ok(guest)
    }
}

type Pins = BTreeMap<Ipv4Addr, String>;
#[derive(Clone, PartialEq, Eq)]
pub struct Check {
    ip: Ipv4Addr,
    pub fingerprint: String,
    pub previous: Option<String>,
}
impl Check {
    pub fn known(&self) -> bool {
        self.previous.as_ref() == Some(&self.fingerprint)
    }
    pub fn changed(&self) -> bool {
        self.previous.is_some() && !self.known()
    }
    pub fn short(&self) -> &str {
        &self.fingerprint[..12]
    }
}

pub enum Store {
    Memory(Pins),
    Disk(PathBuf),
    Unavailable,
}
impl Store {
    pub fn new(test: bool) -> Self {
        if test {
            return Self::Memory(Pins::new());
        }
        match crate::vault::directory()
            .ok()
            .and_then(|p| p.parent().map(|p| p.join("trusted-computers.json")))
        {
            Some(p) => Self::Disk(p),
            None => Self::Unavailable,
        }
    }
    fn read(&self) -> Result<Pins> {
        match self {
            Self::Memory(pins) => Ok(pins.clone()),
            Self::Unavailable => anyhow::bail!("无法访问电脑证书记录"),
            Self::Disk(file) => {
                let bytes = match fs::read(file) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Pins::new()),
                    res => res?,
                };
                let pins: Pins = serde_json::from_slice(&bytes)?;
                ensure!(
                    pins.values().all(|s| s.len() == 64
                        && s.bytes()
                            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())),
                    "电脑证书记录损坏"
                );
                Ok(pins)
            }
        }
    }
    pub fn peer(&self, peer: &Peer) -> Result<Check> {
        let std::net::IpAddr::V4(ip) = peer.addr.ip() else {
            anyhow::bail!("需要 IPv4")
        };
        self.check(ip, peer.fingerprint())
    }
    pub fn check(&self, ip: Ipv4Addr, fingerprint: String) -> Result<Check> {
        Ok(Check {
            ip,
            fingerprint,
            previous: self.read()?.remove(&ip),
        })
    }
    pub fn commit(&mut self, checked: &Check) -> Result<()> {
        // Serialize concurrent app instances as well as tabs. Never overwrite
        // a different pin that was saved while the confirmation was open.
        let _lock = if let Self::Disk(path) = self {
            fs::create_dir_all(path.parent().context("缺少证书目录")?)?;
            let mut options = fs::File::options();
            #[cfg(target_os = "macos")]
            std::os::unix::fs::OpenOptionsExt::custom_flags(
                &mut options,
                libc::O_EXLOCK | libc::O_NONBLOCK,
            );
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
            let file = options
                .create(true)
                .truncate(false)
                .write(true)
                .open(path.with_extension("lock"))?;
            Some(file)
        } else {
            None
        };
        let mut pins = self.read()?;
        let previous = pins.get(&checked.ip);
        if previous == Some(&checked.fingerprint) {
            return Ok(());
        }
        ensure!(
            previous == checked.previous.as_ref(),
            "证书记录已更新，请重新验证"
        );
        pins.insert(checked.ip, checked.fingerprint.clone());
        match self {
            Self::Disk(path) => Book::write(path, &pins)?,
            Self::Memory(data) => *data = pins,
            Self::Unavailable => anyhow::bail!("无法保存电脑证书记录"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistence_rotation_and_stale_confirmation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("pins.json");
        let ip = "192.168.1.3".parse()?;
        let mut store = Store::Disk(path.clone());
        let first = store.check(ip, digest(b"host"))?;
        assert!(!first.known() && !first.changed());
        store.commit(&first)?;
        let mut reopened = Store::Disk(path.clone());
        assert!(reopened.check(ip, digest(b"host"))?.known());
        let other = reopened.check(ip, digest(b"other"))?;
        assert!(other.changed());
        assert!(store.check(ip, digest(b"host"))?.known());
        let stale = store.check(ip, digest(b"stale"))?;
        reopened.commit(&other)?;
        assert!(store.commit(&stale).is_err());
        assert!(store.check(ip, digest(b"other"))?.known());
        fs::write(path, b"broken")?;
        assert!(store.check(ip, digest(b"host")).is_err());
        Ok(())
    }
}
