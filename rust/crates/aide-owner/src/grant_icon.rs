//! `grant_icon.go`: the icon an agent's grant shows (工单 #83).

use std::io::Cursor;
use std::sync::LazyLock;

use connectrpc::ErrorCode;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ImageFormat, ImageReader};
use regex::Regex;

/// `grantIcons`: the values a grant's client_icon takes: "" its app's (the
/// default), "letter", "image", "app:<logo id>", or "bot:<shape>:<colour>",
/// the animated character's look (工单 #83, packages/core avatar.ts).
static GRANT_ICONS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(|letter|image|app:[a-z0-9-]{1,32}|bot:[a-z]{1,16}:[a-z]{1,16})$").unwrap());

/// Whether icon is a value a grant's client_icon takes.
pub fn is_grant_icon(icon: &str) -> bool {
    GRANT_ICONS.is_match(icon)
}

/// The most an icon picture may weigh, before and after it is re-encoded.
const MAX: usize = 64 << 10;

/// `grantImage`: checks an icon picture and re-encodes it, so only its
/// pixels go into the grant (no metadata, no trailing bytes): a square PNG
/// or JPEG of 16 to 256 px. A PNG is written at the best compression, a
/// JPEG at quality 88, as Go writes them (the bytes are this encoder's).
pub fn grant_image(b: &[u8]) -> crate::Result<Vec<u8>> {
    let bad = |msg: &str| Err(crate::Error::new(ErrorCode::InvalidArgument, msg));
    if b.len() > MAX {
        return bad("the picture is over 64 KB");
    }
    // image.DecodeConfig: the format, by its first bytes, and the size.
    let format = match image::guess_format(b) {
        Ok(f @ (ImageFormat::Png | ImageFormat::Jpeg)) => f,
        _ => return bad("the picture is not a PNG or JPEG"),
    };
    let reader = || ImageReader::with_format(Cursor::new(b), format);
    let Ok((w, h)) = reader().into_dimensions() else { return bad("the picture is not a PNG or JPEG") };
    if w != h || !(16..=256).contains(&w) {
        return bad("the picture must be square, 16 to 256 px");
    }
    let Ok(img) = reader().decode() else { return bad("the picture is not a PNG or JPEG") };
    let mut out = Vec::new();
    let r = if format == ImageFormat::Png {
        img.write_with_encoder(PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::Adaptive))
    } else {
        // Go's jpeg.Encode keeps a gray picture gray, and writes any other
        // in colour.
        let img = match img {
            DynamicImage::ImageLuma8(_) => img,
            DynamicImage::ImageLuma16(_) | DynamicImage::ImageLumaA8(_) | DynamicImage::ImageLumaA16(_) => {
                DynamicImage::ImageLuma8(img.to_luma8())
            }
            _ => DynamicImage::ImageRgb8(img.to_rgb8()),
        };
        img.write_with_encoder(JpegEncoder::new_with_quality(&mut out, 88))
    };
    r.map_err(crate::plain)?;
    if out.len() > MAX {
        return bad("the picture is over 64 KB");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn enc(w: u32, h: u32, format: ImageFormat) -> Vec<u8> {
        let mut img = RgbaImage::new(w, h);
        for (i, p) in img.as_mut().iter_mut().enumerate() {
            *p = i as u8;
        }
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        let img = if format == ImageFormat::Jpeg {
            DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(img).to_rgb8())
        } else {
            DynamicImage::ImageRgba8(img)
        };
        let mut b = Vec::new();
        if format == ImageFormat::Png {
            img.write_with_encoder(PngEncoder::new_with_quality(&mut b, CompressionType::Best, FilterType::Adaptive))
        } else {
            img.write_with_encoder(JpegEncoder::new_with_quality(&mut b, 75))
        }
        .unwrap();
        b
    }

    /// TestGrantImage.
    #[test]
    fn grant_image_takes_the_pixels_only() {
        // Only the pixels go in: bytes after the image are dropped.
        let mut input = enc(128, 128, ImageFormat::Png);
        input.extend_from_slice(b"GPS 31.2N 121.5E");
        let out = grant_image(&input).expect("a PNG with trailing bytes");
        assert!(!out.windows(3).any(|w| w == b"GPS"));
        let m = image::load_from_memory(&out).unwrap();
        assert_eq!((image::guess_format(&out).unwrap(), m.width()), (ImageFormat::Png, 128));
        let out = grant_image(&enc(96, 96, ImageFormat::Jpeg)).expect("a JPEG stays a JPEG");
        assert!(out.starts_with(&[0xff, 0xd8]));
        for (name, b, msg) in [
            ("not square", enc(128, 100, ImageFormat::Png), "the picture must be square, 16 to 256 px"),
            ("too big", enc(300, 300, ImageFormat::Png), "the picture must be square, 16 to 256 px"),
            ("too small", enc(8, 8, ImageFormat::Png), "the picture must be square, 16 to 256 px"),
            ("svg", br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec(), "the picture is not a PNG or JPEG"),
            ("over 64 KB", vec![0; 65 << 10], "the picture is over 64 KB"),
        ] {
            let e = grant_image(&b).expect_err(name);
            assert_eq!((e.code, crate::text(&e).as_str()), (ErrorCode::InvalidArgument, msg), "{name}");
        }
        for (icon, ok) in [
            ("", true),
            ("letter", true),
            ("image", true),
            ("app:grokbot", true),
            ("app:", false),
            ("app:Grok Bot", false),
            ("grokbot", false),
            ("bot:star:cyan", true),
            ("bot:star", false),
            ("bot:Star:cyan", false),
        ] {
            assert_eq!(is_grant_icon(icon), ok, "icon {icon:?}");
        }
    }
}
