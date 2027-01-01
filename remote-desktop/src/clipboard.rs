#[cfg(not(target_os = "android"))]
use crate::viewer::Input;
#[cfg(not(target_os = "android"))]
use arboard::{Clipboard, ImageData};
use image::{
    codecs::bmp::{BmpDecoder, BmpEncoder},
    DynamicImage, ExtendedColorType, ImageDecoder, RgbaImage,
};
use std::io::Cursor;
use zeroize::Zeroizing;

const MAX_TEXT: usize = 1024 * 1024;
const MAX_PIXELS: usize = 16_777_216;
const BMP_FILE_HEADER: usize = 14;
const BITMAP_V3: usize = 56;
const BITMAP_V4: usize = 108;
const BITMAP_V5: usize = 124;
const BI_BITFIELDS: u32 = 3;

#[cfg(target_os = "android")]
#[derive(Clone)]
pub struct ImageData<'a> {
    pub width: usize,
    pub height: usize,
    pub bytes: std::borrow::Cow<'a, [u8]>,
}

#[derive(Clone)]
pub enum Content {
    Text(String),
    Image(ImageData<'static>),
}

#[cfg(not(target_os = "android"))]
pub fn read(text: Option<String>) -> Option<Input> {
    let mut clipboard = Clipboard::new().ok();
    if let Some(paths) = clipboard.as_mut().and_then(|c| c.get().file_list().ok()) {
        if !paths.is_empty() {
            return Some(Input::PasteFiles(paths));
        }
    }
    let content = if let Some(text) = text
        .or_else(|| clipboard.as_mut()?.get_text().ok())
        .filter(|s| !s.is_empty())
    {
        if text.len() > MAX_TEXT || text.contains('\0') {
            return None;
        }
        Content::Text(text)
    } else {
        let image = clipboard?.get_image().ok()?;
        if image.width.checked_mul(image.height)? > MAX_PIXELS {
            return None;
        }
        Content::Image(image)
    };
    Some(Input::Clipboard(content))
}

impl Content {
    pub fn encode(self) -> Option<Zeroizing<Vec<u8>>> {
        let mut bytes = Zeroizing::new(Vec::new());
        match self {
            Self::Text(text) => {
                let mut previous = 0;
                for unit in text.encode_utf16().chain([0]) {
                    if unit == 10 && previous != 13 {
                        bytes.extend_from_slice(&13u16.to_le_bytes());
                    }
                    bytes.extend_from_slice(&unit.to_le_bytes());
                    previous = unit;
                }
            }
            Self::Image(image) => {
                let (w, h) = (image.width.try_into().ok()?, image.height.try_into().ok()?);
                let rgba = RgbaImage::from_raw(w, h, image.bytes.into_owned())?;
                let rgb = DynamicImage::ImageRgba8(rgba).into_rgb8();
                BmpEncoder::new(&mut *bytes)
                    .encode(&rgb, w, h, ExtendedColorType::Rgb8)
                    .ok()?;
                bytes.drain(..BMP_FILE_HEADER);
            }
        }
        Some(bytes)
    }

    pub fn decode(image: bool, bytes: &[u8]) -> Option<Self> {
        if !image {
            if bytes.len() % 2 != 0 || bytes.len() > 4 * MAX_TEXT + 2 {
                return None;
            }
            let units = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|&unit| unit != 0);
            let text = char::decode_utf16(units)
                .collect::<Result<String, _>>()
                .ok()?;
            let text = text.replace("\r\n", "\n");
            return (text.len() <= MAX_TEXT).then_some(Self::Text(text));
        }
        if bytes.len() > MAX_PIXELS * 4 + 4096 {
            return None;
        }
        let header = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        let mut packed;
        let dib = if matches!(header, BITMAP_V4 | BITMAP_V5)
            && bytes.get(16..20)? == BI_BITFIELDS.to_le_bytes()
        {
            let pixels = bytes.get(header..)?;
            packed = Vec::with_capacity(BITMAP_V3 + pixels.len());
            packed.extend_from_slice(&(BITMAP_V3 as u32).to_le_bytes());
            packed.extend_from_slice(&bytes[4..BITMAP_V3]);
            packed.extend_from_slice(pixels);
            packed.as_slice()
        } else {
            bytes
        };
        let decoder = BmpDecoder::new_without_file_header(Cursor::new(dib)).ok()?;
        let (w, h) = decoder.dimensions();
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS as u64 {
            return None;
        }
        let rgba = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
        Some(Self::Image(ImageData {
            width: w as usize,
            height: h as usize,
            bytes: rgba.into_raw().into(),
        }))
    }
}
