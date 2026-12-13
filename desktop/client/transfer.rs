//! Progress belongs to one workspace worker, never to the selected tab.
use super::{Api, Update, checked};
use crate::seal::{self, TAG};
use crate::{
    attachments::Source,
    room::{self, IO_BUFFER, LIMIT, PART},
};
use anyhow::{Context, Result, bail, ensure};
use axum::body::Bytes;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use reqwest::StatusCode;
use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant},
};
#[derive(Clone)]
pub struct Progress {
    pub name: String,
    pub saving: bool,
    pub bytes: u64,
    pub total: u64,
    pub speed: f64,
    pub retry: u32,
    pub finished: bool,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Clone)]
pub(super) struct Meter {
    tx: Option<Sender<Update>>,
    view: Progress,
    start: Instant,
    sample: Instant,
    previous: u64,
}
impl Meter {
    fn new(api: &Api, name: &str, total: u64, saving: bool) -> Self {
        let now = Instant::now();
        let meter = Self {
            tx: api.updates.clone(),
            start: now,
            sample: now,
            previous: 0,
            view: Progress {
                name: name.to_owned(),
                saving,
                total,
                bytes: 0,
                speed: 0.,
                retry: 0,
                finished: false,
                cancel: Default::default(),
            },
        };
        meter.emit();
        meter
    }
    fn emit(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Update::Progress(self.view.clone()));
        }
    }
    fn check(&self) -> io::Result<()> {
        if self.view.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("已取消传输"));
        }
        Ok(())
    }
    fn advance(&mut self, n: u64) {
        self.view.bytes += n;
        let elapsed = self.sample.elapsed().as_secs_f64();
        if elapsed >= 0.15 || self.view.retry > 0 {
            let speed = (self.view.bytes - self.previous) as f64 / elapsed.max(0.001);
            self.view.speed = if self.view.speed == 0. {
                speed
            } else {
                self.view.speed * 0.6 + speed * 0.4
            };
            self.view.retry = 0;
            self.sample = Instant::now();
            self.previous = self.view.bytes;
            self.emit();
        }
    }
    fn finish(&mut self) {
        self.view.bytes = self.view.total;
        self.view.finished = true;
        self.view.retry = 0;
        self.view.speed = self.view.total as f64 / self.start.elapsed().as_secs_f64().max(0.001);
        self.emit();
    }
    fn retry(&mut self, attempt: u32) -> Result<()> {
        ensure!(attempt <= 8, "网络长时间中断，请重新传输");
        self.view.retry = attempt;
        self.view.speed = 0.;
        self.emit();
        for _ in 0..(5 << attempt.min(4)) {
            self.check()?;
            thread::sleep(Duration::from_millis(100));
        }
        self.sample = Instant::now();
        self.previous = self.view.bytes;
        Ok(())
    }
}

impl Api {
    pub(super) fn upload(&self, source: Source, generation: &str) -> Result<()> {
        let name = source.name().to_owned();
        ensure!(room::filename(&name), "文件名无效");
        let mut original = None;
        let (mut reader, total): (Box<dyn Read + Send>, u64) = match source {
            Source::Path(path) => {
                let file = File::open(path)?;
                let info = file.metadata()?;
                ensure!(
                    info.is_file() && info.len() <= LIMIT,
                    "请检查文件类型和大小"
                );
                original = Some((file.try_clone()?, info.modified().ok()));
                (
                    Box::new(BufReader::with_capacity(IO_BUFFER, file)),
                    info.len(),
                )
            }
            Source::Clipboard { png, .. } => {
                let len = png.len() as u64;
                (Box::new(io::Cursor::new(png)), len)
            }
        };
        ensure!(total <= LIMIT, "文件过大");
        let mut meter = Meter::new(self, &name, total, false);
        {
            let (envelope, content) = self.prepare(generation, "file", total, &name)?;
            let header = B64.encode(serde_json::to_vec(&envelope)?);
            let id = envelope.id;
            let result = (|| -> Result<()> {
                loop {
                    meter.check()?;
                    let offset = meter.view.bytes;
                    let len = (total - offset).min(PART);
                    let mut data = vec![0; len as usize];
                    reader.read_exact(&mut data)?;
                    if let Some((file, modified)) = &original {
                        let info = file.metadata()?;
                        ensure!(
                            info.len() == total && info.modified().ok() == *modified,
                            "文件已改变，请重新选择"
                        );
                    }
                    let data = Bytes::from(content.block(1 + offset / PART, &data, true)?);
                    let mut attempt = 0;
                    loop {
                        meter.check()?;
                        let response = self
                            .post("part", "")
                            .header("X-Seal", &header)
                            .header("X-Generation", generation)
                            .header("X-Upload", &id)
                            .header("X-Offset", offset)
                            .header("X-Total", total)
                            .timeout(Duration::from_secs(60))
                            .body(data.clone())
                            .send();
                        match response {
                            Ok(r) if r.status() != StatusCode::LOCKED => {
                                let mut receipt = Vec::new();
                                if checked(r)?.take(256).read_to_end(&mut receipt).is_ok()
                                    && let Ok(ack) =
                                        serde_json::from_slice::<serde_json::Value>(&receipt)
                                {
                                    ensure!(ack["next"] == offset + len, "分块回执不匹配");
                                    break;
                                }
                            }
                            _ => {}
                        }
                        attempt += 1;
                        meter.retry(attempt)?;
                    }
                    meter.advance(len);
                    if meter.view.bytes == total {
                        return Ok(());
                    }
                }
            })();
            if let Err(error) = result {
                let _ = self
                    .post("abort", &id)
                    .header("X-Generation", generation)
                    .timeout(Duration::from_secs(2))
                    .send();
                return Err(error);
            }
        }
        meter.finish();
        Ok(())
    }

    // Retry at the ciphertext byte offset. Unverified data stays in one bounded
    // buffer and never reaches the destination or the image decoder.
    pub(super) fn receive(
        &self,
        id: &str,
        size: u64,
        generation: &str,
        out: &mut impl Write,
        mut meter: Option<&mut Meter>,
    ) -> Result<()> {
        let key = self.content(id, size, generation)?;
        let total = seal::wire_size(size);
        let mut offset = 0;
        let mut response = None;
        let mut attempt = 0;
        for index in 0..size.div_ceil(PART).max(1) {
            let len = (size - index * PART).min(PART);
            let mut block = vec![0; (len + TAG) as usize];
            let mut used = 0;
            while used < block.len() {
                if let Some(m) = &meter {
                    m.check()?;
                }
                if response.is_none() {
                    match self.download_from(id, total, offset, generation) {
                        Ok(r) => response = Some(r),
                        Err(e) if e.is::<reqwest::Error>() => {}
                        Err(e) => return Err(e),
                    }
                }
                let n = response
                    .as_mut()
                    .and_then(|r| r.read(&mut block[used..]).ok())
                    .unwrap_or(0);
                if n == 0 {
                    response = None;
                    attempt += 1;
                    if let Some(m) = meter.as_deref_mut() {
                        m.retry(attempt)?;
                    } else {
                        bail!("图片传输中断");
                    }
                } else {
                    used += n;
                    offset += n as u64;
                    attempt = 0;
                }
            }
            out.write_all(&key.block(1 + index, &block, false)?)?;
            if let Some(m) = meter.as_deref_mut() {
                m.advance(len);
            }
        }
        Ok(())
    }
    pub(super) fn save(&self, id: &str, path: &Path, size: u64, generation: &str) -> Result<()> {
        ensure!(size <= LIMIT, "文件过大");
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("请选择保存目录")?)?;
        let mut out = BufWriter::with_capacity(IO_BUFFER, &mut tmp);
        let mut meter = Meter::new(
            self,
            path.file_name().and_then(|s| s.to_str()).unwrap_or("文件"),
            size,
            true,
        );
        self.receive(id, size, generation, &mut out, Some(&mut meter))?;
        meter.check()?;
        out.flush()?;
        drop(out);
        tmp.persist_noclobber(path)
            .context("无法保存，请选择未占用的文件名")?;
        meter.finish();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::BufRead, net::TcpListener, sync::mpsc};

    // Drop a whole response after consuming a part; then drop a download mid-body.
    // This fixture speaks plain HTTP on ephemeral loopback exactly like the admin API.
    #[test]
    fn recovers_lost_ack_and_truncated_download() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let (tx, rx) = mpsc::channel();
        let receiver = seal::generate();
        let (tx_seal, rx_seal) = mpsc::channel();
        let api = Api {
            client: Api::client().build()?,
            origin: format!("http://{}", listener.local_addr()?),
            token: room::secret(),
            updates: Some(tx),
            keys: Default::default(),
            targets: vec![seal::public(&receiver)],
        };
        let host_key = seal::generate();
        let own = seal::public(&host_key);
        api.keys.borrow_mut().secret = Some(host_key);
        api.keys.borrow_mut().generation = "test".into();
        let total = 2 * PART + 17;
        let content: Vec<u8> = (0..total).map(|n| (n % 251) as u8).collect();
        let expected = content.clone();
        let worker = thread::spawn(move || -> Result<()> {
            let mut upload = None;
            let mut wire = Vec::new();
            for (index, offset) in [0, PART, PART, 2 * PART, 0, 1234567]
                .into_iter()
                .enumerate()
            {
                let (mut socket, _) = listener.accept()?;
                socket.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut input = BufReader::new(&mut socket);
                let headers = input
                    .by_ref()
                    .lines()
                    .map_while(|l| l.ok().filter(|l| !l.is_empty()))
                    .collect::<Vec<_>>();
                let header = |name: &str| {
                    headers
                        .iter()
                        .filter_map(|s| s.split_once(": "))
                        .find(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, v)| v)
                };
                let mut body = vec![0; header("content-length").unwrap().parse()?];
                input.read_exact(&mut body)?;
                assert_eq!(header("x-offset").unwrap_or("0").parse::<u64>()?, offset);
                if index < 4 {
                    assert!(headers[0].starts_with("POST /api/part "));
                    let id = header("x-upload").unwrap();
                    if let Some(first) = &upload {
                        assert!(first == id)
                    } else {
                        upload = Some(id.to_string())
                    }
                    let next = total.min(offset + PART);
                    let e: seal::Envelope =
                        serde_json::from_slice(&B64.decode(header("x-seal").unwrap())?)?;
                    let (_, key) = e.open(&receiver, "test")?;
                    assert!(
                        key.block(offset / PART + 1, &body, false)?
                            == expected[offset as usize..next as usize]
                    );
                    if index != 1 {
                        wire.extend_from_slice(&body);
                    }
                    if index == 3 {
                        tx_seal.send(e).unwrap();
                    }
                    if index == 1 {
                        continue;
                    }
                    let ack = serde_json::json!({"next":next}).to_string();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{ack}",
                        ack.len()
                    )?;
                } else {
                    assert!(headers[0].starts_with("POST /api/download "));
                    let total = wire.len() as u64;
                    if index == 4 {
                        write!(
                            socket,
                            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {total}\r\n\r\n"
                        )?;
                        socket.write_all(&wire[..1234567])?;
                    } else {
                        write!(
                            socket,
                            "HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Range: bytes {offset}-{}/{total}\r\nContent-Length: {}\r\n\r\n",
                            total - 1,
                            total - offset
                        )?;
                        socket.write_all(&wire[offset as usize..])?;
                    }
                }
            }
            Ok(())
        });
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("resume.bin");
        std::fs::write(&src, &content)?;
        api.upload(Source::Path(src), "test")?;
        api.unlock(serde_json::json!({"seal":1,"partSize":PART,"generation":"test","connected":true,"ownKey":own,"devices":[],"items":[{"id":"item","seal":rx_seal.recv()?}],"incoming":[]}))?;
        let dest = dir.path().join("saved.bin");
        api.save("item", &dest, total, "test")?;
        worker.join().unwrap()?;
        assert!(std::fs::read(dest)? == content);
        let updates = rx
            .try_iter()
            .filter_map(|u| {
                if let Update::Progress(p) = u {
                    Some(p)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        for saving in [false, true] {
            let events = updates
                .iter()
                .filter(|p| p.saving == saving)
                .collect::<Vec<_>>();
            assert!(events.windows(2).all(|w| w[0].bytes <= w[1].bytes));
            assert!(
                events
                    .iter()
                    .any(|p| p.retry > 0 && p.bytes == if saving { 0 } else { PART })
            );
            assert!(
                events
                    .last()
                    .is_some_and(|p| p.finished && p.bytes == total && p.speed > 0.)
            );
        }
        Ok(())
    }
}
