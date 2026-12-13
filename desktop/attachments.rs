//! Files are queued by reference. Clipboard pixels stay in memory until sent or removed.
use crate::room;
use anyhow::{Context, Result, bail, ensure};
use eframe::egui::ColorImage;
use image::{ImageEncoder, ImageReader, RgbaImage, codecs::png::PngEncoder};
use std::{
    io::{Cursor, Read},
    path::PathBuf,
    sync::Arc,
};

pub const MAX_COPY: u64 = 32 << 20;
const MAX_PIXELS: u64 = 32_000_000;
pub const CLIP_BUDGET: u64 = 128 << 20;
#[derive(Clone)]
pub enum Source {
    Path(PathBuf),
    Clipboard { name: String, png: Arc<[u8]> },
}
impl Source {
    pub fn name(&self) -> &str {
        match self {
            Self::Path(path) => path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            Self::Clipboard { name, .. } => name,
        }
    }
    pub fn bytes(&self) -> u64 {
        match self {
            Self::Clipboard { png, .. } => png.len() as u64,
            _ => 0,
        }
    }
}
pub struct Prepared {
    pub source: Source,
    pub len: u64,
    pub thumb: Option<ColorImage>,
}
pub enum Import {
    Files(Vec<Prepared>),
    Text(String),
}
pub enum Input {
    Paths(Vec<PathBuf>),
    Pixels(arboard::ImageData<'static>),
    #[cfg(target_os = "macos")]
    Png(Vec<u8>),
    Text(String),
}

pub fn clipboard() -> Result<Input> {
    let mut cb = arboard::Clipboard::new().context("无法访问剪贴板，请重试")?;
    if let Ok(files) = cb.get().file_list()
        && !files.is_empty()
    {
        return Ok(Input::Paths(files));
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG};
        // AppKit exposes the public PNG type as an immutable framework constant.
        // Some apps provide PNG without the TIFF representation used by arboard.
        if let Some(data) =
            NSPasteboard::generalPasteboard().dataForType(unsafe { NSPasteboardTypePNG })
        {
            ensure!(
                data.len() <= CLIP_BUDGET as usize,
                "图片过大，请改用文件发送"
            );
            return Ok(Input::Png(data.to_vec()));
        }
    }
    if let Ok(image) = cb.get_image() {
        return Ok(Input::Pixels(image));
    }
    if let Ok(text) = cb.get_text()
        && !text.trim().is_empty()
    {
        return Ok(Input::Text(text));
    }
    bail!("剪贴板中没有可用的文件、图片或文字")
}
pub fn picture(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"))
}
fn decode(bytes: &[u8]) -> Result<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_height = Some(16384);
    limits.max_image_width = Some(16384);
    limits.max_alloc = Some(160 << 20);
    reader.limits(limits);
    let (w, h) = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_dimensions()?;
    ensure!(
        u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "图片过大，请另存为文件"
    );
    Ok(reader.decode()?.into_rgba8())
}
fn color(img: &RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as _, img.height() as _], img)
}
pub fn decoded_image(bytes: &[u8]) -> Result<ColorImage> {
    Ok(color(&decode(bytes)?))
}
fn thumbnail(img: &RgbaImage) -> ColorImage {
    let ratio = (200.0 / img.width().max(img.height()) as f32).min(1.);
    let fit = |n: u32| ((n as f32 * ratio) as u32).max(1);
    color(&image::imageops::thumbnail(
        img,
        fit(img.width()),
        fit(img.height()),
    ))
}
fn screenshot(pixels: arboard::ImageData<'static>) -> Result<Prepared> {
    let (w, h) = (pixels.width, pixels.height);
    ensure!(
        w > 0
            && h > 0
            && w <= 16384
            && h <= 16384
            && (w * h) as u64 <= MAX_PIXELS
            && pixels.bytes.len() == w * h * 4,
        "图片尺寸异常或过大，请改用文件发送"
    );
    let img = RgbaImage::from_raw(w as u32, h as u32, pixels.bytes.into_owned())
        .context("图片数据不完整")?;
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(
        &img,
        w as u32,
        h as u32,
        image::ExtendedColorType::Rgba8,
    )?;
    let name = format!("剪贴板-{:08x}.png", rand::random::<u32>());
    Ok(Prepared {
        len: png.len() as u64,
        source: Source::Clipboard {
            name,
            png: png.into(),
        },
        thumb: Some(thumbnail(&img)),
    })
}
pub fn prepare(input: Input) -> Result<Import> {
    match input {
        Input::Text(text) => {
            ensure!(text.len() <= 16384, "文字不能超过 16 KB");
            Ok(Import::Text(text))
        }
        #[cfg(target_os = "macos")]
        Input::Png(png) => {
            let img = decode(&png).context("剪贴板 PNG 图片无效或尺寸过大")?;
            let (width, height) = img.dimensions();
            prepare(Input::Pixels(arboard::ImageData {
                width: width as _,
                height: height as _,
                bytes: img.into_raw().into(),
            }))
        }
        Input::Pixels(img) => Ok(Import::Files(vec![screenshot(img)?])),
        Input::Paths(paths) => {
            ensure!(
                !paths.is_empty() && paths.len() <= 100,
                "请选择 1 至 100 个文件"
            );
            let mut files = Vec::new();
            for p in paths {
                let info = p.metadata().context("文件无法访问，请重新选择或检查权限")?;
                ensure!(info.is_file(), "文件夹请压缩后发送");
                ensure!(
                    info.len() <= room::LIMIT,
                    "单个文件不能超过 {} GiB",
                    room::LIMIT >> 30
                );
                let source = Source::Path(p.clone());
                ensure!(room::filename(source.name()), "文件名无效，请更名后重试");
                let thumb = if picture(source.name()) && info.len() <= MAX_COPY && files.len() < 12
                {
                    let mut bytes = Vec::new();
                    std::fs::File::open(&p)
                        .and_then(|file| file.take(MAX_COPY).read_to_end(&mut bytes))
                        .ok()
                        .and_then(|_| decode(&bytes).ok())
                        .map(|i| thumbnail(&i))
                } else {
                    None
                };
                files.push(Prepared {
                    source,
                    len: info.len(),
                    thumb,
                })
            }
            Ok(Import::Files(files))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screenshot_is_lossless_and_in_memory() -> Result<()> {
        let pixels = vec![9, 0, 30, 255, 200, 42, 77, 123];
        let shot = screenshot(arboard::ImageData {
            width: 2,
            height: 1,
            bytes: pixels.clone().into(),
        })?;
        assert!(shot.thumb.is_some());
        let Source::Clipboard { name, png } = shot.source else {
            panic!()
        };
        assert!(room::filename(&name) && name.ends_with(".png"));
        assert_eq!(decode(&png)?.as_raw(), &pixels);
        Ok(())
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn png_from_pasteboard_has_preview_and_preserves_pixels() -> Result<()> {
        let original = screenshot(arboard::ImageData {
            width: 1,
            height: 1,
            bytes: vec![99, 55, 100, 255].into(),
        })?;
        let Source::Clipboard { png, .. } = original.source else {
            panic!()
        };
        let Import::Files(prepared) = prepare(Input::Png(png.to_vec()))? else {
            panic!()
        };
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].thumb.as_ref().unwrap().size, [1, 1]);
        let Source::Clipboard { png: encoded, .. } = &prepared[0].source else {
            panic!()
        };
        assert_eq!(decode(encoded)?.as_raw(), &[99, 55, 100, 255]);
        assert!(prepare(Input::Png(vec![0; 30])).is_err());
        Ok(())
    }
    #[test]
    fn file_list_preserves_original_and_rejects_folders() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().join("测试.jpg");
        std::fs::write(&p, b"original")?;
        let Import::Files(items) = prepare(Input::Paths(vec![p.clone()]))? else {
            panic!()
        };
        assert_eq!(items[0].source.name(), "测试.jpg");
        assert_eq!(items[0].len, 8);
        assert_eq!(std::fs::read(p)?, b"original");
        assert!(prepare(Input::Paths(vec![tmp.path().to_path_buf()])).is_err());
        Ok(())
    }
}
