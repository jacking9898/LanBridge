use super::{Api, checked};
use crate::{
    room,
    seal::{self, Content, Envelope},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, io::Read, rc::Rc};
use zeroize::Zeroizing;

#[derive(Default)]
pub(super) struct Session {
    pub(super) local_certificate: Option<String>,
    pub secret: Option<p256::SecretKey>,
    pub(super) generation: String,
    opened: HashMap<String, (Envelope, String, Rc<Content>)>,
}
impl Api {
    pub(super) fn unlock(&self, mut state: Value) -> Result<Value> {
        if state["waiting"] == true {
            state["localCertificate"] = json!(
                self.keys
                    .borrow()
                    .local_certificate
                    .as_deref()
                    .map(|s| &s[..12])
            );
            return Ok(state);
        }
        ensure!(
            state["seal"] == 1 && state["partSize"] == room::PART,
            "请升级主机，两端都需支持加密"
        );
        let mut session = self.keys.borrow_mut();
        if state["connected"] != true {
            *session = Session::default();
            return Ok(state);
        }
        let generation = state["generation"]
            .as_str()
            .context("共享区已关闭")?
            .to_owned();
        let local = self.origin.starts_with("http://");
        if session.generation != generation {
            session.opened.clear();
            if local {
                session.secret = None;
                let mut bytes = Zeroizing::new([0; 32]);
                checked(
                    self.post("local-key", "")
                        .header("X-Generation", &generation)
                        .send()?,
                )?
                .read_exact(&mut *bytes)?;
                session.secret = Some(
                    p256::SecretKey::from_slice(&*bytes)
                        .map_err(|_| anyhow::anyhow!("主机密钥无效"))?,
                );
            } else {
                ensure!(session.generation.is_empty(), "请重新配对");
            }
            session.generation = generation.clone();
        }
        let sk = session.secret.as_ref().context("请重新配对")?;
        let own_key = seal::public(sk);
        ensure!(state["ownKey"] == own_key, "配对密钥已变化");
        let mut recipients = Vec::new();
        if !local {
            recipients.push(json!({"key":state["hostKey"],"name":state["hostName"]}));
        }
        for d in state["devices"].as_array().context("设备列表无效")? {
            if d["mine"] != true {
                recipients.push(d.clone());
            }
        }
        state["recipients"] = json!(recipients);
        let mut opened = HashMap::new();
        for field in ["items", "incoming"] {
            let list = state[field].as_array_mut().context("内容列表无效")?;
            list.retain_mut(|item| {
                let Ok(env) = serde_json::from_value::<Envelope>(item["seal"].take()) else {
                    return false;
                };
                let own = env.from == own_key;
                if !own && !recipients.iter().any(|d| d["key"] == env.from) {
                    return false;
                }
                let cache = item["id"].as_str().unwrap_or(&env.id).to_owned();
                let (label, key) = match session.opened.get(&cache) {
                    Some((old, label, key)) if old == &env => (label.clone(), key.clone()),
                    _ => match env.open(sk, &generation) {
                        Ok((label, key)) => (label, Rc::new(key)),
                        Err(_) => return false,
                    },
                };
                item["name"] = if env.kind == "text" {
                    item["text"] = json!(label);
                    json!("文字")
                } else {
                    json!(label)
                };
                item["size"] = json!(env.size);
                item["mine"] = json!(own);
                opened.insert(cache, (env, label, key));
                true
            });
        }
        session.opened = opened;
        Ok(state)
    }
    pub(super) fn prepare(
        &self,
        generation: &str,
        kind: &str,
        size: u64,
        label: &str,
    ) -> Result<(Envelope, Content)> {
        let session = self.keys.borrow();
        ensure!(
            session.generation == generation,
            "共享会话已变化，请重新确认"
        );
        Envelope::create(
            session.secret.as_ref().context("请先配对")?,
            generation,
            &self.targets,
            kind,
            size,
            label,
        )
    }
    pub(super) fn content(&self, id: &str, size: u64, generation: &str) -> Result<Rc<Content>> {
        let session = self.keys.borrow();
        ensure!(session.generation == generation, "共享已结束");
        let (env, _, key) = session.opened.get(id).context("文件已撤回")?;
        ensure!(env.kind == "file" && env.size == size, "文件信息不符");
        Ok(key.clone())
    }
}
