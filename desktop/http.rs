mod parts;
use crate::{
    identity, lan,
    room::{self, Item, LIMIT},
    server::Endpoint,
};
use axum::{
    Extension, Json,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderValue, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

const HTML: &str = include_str!("../src/web/index.html");
const JS: &str = include_str!("../src/web/app.js");
const CSS: &str = include_str!("../src/web/style.css");
const ICON: &str = include_str!("../src/web/icon.svg");
const SETUP: &str = include_str!("../src/web/setup.js");
type Error = (StatusCode, &'static str);
type Result<T> = std::result::Result<T, Error>;
const DENY: Error = (StatusCode::FORBIDDEN, "连接无效或已结束");
const BAD: Error = (StatusCode::BAD_REQUEST, "请求无效");
const MISSING: Error = (StatusCode::NOT_FOUND, "未找到内容");
const DISK: Error = (
    StatusCode::INSUFFICIENT_STORAGE,
    "临时文件写入失败，请检查磁盘空间",
);
fn conflicting(msg: &'static str) -> Error {
    (StatusCode::CONFLICT, msg)
}
fn mime(kind: &'static str, data: impl Into<Body>) -> Response {
    ([(header::CONTENT_TYPE, kind)], data.into()).into_response()
}
fn uuid() -> String {
    let mut b = rand::random::<[u8; 16]>();
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    let s = format!("{:032x}", u128::from_be_bytes(b));
    format!(
        "{}-{}-{}-{}-{}",
        &s[..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..]
    )
}
fn setup(ep: &Endpoint, path: &str) -> Result<Response> {
    let mut r = ep.server.room.lock().unwrap();
    let s = r
        .session
        .as_mut()
        .filter(|s| s.address == ep.origin)
        .ok_or(DENY)?;
    let (stage, response) = match path {
        "/" => (
            "证书设置页",
            mime(
                "text/html; charset=utf-8",
                include_str!("../src/web/setup.html")
                    .replace(
                        "__ADDRESS__",
                        &format!("{}/LanBridge.mobileconfig", ep.origin),
                    )
                    .replace("__SCRIPT__", SETUP),
            ),
        ),
        "/LanBridge.cer" => ("电脑根证书", mime("application/pkix-cert", s.root.clone())),
        "/LanBridge.mobileconfig" => {
            let id = identity::digest(&s.root).to_lowercase();
            let xml = format!(
                include_str!("profile.xml"),
                id = id,
                short = &id[..8],
                outer = uuid(),
                inner = uuid(),
                certificate = STANDARD.encode(&s.root)
            );
            (
                "iPhone 描述文件",
                mime("application/x-apple-aspen-config", xml),
            )
        }
        _ => return Err(MISSING),
    };
    let mut response = response;
    if path != "/" {
        let filename = format!("attachment; filename=\"{}\"", &path[1..]);
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, filename.parse().unwrap());
    }
    let message = format!("{stage}响应 HTTP 200");
    let info = s.setup.as_mut().ok_or(DENY)?;
    let field = if path == "/" { "visits" } else { "downloads" };
    info[field] = json!(info[field].as_u64().unwrap_or_default() + 1);
    if path != "/" || info["downloads"] == 0 {
        info["response"] = json!(message)
    }
    r.record(message);
    Ok(response)
}
fn page(ep: &Endpoint, path: &str) -> Result<Response> {
    if ep.setup {
        return setup(ep, path);
    }
    if path == "/" {
        let mut html = HTML.replace("__VERSION__", env!("CARGO_PKG_VERSION"));
        if !ep.host {
            html = html
                .replace(
                    "/icon.svg",
                    &format!("data:image/svg+xml;base64,{}", STANDARD.encode(ICON)),
                )
                .replace(
                    "<link rel=\"stylesheet\" href=\"/style.css\">",
                    &format!("<style>{CSS}</style>"),
                )
                .replace("<script defer src=\"/qr.js\"></script>", "")
                .replace("<script defer src=\"/app.js\"></script>", "")
                .replace("</body>", &format!("<script>{JS}</script></body>"));
            ep.server.room.lock().unwrap().record("配对页响应 HTTP 200")
        }
        return Ok(mime("text/html; charset=utf-8", html));
    }
    if !ep.host {
        return Err(MISSING);
    }
    Ok(match path {
        "/app.js" => mime("text/javascript", JS),
        "/qr.js" => mime("text/javascript", include_str!("../src/web/qr.js")),
        "/style.css" => mime("text/css", CSS),
        "/icon.svg" => mime("image/svg+xml", ICON),
        _ => return Err(MISSING),
    })
}

pub async fn handler(
    State(ep): State<Endpoint>,
    Extension(ip): Extension<Ipv4Addr>,
    req: Request<Body>,
) -> Response {
    let mut response = dispatch(&ep, ip, req).await.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    let scripts = if ep.host {
        "'self'".into()
    } else {
        let script = if ep.setup { SETUP } else { JS };
        format!(
            "'sha256-{}'",
            STANDARD.encode(Sha256::digest(script.replace("\r\n", "\n")))
        )
    };
    headers.insert(header::CONTENT_SECURITY_POLICY,format!("default-src 'self'; script-src {scripts}; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; form-action 'self'; base-uri 'none'; object-src 'none'").parse().unwrap());
    response
}
fn decode(encoded: &str) -> Result<String> {
    percent_decode_str(encoded)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| BAD)
}
#[derive(serde::Deserialize)]
struct Download {
    session: String,
    id: String,
}
async fn dispatch(ep: &Endpoint, ip: Ipv4Addr, req: Request<Body>) -> Result<Response> {
    let (parts, body) = req.into_parts();
    let h = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    let path = parts.uri.path();
    if ep.cancel.is_cancelled() || ep.origin.split_once("://").unwrap().1 != h("host") {
        return Err(DENY);
    }
    if parts.method == "GET" {
        return page(ep, path);
    }
    if parts.method != "POST" || ep.setup {
        return Err(MISSING);
    }
    if h("origin") != ep.origin {
        return Err(DENY);
    }
    let server = &ep.server;
    if !ep.host && (path == "/ready" || path == "/api/join") {
        let mut r = server.room.lock().unwrap();
        let times = h("x-page-ms");
        if times.len() < 40
            && times.split(',').count() == 5
            && times.split(',').all(|t| t.parse::<u32>().is_ok())
        {
            r.record(format!("配对页已加载 · 浏览器报告（ms）{times}"))
        } else {
            r.record("配对页已加载")
        }
        if path == "/ready" {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
    }
    let op = path.strip_prefix("/api/").ok_or(MISSING)?;
    let mut token = h("x-session");
    let mut value = h("x-value");
    let generation = h("x-generation");
    let mut stream = Some(body);
    let form;
    if op == "download" {
        if !h("content-type").starts_with("application/x-www-form-urlencoded") {
            return Err(DENY);
        }
        let bytes = to_bytes(stream.take().unwrap(), 512)
            .await
            .map_err(|_| BAD)?;
        form = serde_urlencoded::from_bytes::<Download>(&bytes).map_err(|_| BAD)?;
        value = &form.id;
        token = &form.session;
    }
    if ep.host {
        if token != server.admin {
            return Err(DENY);
        }
        match op {
            "on" | "host" | "certificate" | "trust" | "off" | "expand" => {
                if let Err(error) = server.configure(op, value).await {
                    return Ok(
                        (StatusCode::CONFLICT, format!("无法完成操作：{error}")).into_response()
                    );
                }
                return Ok(().into_response());
            }
            "allow" | "reject" => {
                server
                    .decide_pairing(value, op == "allow")
                    .map_err(|_| DENY)?;
                return Ok(().into_response());
            }
            "networks" => return Ok(Json(lan::networks(server.test)).into_response()),
            "quit" => {
                let cancel = server.exit.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    cancel.cancel()
                });
                return Ok(().into_response());
            }
            _ => {}
        }
    }
    let length = h("content-length").parse::<u64>().ok();
    let mut lease = None;
    let (owner, cancel, len, name) = {
        let mut r = server.room.lock().unwrap();
        r.tick();
        if !ep.host
            && (ep.cancel.is_cancelled()
                || r.session.as_ref().is_none_or(|s| s.address != ep.origin))
        {
            return Err(DENY);
        }
        if !ep.host && op == "join" {
            r.record("已收到配对申请");
            // Optional display hints must never prevent pairing with an older browser.
            let hint = |header: &str| {
                let encoded = h(header);
                if encoded.len() > 288 {
                    return String::new();
                }
                decode(encoded).unwrap_or_default()
            };
            let desktop = h("x-lanbridge-desktop") == "1";
            let device_hint = if desktop {
                // UTF-8, percent-encoded, at most 255 Unicode scalar values.
                let raw = h("x-lanbridge-computer");
                if raw.len() <= 255 * 12 {
                    decode(raw).unwrap_or_default()
                } else {
                    String::new()
                }
            } else {
                hint("x-device-model")
            };
            let join = r
                .join(
                    ip,
                    value,
                    h("x-device"),
                    &device_hint,
                    &hint("x-device-nickname"),
                    desktop,
                )
                .map_err(conflicting)?;
            r.record("申请响应 HTTP 200");
            drop(r);
            server.refresh_desktop();
            return Ok(Json(join).into_response());
        }
        if !ep.host
            && op == "state"
            && let Some(state) = r.waiting(token, ip)
        {
            return Ok(Json(state).into_response());
        }
        if !ep.host && op == "leave" && r.cancel_request(token, ip) {
            return Ok(().into_response());
        }
        let owner = if ep.host {
            "host"
        } else {
            r.owner(token, ip).ok_or(DENY)?
        }
        .to_owned();
        if op == "state" {
            let mut state = r.state(&owner);
            if !ep.host {
                state["hostName"] = json!(server.host_name);
            }
            return Ok(Json(state).into_response());
        }
        if op == "download" {
            let item = r.items.iter().find(|i| i.id == value).ok_or(MISSING)?;
            let mut file = item
                .file
                .as_ref()
                .ok_or(MISSING)?
                .reopen()
                .map_err(|_| MISSING)?;
            let cancel = r.cancellation(&owner).ok_or(DENY)?;
            let mut offset = 0;
            if !h("x-offset").is_empty() {
                use std::io::{Seek, SeekFrom};
                offset = h("x-offset").parse::<u64>().map_err(|_| BAD)?;
                if offset >= item.size || generation != r.generation {
                    return Err(BAD);
                }
                file.seek(SeekFrom::Start(offset)).map_err(|_| DISK)?;
            }
            let file_stream =
                ReaderStream::with_capacity(tokio::fs::File::from_std(file), room::IO_BUFFER);
            let content = Body::from_stream(file_stream.take_until(cancel.cancelled_owned()));
            let disp = format!(
                "attachment; filename*=UTF-8''{}",
                utf8_percent_encode(&item.name, NON_ALPHANUMERIC)
            );
            let mut response = (
                [
                    (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
                    (header::CONTENT_DISPOSITION, disp),
                    (header::CONTENT_LENGTH, (item.size - offset).to_string()),
                ],
                content,
            )
                .into_response();
            if offset > 0 {
                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
                response.headers_mut().insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!(
                        "bytes {offset}-{}/{}",
                        item.size - 1,
                        item.size
                    ))
                    .map_err(|_| BAD)?,
                );
            }
            r.touch();
            return Ok(response);
        }
        if op == "abort" && r.generation == generation {
            if r.parts.get(&owner).is_some_and(|p| p.id == value) {
                r.parts.remove(&owner);
            }
            return Ok(().into_response());
        }
        if !matches!(op, "send" | "text" | "part") {
            r.action(&owner, op, value, &decode(h("x-name"))?, generation)
                .map_err(|e| if op == "rename" { conflicting(e) } else { DENY })?;
            return Ok(().into_response());
        }
        if r.generation != generation || r.pin.is_none() && r.devices.is_empty() {
            return Err(DENY);
        }
        let len = length.ok_or(BAD)?;
        if len > LIMIT || (op == "text" && len > 16384) {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "发送内容过大"));
        }
        let name = if op == "text" {
            "文字".to_string()
        } else {
            decode(value)?
        };
        if !room::filename(&name) {
            return Err((StatusCode::BAD_REQUEST, "请修改文件名后重试"));
        }
        let cancel = r.cancellation(&owner).ok_or(DENY)?;
        if op == "part" {
            let part = parts::Part::parse(h("x-upload"), h("x-offset"), h("x-total"), len)?;
            lease = Some(part.prepare(&mut r, &owner, &name, &server.room)?);
        } else {
            if r.writing.contains_key(&owner) || r.parts.get(&owner).is_some_and(|p| p.busy) {
                return Err(conflicting("本机正在发送"));
            }
            if op == "send" {
                r.parts.remove(&owner);
            }
            if !r.has_capacity(len) {
                return Err(conflicting("共享区已满"));
            }
            if op == "send" && !crate::storage::enough_space(r.required_space(len)) {
                return Err(DISK);
            }
            r.writing.insert(owner.clone(), len);
        }
        r.touch();
        (owner, cancel, len, name)
    };
    if let Some(part) = lease {
        return part.receive(stream.unwrap(), cancel).await;
    }
    let reserve = Reservation {
        room: &server.room,
        owner: &owner,
        generation,
    };
    let receive = async {
        let body = stream.unwrap();
        if op == "text" {
            let bytes = to_bytes(body, 16384).await.map_err(|_| BAD)?;
            let text = String::from_utf8(bytes.to_vec()).map_err(|_| BAD)?;
            if text.trim().is_empty() {
                return Err(BAD);
            }
            return Ok((None, Some(text)));
        }
        let file = tempfile::NamedTempFile::new().map_err(|_| DISK)?;
        let mut out = tokio::io::BufWriter::with_capacity(
            room::IO_BUFFER,
            tokio::fs::File::from_std(file.reopen().map_err(|_| DISK)?),
        );
        let mut bytes = body.into_data_stream();
        let mut count = 0;
        while let Some(chunk) = bytes.next().await {
            let chunk = chunk.map_err(|_| BAD)?;
            count += chunk.len() as u64;
            if count > len {
                return Err(BAD);
            }
            out.write_all(&chunk).await.map_err(|_| DISK)?;
        }
        if count != len {
            return Err(BAD);
        }
        out.flush().await.map_err(|_| DISK)?;
        Ok((Some(Arc::new(file)), None))
    };
    let (file, text) = tokio::select! {res=receive=>res?,_=cancel.cancelled()=>return Err(DENY)};
    let mut r = server.room.lock().unwrap();
    if r.generation != generation || !r.valid(&owner) {
        return Err(DENY);
    }
    r.items.insert(
        0,
        Item {
            upload: None,
            id: room::secret(),
            owner: owner.clone(),
            name,
            size: len,
            text,
            file,
        },
    );
    r.touch();
    drop(r);
    drop(reserve);
    Ok(().into_response())
}

// A dropped connection must release its upload reservation too.
struct Reservation<'a> {
    room: &'a std::sync::Mutex<room::Room>,
    owner: &'a str,
    generation: &'a str,
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut room = self.room.lock().unwrap();
        if room.generation == self.generation {
            room.writing.remove(self.owner);
        }
    }
}
