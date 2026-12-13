//! Session P-256 keys are independent of the HTTPS certificate. The relay sees
//! routing and sizes, never a guest private key. See src/web/seal.js for the wire format.
use crate::room::{self, LIMIT, PART};
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use p256::{PublicKey, SecretKey, ecdh::diffie_hellman, elliptic_curve::sec1::ToEncodedPoint};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

pub const TAG: u64 = 16;
pub fn wire_size(size: u64) -> u64 {
    size + TAG * size.div_ceil(PART).max(1)
}
pub fn generate() -> SecretKey {
    SecretKey::random(&mut OsRng)
}
pub fn public(sk: &SecretKey) -> String {
    B64.encode(sk.public_key().to_encoded_point(false).as_bytes())
}
pub fn parse(s: &str) -> Result<PublicKey> {
    ensure!(s.len() == 88, "设备密钥无效");
    let raw = B64.decode(s)?;
    ensure!(
        raw.len() == 65 && raw[0] == 4 && B64.encode(&raw) == s,
        "设备密钥无效"
    );
    PublicKey::from_sec1_bytes(&raw).map_err(|_| anyhow!("设备密钥无效"))
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub id: String,
    pub from: String,
    pub keys: BTreeMap<String, String>,
    pub size: u64,
    pub kind: String,
    pub meta: String,
}
fn crypt(key: &[u8], nonce: &[u8], aad: &str, data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("密钥无效"))?;
    let input = Payload {
        msg: data,
        aad: aad.as_bytes(),
    };
    let iv = aes_gcm::Nonce::from_slice(nonce);
    if encrypt {
        cipher.encrypt(iv, input)
    } else {
        cipher.decrypt(iv, input)
    }
    .map_err(|_| anyhow!("加密内容未通过验证"))
}
fn wrapping_key(sk: &SecretKey, other: &str, id: &str, info: &str) -> Result<Zeroizing<[u8; 32]>> {
    let pk = parse(other)?;
    let shared = diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine());
    let mut k = Zeroizing::new([0; 32]);
    hkdf::Hkdf::<Sha256>::new(Some(id.as_bytes()), shared.raw_secret_bytes())
        .expand(info.as_bytes(), &mut *k)
        .map_err(|_| anyhow!("密钥派生失败"))?;
    Ok(k)
}
pub struct Content {
    key: Zeroizing<[u8; 32]>,
    context: String,
}
impl Content {
    // Counter 0 authenticates metadata. File chunks use counters starting at 1.
    pub fn block(&self, counter: u64, bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
        let mut iv = [0; 12];
        iv[4..].copy_from_slice(&counter.to_be_bytes());
        crypt(&*self.key, &iv, &self.context, bytes, encrypt)
    }
}
impl Envelope {
    pub fn valid(&self) -> bool {
        self.id.len() == 64
            && self.id.bytes().all(|b| b.is_ascii_hexdigit())
            && (2..=4).contains(&self.keys.len())
            && self.keys.contains_key(&self.from)
            && self
                .keys
                .values()
                .all(|v| v.len() == 80 && B64.decode(v).is_ok_and(|v| v.len() == 60))
            && B64
                .decode(&self.meta)
                .is_ok_and(|m| match self.kind.as_str() {
                    "text" => (1..=16384).contains(&self.size) && m.len() as u64 == self.size + TAG,
                    "file" => self.size <= LIMIT && (17..=976).contains(&m.len()),
                    _ => false,
                })
    }
    fn context(&self, generation: &str) -> String {
        format!(
            "LB1|{}|{}|{}|{}|{}|{}",
            generation,
            self.id,
            self.from,
            self.kind,
            self.size,
            self.keys.keys().cloned().collect::<Vec<_>>().join(",")
        )
    }
    pub fn create(
        sk: &SecretKey,
        generation: &str,
        targets: &[String],
        kind: &str,
        size: u64,
        meta: &str,
    ) -> Result<(Self, Content)> {
        let from = public(sk);
        let mut keys: BTreeMap<_, _> = targets.iter().map(|k| (k.clone(), String::new())).collect();
        ensure!(
            !targets.is_empty()
                && targets.len() <= 3
                && keys.len() == targets.len()
                && !keys.contains_key(&from),
            "请选择收件人"
        );
        keys.insert(from.clone(), String::new());
        let mut env = Self {
            id: room::secret(),
            from,
            kind: kind.to_owned(),
            size,
            keys,
            meta: String::new(),
        };
        let mut content = Content {
            key: Zeroizing::new([0; 32]),
            context: env.context(generation),
        };
        OsRng.fill_bytes(&mut *content.key);
        for (recipient, wrapped) in &mut env.keys {
            let info = format!("{}|{}", content.context, recipient);
            let kek = wrapping_key(sk, recipient, &env.id, &info)?;
            let mut iv = [0; 12];
            OsRng.fill_bytes(&mut iv);
            let encrypted = crypt(&*kek, &iv, &info, &*content.key, true)?;
            *wrapped = B64.encode([iv.as_slice(), &encrypted].concat());
        }
        env.meta = B64.encode(content.block(0, meta.as_bytes(), true)?);
        ensure!(env.valid(), "内容格式无效");
        Ok((env, content))
    }
    pub fn open(&self, sk: &SecretKey, generation: &str) -> Result<(String, Content)> {
        ensure!(self.valid(), "加密内容格式无效");
        let recipient = public(sk);
        let context = self.context(generation);
        let info = format!("{context}|{recipient}");
        let value = B64.decode(self.keys.get(&recipient).context("没有接收权限")?)?;
        let kek = wrapping_key(sk, &self.from, &self.id, &info)?;
        let raw = Zeroizing::new(crypt(&*kek, &value[..12], &info, &value[12..], false)?);
        let mut content = Content {
            key: Zeroizing::new([0; 32]),
            context,
        };
        content.key.copy_from_slice(&raw);
        let meta = String::from_utf8(content.block(0, &B64.decode(&self.meta)?, false)?)?;
        ensure!(
            if self.kind == "text" {
                !meta.trim().is_empty()
            } else {
                room::filename(&meta)
            },
            "文件名或文字无效"
        );
        Ok((meta, content))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires Node.js 20 or later"]
    fn web_crypto_interop() -> Result<()> {
        use std::{
            io::{BufRead, BufReader, Write},
            process::{Command, Stdio},
        };
        let mut child = Command::new("node")
            .arg("tests/crypto.cjs")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let peer = lines.next().context("no Web Crypto key")??;
        let sk = generate();
        let payload = "Rust → Web".as_bytes();
        let (env, content) = Envelope::create(
            &sk,
            "interop",
            &[peer],
            "file",
            payload.len() as u64,
            "跨端测试.bin",
        )?;
        let block = B64.encode(content.block(1, payload, true)?);
        writeln!(
            child.stdin.take().unwrap(),
            "{}",
            serde_json::json!({"seal":env,"block":block})
        )?;
        let response = lines.next().context("no Web Crypto reply")??;
        assert!(child.wait()?.success());
        let reply: serde_json::Value = serde_json::from_str(&response)?;
        let envelope: Envelope = serde_json::from_value(reply["seal"].clone())?;
        let (name, content) = envelope.open(&sk, "interop")?;
        assert_eq!(name, "网页回传.bin");
        assert_eq!(
            content.block(1, &B64.decode(reply["block"].as_str().unwrap())?, false)?,
            "Web → Rust".as_bytes()
        );
        Ok(())
    }

    #[test]
    fn only_addressed_keys_can_unwrap_and_authenticate() {
        let (a, b, c, d) = (generate(), generate(), generate(), generate());
        let (mut e, key) = Envelope::create(
            &a,
            "session",
            &[public(&b), public(&c)],
            "file",
            4,
            "private.bin",
        )
        .unwrap();
        let data = key.block(1, b"data", true).unwrap();
        for sk in [&a, &b, &c] {
            let (name, k) = e.open(sk, "session").unwrap();
            assert_eq!(name, "private.bin");
            assert_eq!(k.block(1, &data, false).unwrap(), b"data");
            assert!(k.block(2, &data, false).is_err());
        }
        assert!(e.open(&d, "session").is_err());
        assert!(e.open(&b, "new").is_err());
        let mut bad = data;
        bad[0] ^= 1;
        assert!(key.block(1, &bad, false).is_err());
        e.keys.insert(public(&d), e.keys[&public(&b)].clone());
        assert!(e.open(&d, "session").is_err());
        assert!(e.open(&b, "session").is_err());
    }
}
