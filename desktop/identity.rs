use crate::vault;
use anyhow::{Context, Result, ensure};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints,
};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, net::Ipv4Addr, path::Path, sync::Arc};
use time::{Duration, OffsetDateTime};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    },
};
use zeroize::Zeroizing;

pub struct Identity {
    pub root: Vec<u8>,
    pub name: String,
    pub until: String,
    pub fingerprint: String,
    pub leaf: Vec<u8>,
    pub signer: KeyPair,
    pub tls: TlsAcceptor,
}
pub fn digest(data: &[u8]) -> String {
    format!("{:X}", Sha256::digest(data))
}
fn create(test: bool) -> Result<Zeroizing<Vec<u8>>> {
    let mut params = CertificateParams::default();
    let os = if cfg!(windows) { "Windows" } else { "Mac" };
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(
        DnType::CommonName,
        format!("LanBridge {os} {:016X}", rand::random::<u64>()),
    );
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let mut permitted = vec![GeneralSubtree::DnsName("lanbridge.invalid".into())];
    let ranges: &[&str] = if test {
        &["127.0.0.0/8"]
    } else {
        &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"]
    };
    for range in ranges {
        permitted.push(GeneralSubtree::IpAddress(
            range.parse().expect("static subnet"),
        ));
    }
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: permitted,
        excluded_subtrees: vec![],
    });
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(1);
    params.not_after = now + Duration::days(1825);
    let key = KeyPair::generate()?;
    let pem = params.self_signed(&key)?.pem();
    let mut data = Zeroizing::new((pem.len() as u32).to_le_bytes().to_vec());
    data.extend_from_slice(pem.as_bytes());
    data.extend_from_slice(&Zeroizing::new(key.serialize_der()));
    Ok(data)
}

// v1 plaintext: little-endian PEM byte count, public PEM, PKCS#8 private key.
fn issue(data: &[u8], ip: Ipv4Addr) -> Result<Identity> {
    let len = u32::from_le_bytes(data.get(..4).context("证书文件不完整")?.try_into()?) as usize;
    ensure!(len > 0 && len < data.len() - 4, "证书长度异常");
    let (_, pem) = x509_parser::pem::parse_x509_pem(&data[4..4 + len])
        .map_err(|_| anyhow::anyhow!("根证书格式异常"))?;
    let root = pem.contents;
    let (_, parsed) = x509_parser::parse_x509_certificate(&root)
        .map_err(|_| anyhow::anyhow!("无法解析根证书"))?;
    let key = KeyPair::try_from(&data[4 + len..])?;
    ensure!(
        parsed.is_ca()
            && parsed.validity().is_valid()
            && parsed.public_key().subject_public_key.data.as_ref() == key.public_key_raw(),
        "证书过期或密钥不匹配"
    );
    let name = parsed
        .subject()
        .iter_common_name()
        .next()
        .context("无证书名")?
        .as_str()?
        .to_owned();
    let until = parsed.validity().not_after.to_datetime();
    let issuer = Issuer::from_ca_cert_der(&CertificateDer::from(root.as_slice()), key)?;
    // Desktop proof v1 fixes the delegated signing algorithm independently of the CA.
    let leaf_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384)?;
    let mut params = CertificateParams::new(vec![ip.to_string()])?;
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::minutes(10);
    params.not_after = (now + Duration::days(90)).min(until - Duration::minutes(1));
    ensure!(
        params.not_after > now + Duration::hours(1),
        "原证书即将过期，请先检查系统时间"
    );
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::OrganizationName, "LanBridge");
    params.use_authority_key_identifier_extension = true;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let leaf = params.signed_by(&leaf_key, &issuer)?;
    let fingerprint = digest(leaf.der());
    // Match the ring provider used by reqwest on both desktop platforms.
    #[allow(deprecated)]
    let config = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.der().clone()],
        PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into(),
    )?;
    Ok(Identity {
        root,
        name,
        until: until.date().to_string(),
        fingerprint,
        leaf: leaf.der().to_vec(),
        signer: leaf_key,
        tls: TlsAcceptor::from(Arc::new(config)),
    })
}

pub fn load(ip: Ipv4Addr, test: bool, session: &mut vault::Session) -> Result<Identity> {
    let dir = if test {
        std::env::temp_dir().join(vault::IDENTITY_DIR)
    } else {
        vault::directory()?
    };
    load_in(&dir, ip, test, session, || vault::legacy_directory(test))
}
fn load_in(
    dir: &Path,
    ip: Ipv4Addr,
    test: bool,
    session: &mut vault::Session,
    legacy: impl FnOnce() -> Result<Option<std::path::PathBuf>>,
) -> Result<Identity> {
    ensure!(
        if test {
            ip.is_loopback()
        } else {
            ip.is_private()
        },
        "不支持此网络地址"
    );
    fs::create_dir_all(dir)?;
    const V1: &str = "host-authority-v1.bin";
    const V2: &str = "host-authority-v2.bin";
    let current = if test { V2 } else { vault::CURRENT };
    // Consult redirected AppData only if there is no stable identity.
    let mut read = |directory: &Path| -> Result<Option<Identity>> {
        for file in [V1, V2]
            .into_iter()
            .chain((current != V2).then_some(current))
        {
            let path = directory.join(file);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            ensure!(meta.is_file() && meta.len() < 65536, "证书文件异常");
            let bytes = Zeroizing::new(fs::read(&path)?);
            let identity = if test && !cfg!(windows) {
                issue(&bytes, ip)?
            } else {
                session.open(&path, &bytes, |clear| issue(clear, ip))?
            };
            // Publish only ciphertext that has passed decryption and issuance.
            if directory != dir {
                persist(&dir.join(file), &bytes)?;
            }
            return Ok(Some(identity));
        }
        Ok(None)
    };
    if let Some(identity) = read(dir)? {
        return Ok(identity);
    }
    if let Some(previous) = legacy()?
        && let Some(identity) = read(&previous)?
    {
        return Ok(identity);
    }
    let data = create(test)?;
    let identity = issue(&data, ip)?;
    let sealed = if test && !cfg!(windows) {
        data
    } else {
        Zeroizing::new(session.protect(&data)?)
    };
    persist(&dir.join(current), &sealed)?;
    Ok(identity)
}

#[cfg(test)]
pub fn temporary() -> Result<Identity> {
    issue(&create(true)?, Ipv4Addr::LOCALHOST)
}

fn persist(target: &Path, sealed: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(target.parent().context("证书目录异常")?)?;
    tmp.write_all(sealed)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signing_binds_guest_host_request_and_key() -> Result<()> {
        use crate::trust::Proof;
        let ip = Ipv4Addr::LOCALHOST;
        let guest = issue(&create(true)?, ip)?;
        let host = digest(&issue(&create(true)?, ip)?.root);
        let token = crate::room::secret();
        let key = crate::seal::public(&crate::seal::generate());
        let proof = Proof::sign(&guest, &host, &token, &key)?;
        assert_eq!(proof.verify(&host, &token, &key)?, digest(&guest.root));
        assert!(proof.verify(&host, &crate::room::secret(), &key).is_err());
        assert!(proof.verify(&digest(b"other"), &token, &key).is_err());
        assert!(proof.verify(&host, &token, "other").is_err());
        Ok(())
    }
    #[test]
    fn stable_profile_keeps_verified_legacy_root() -> Result<()> {
        let root = tempfile::tempdir()?;
        let stable = root.path().join(".lanbridge/identity");
        let prior = root.path().join("LanBridge/identity");
        let read = |dir: &Path, old: Option<&Path>| {
            load_in(
                dir,
                Ipv4Addr::LOCALHOST,
                true,
                &mut vault::Session::default(),
                || Ok(old.map(Path::to_owned)),
            )
        };
        let original = read(&prior, None)?;
        let file = "host-authority-v1.bin";
        fs::rename(prior.join("host-authority-v2.bin"), prior.join(file))?;
        let bytes = fs::read(prior.join(file))?;
        fs::write(prior.join(file), b"broken")?;
        assert!(read(&stable, Some(&prior)).is_err());
        assert!(!stable.join(file).exists());
        fs::write(prior.join(file), &bytes)?;
        assert_eq!(read(&stable, Some(&prior))?.root, original.root);
        assert_eq!(fs::read(prior.join(file))?, bytes);
        assert_eq!(fs::read(stable.join(file))?, bytes);
        let other = root.path().join("alternate");
        assert_ne!(read(&other, None)?.root, original.root);
        assert_eq!(read(&stable, Some(&other))?.root, original.root);
        fs::write(stable.join(file), b"broken")?;
        assert!(read(&stable, Some(&other)).is_err());
        assert_eq!(fs::read(stable.join(file))?, b"broken");
        Ok(())
    }

    #[test]
    fn same_root_new_leaf_and_fail_closed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let read = || {
            load_in(
                dir.path(),
                Ipv4Addr::LOCALHOST,
                true,
                &mut vault::Session::default(),
                || Ok(None),
            )
        };
        let a = read()?;
        let b = read()?;
        assert_eq!(a.root, b.root);
        assert_ne!(a.fingerprint, b.fingerprint);
        let v1 = dir.path().join("host-authority-v1.bin");
        fs::write(&v1, b"broken")?;
        assert!(read().is_err());
        assert_eq!(fs::read(v1)?, b"broken");
        Ok(())
    }
}
