//! One POST per bounded part. Publication and receipt are committed together.
//! Keep the write lease inside the blocking task even if the HTTP client goes away.
use super::{BAD, DENY, DISK, Result, conflicting};
use crate::room::{self, Item, LIMIT, PART, PartialUpload, Room};
use crate::seal::{Envelope, TAG};
use axum::{
    Json,
    body::{Body, to_bytes},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::{
    io::{Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
    time::Instant,
};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

pub struct Part {
    id: String,
    offset: u64,
    total: u64,
    len: u64,
}
impl Part {
    pub fn parse(id: &str, offset: &str, total: &str, len: u64) -> Result<Self> {
        let offset: u64 = offset.parse().map_err(|_| BAD)?;
        let total: u64 = total.parse().map_err(|_| BAD)?;
        if id.len() != 64
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || total > LIMIT
            || (offset >= total && (total != 0 || offset != 0))
            || !offset.is_multiple_of(PART)
            || len != PART.min(total - offset) + TAG
        {
            return Err(BAD);
        }
        Ok(Self {
            id: id.to_owned(),
            offset,
            total,
            len,
        })
    }
    pub fn prepare(
        self,
        r: &mut Room,
        owner: &str,
        seal: Envelope,
        shared: &Arc<Mutex<Room>>,
    ) -> Result<WriteLease> {
        let stale = conflicting("续传位置已失效，请重新发送");
        let busy = (axum::http::StatusCode::LOCKED, "分块正在写入，请稍后重试");
        if !r.accepts(owner, &seal)
            || seal.kind != "file"
            || seal.id != self.id
            || seal.size != self.total
        {
            return Err(DENY);
        }
        if !r.supports_size(&seal) {
            return Err(conflicting("所选设备不支持此文件大小，请更新近传"));
        }
        let completed = r
            .items
            .iter()
            .find(|i| i.owner == owner && i.seal.id == self.id);
        let file = if let Some(item) = completed {
            if item.seal != seal
                || item.size != self.total
                || self.offset + self.len - TAG != self.total
            {
                return Err(stale);
            }
            None
        } else {
            if let Some(old) = r.parts.get(owner) {
                if old.busy {
                    return Err(busy);
                }
                if old.id != self.id {
                    if self.offset != 0 {
                        return Err(stale);
                    }
                    r.parts.remove(owner);
                }
            }
            if !r.parts.contains_key(owner) {
                if self.offset != 0 {
                    return Err(stale);
                }
                if !r.has_capacity(self.total) {
                    return Err(conflicting("共享区已满"));
                }
                if !crate::storage::enough_space(r.required_space(self.total)) {
                    return Err(DISK);
                }
                let now = Instant::now();
                r.parts.insert(
                    owner.to_owned(),
                    PartialUpload {
                        id: self.id.clone(),
                        seal: seal.clone(),
                        size: self.total,
                        file: Arc::new(NamedTempFile::new().map_err(|_| DISK)?),
                        offset: 0,
                        busy: false,
                        started: now,
                        updated: now,
                    },
                );
            }
            let p = r.parts.get_mut(owner).ok_or(stale)?;
            // Accept only the next part or the exact previous offset after a lost ACK.
            if p.size != self.total
                || p.seal != seal
                || (p.offset != self.offset && p.offset != self.offset + self.len - TAG)
            {
                return Err(stale);
            }
            p.busy = true;
            Some(p.file.clone())
        };
        Ok(WriteLease {
            part: self,
            owner: owner.to_owned(),
            room: shared.clone(),
            generation: r.generation.clone(),
            file,
        })
    }
}

pub struct WriteLease {
    part: Part,
    owner: String,
    room: Arc<Mutex<Room>>,
    generation: String,
    file: Option<Arc<NamedTempFile>>,
}

impl WriteLease {
    pub async fn receive(self, body: Body, cancel: CancellationToken) -> Result<Response> {
        let bytes = tokio::select! {
            _=cancel.cancelled()=>return Err(DENY),
            _=tokio::time::sleep(std::time::Duration::from_secs(65))=>return Err((axum::http::StatusCode::LOCKED,"分块传输超时，请重试")),
            b=to_bytes(body,self.part.len as usize)=>b.map_err(|_|BAD)?,
        };
        if bytes.len() as u64 != self.part.len {
            return Err(BAD);
        }
        let next = tokio::task::spawn_blocking(move || self.commit(&bytes))
            .await
            .map_err(|_| DISK)??;
        Ok(Json(json!({"next":next})).into_response())
    }
    fn commit(&self, bytes: &[u8]) -> Result<u64> {
        let part = &self.part;
        let next = part.offset + part.len - TAG;
        let Some(file) = &self.file else {
            return Ok(next);
        };
        {
            let r = self.room.lock().unwrap();
            let p = r
                .parts
                .get(&self.owner)
                .filter(|p| Arc::ptr_eq(&p.file, file))
                .ok_or(DENY)?;
            if p.offset == next && next > 0 {
                return Ok(next);
            }
        }
        let mut out = file.reopen().map_err(|_| DISK)?;
        out.seek(SeekFrom::Start(part.offset + TAG * (part.offset / PART)))
            .map_err(|_| DISK)?;
        out.write_all(bytes).map_err(|_| DISK)?;
        let mut r = self.room.lock().unwrap();
        if r.generation != self.generation || !r.valid(&self.owner) {
            return Err(DENY);
        }
        let p = r
            .parts
            .get_mut(&self.owner)
            .filter(|p| Arc::ptr_eq(&p.file, file))
            .ok_or(DENY)?;
        p.offset = next;
        p.updated = Instant::now();
        if next == part.total {
            let p = r.parts.remove(&self.owner).ok_or(DENY)?;
            r.items.insert(
                0,
                Item {
                    id: room::secret(),
                    seal: p.seal,
                    owner: self.owner.clone(),
                    size: p.size,
                    file: Some(p.file),
                },
            );
        }
        r.touch();
        Ok(next)
    }
}
impl Drop for WriteLease {
    fn drop(&mut self) {
        if let Some(file) = &self.file
            && let Some(p) = self.room.lock().unwrap().parts.get_mut(&self.owner)
            && Arc::ptr_eq(&p.file, file)
        {
            p.busy = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_final_encrypted_block_at_16_gib() {
        let id = room::secret();
        let part = Part::parse(
            &id,
            &(LIMIT - PART).to_string(),
            &LIMIT.to_string(),
            PART + TAG,
        )
        .unwrap();
        assert_eq!(part.offset + part.len - TAG, LIMIT);
        assert!(Part::parse(&id, &LIMIT.to_string(), &(LIMIT + 1).to_string(), 1 + TAG).is_err());
    }
}
