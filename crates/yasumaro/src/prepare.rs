//! 送る前の下ごしらえ。
//!
//! 1. 形式を中身(先頭のバイト)で見分ける(PNG・JPEG・WebP だけ)
//! 2. 位置情報などのメタデータを消す。画素に手を入れないときは、画像を作り直さずに該当の部分だけを抜く
//!    (JPEG の APP1 Exif/XMP・APP13・COM、PNG の eXIf・tEXt・zTXt・iTXt・tIME、WebP の EXIF・XMP)。
//!    向き(EXIF の Orientation)が付いた画像は、向きを画素に反映してから作り直す(消すと横倒しで送られるため)
//! 3. 指定の矩形を黒で塗る(座標は向きを直したあとの元の画像の画素)
//! 4. 4 MB を超えるか、長い辺が `max_side` を超えるときだけ縮める
//!
//! 縮める基準: 4 MB に収めるために縮めるときも、長い辺は `min_side` より小さくしない。
//! 既定の 2240 は、サーバー側で縮められても細かい字が潰れにくい大きさ。そこまで縮めても収まらなければ誤りにする。

use std::io::Cursor;

use image::{
    DynamicImage, ImageFormat, ImageReader, RgbImage, imageops::FilterType, metadata::Orientation,
};
use sha2::{Digest, Sha256};

use crate::MAX_IMAGE_BYTES;
use crate::error::Error;

/// 塗りつぶす矩形 `[x0, y0, x1, y1]`(画素。x1・y1 は含まない)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl std::str::FromStr for Rect {
    type Err = String;
    /// `x0,y0,x1,y1`
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let v: Vec<u32> = s
            .split(',')
            .map(|x| x.trim().parse::<u32>())
            .collect::<Result<_, _>>()
            .map_err(|_| format!("矩形は x0,y0,x1,y1(0 以上の整数): {s}"))?;
        match v[..] {
            [x0, y0, x1, y1] if x1 > x0 && y1 > y0 => Ok(Rect { x0, y0, x1, y1 }),
            _ => Err(format!("矩形は x0,y0,x1,y1 で x1 > x0・y1 > y0: {s}")),
        }
    }
}

/// 下ごしらえの指定
#[derive(Debug, Clone)]
pub struct PrepareOptions {
    pub max_bytes: usize,
    /// 長い辺の上限(超えたら縮める)。`None` なら 4 MB を超えたときだけ縮める
    pub max_side: Option<u32>,
    /// 4 MB に収めるために縮めるときの、長い辺の下限
    pub min_side: u32,
    pub masks: Vec<Rect>,
}

impl Default for PrepareOptions {
    fn default() -> Self {
        PrepareOptions {
            max_bytes: MAX_IMAGE_BYTES,
            max_side: None,
            min_side: 2240,
            masks: Vec::new(),
        }
    }
}

/// 送るもの
#[derive(Debug, Clone)]
pub struct Prepared {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    /// `bytes` の SHA-256(16 進)。キャッシュの鍵
    pub sha256: String,
    /// 向きを直したあとの元の画像の大きさ
    pub orig_width: u32,
    pub orig_height: u32,
    /// 送る画像の大きさ
    pub width: u32,
    pub height: u32,
    /// 画素を作り直したか(縮めた・塗った・向きを直した)
    pub reencoded: bool,
}

impl Prepared {
    /// 送った画像の座標を元の画像の座標に直す倍率 (x, y)
    pub fn scale(&self) -> (f64, f64) {
        (
            self.orig_width as f64 / self.width as f64,
            self.orig_height as f64 / self.height as f64,
        )
    }
}

/// 中身から形式を見分ける
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::WebP)
    } else {
        None
    }
}

fn mime(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Png => "image/png",
        ImageFormat::WebP => "image/webp",
        _ => "image/jpeg",
    }
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// 下ごしらえをする
pub fn prepare(input: &[u8], opts: &PrepareOptions) -> Result<Prepared, Error> {
    let fmt = sniff(input).ok_or_else(|| Error::Image("PNG・JPEG・WebP だけを読める".into()))?;
    let bad = |e: image::ImageError| Error::Image(format!("画像を読めない: {e}"));
    let mut decoder = ImageReader::with_format(Cursor::new(input), fmt)
        .into_decoder()
        .map_err(bad)?;
    let orientation =
        image::ImageDecoder::orientation(&mut decoder).unwrap_or(Orientation::NoTransforms);
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    let rotated = matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let (ow, oh) = if rotated { (h, w) } else { (w, h) };

    let too_big_side = opts.max_side.is_some_and(|m| ow.max(oh) > m);
    let needs_pixels =
        !opts.masks.is_empty() || orientation != Orientation::NoTransforms || too_big_side;

    if !needs_pixels {
        let stripped = strip_metadata(input, fmt)?;
        if stripped.len() <= opts.max_bytes {
            return Ok(Prepared {
                sha256: sha256_hex(&stripped),
                bytes: stripped,
                content_type: mime(fmt),
                orig_width: ow,
                orig_height: oh,
                width: ow,
                height: oh,
                reencoded: false,
            });
        }
    }

    let mut img = DynamicImage::from_decoder(decoder).map_err(bad)?;
    img.apply_orientation(orientation);
    let mut rgb = flatten(img);
    for m in &opts.masks {
        fill(&mut rgb, m);
    }
    let mut side = ow.max(oh);
    if let Some(m) = opts.max_side {
        side = side.min(m);
    }
    // PNG で来て縮めないなら PNG のまま(文字の縁が滲まない)。それ以外は JPEG
    let mut try_png = fmt == ImageFormat::Png;
    let mut quality = 92u8;
    loop {
        let img = if side < ow.max(oh) {
            resize(&rgb, side)
        } else {
            rgb.clone()
        };
        let (iw, ih) = img.dimensions();
        let (bytes, ct) = if try_png {
            (encode_png(&img)?, "image/png")
        } else {
            (encode_jpeg(&img, quality)?, "image/jpeg")
        };
        if bytes.len() <= opts.max_bytes {
            return Ok(Prepared {
                sha256: sha256_hex(&bytes),
                bytes,
                content_type: ct,
                orig_width: ow,
                orig_height: oh,
                width: iw,
                height: ih,
                reencoded: true,
            });
        }
        // 小さくする順: PNG → JPEG 92 → 86 → 80 → 長い辺を 0.85 倍ずつ(min_side まで)
        if try_png {
            try_png = false;
        } else if quality > 80 {
            quality -= 6;
        } else if side > opts.min_side {
            side = ((side as f64 * 0.85) as u32).max(opts.min_side);
        } else {
            return Err(Error::Image(format!(
                "長い辺 {side} まで縮めても {:.1} MB あり、4 MB に収まらない(--min-side を下げれば縮められるが、文字が潰れやすくなる)",
                bytes.len() as f64 / 1048576.0
            )));
        }
    }
}

/// 透明な部分は白の上に重ねる(黒い字が透明の黒に溶けないように)
fn flatten(img: DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.into_rgb8();
    }
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    RgbImage::from_fn(w, h, |x, y| {
        let p = rgba.get_pixel(x, y).0;
        let a = p[3] as u32;
        let mix = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])])
    })
}

fn fill(img: &mut RgbImage, r: &Rect) {
    let (w, h) = img.dimensions();
    for y in r.y0.min(h)..r.y1.min(h) {
        for x in r.x0.min(w)..r.x1.min(w) {
            img.put_pixel(x, y, image::Rgb([0, 0, 0]));
        }
    }
}

fn resize(img: &RgbImage, side: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    let (nw, nh) = if w >= h {
        (
            side,
            ((h as f64 * side as f64 / w as f64).round() as u32).max(1),
        )
    } else {
        (
            ((w as f64 * side as f64 / h as f64).round() as u32).max(1),
            side,
        )
    };
    image::imageops::resize(img, nw, nh, FilterType::Lanczos3)
}

fn encode_png(img: &RgbImage) -> Result<Vec<u8>, Error> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .map_err(|e| Error::Image(e.to_string()))?;
    Ok(out.into_inner())
}

fn encode_jpeg(img: &RgbImage, q: u8) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q)
        .encode_image(img)
        .map_err(|e| Error::Image(e.to_string()))?;
    Ok(out)
}

/// 画素に触れずにメタデータを抜く
pub fn strip_metadata(b: &[u8], fmt: ImageFormat) -> Result<Vec<u8>, Error> {
    match fmt {
        ImageFormat::Jpeg => strip_jpeg(b),
        ImageFormat::Png => strip_png(b),
        ImageFormat::WebP => strip_webp(b),
        _ => Some(b.to_vec()),
    }
    .ok_or_else(|| Error::Image("画像の構造が壊れている".into()))
}

fn strip_jpeg(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xFF, 0xD8];
    let mut i = 2;
    loop {
        // 区切りの前の 0xFF の詰め物を飛ばす
        while *b.get(i)? == 0xFF && *b.get(i + 1)? == 0xFF {
            i += 1;
        }
        if *b.get(i)? != 0xFF {
            return None;
        }
        let marker = *b.get(i + 1)?;
        if marker == 0xDA {
            // SOS から後ろ(画素のデータ)はそのまま
            out.extend_from_slice(&b[i..]);
            return Some(out);
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            out.extend_from_slice(&b[i..i + 2]);
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([*b.get(i + 2)?, *b.get(i + 3)?]) as usize;
        let seg = b.get(i..i + 2 + len)?;
        let payload = &seg[4..];
        let drop = match marker {
            0xE1 => true,                                   // APP1: Exif・XMP
            0xED => true,                                   // APP13: Photoshop・IPTC
            0xFE => true,                                   // COM
            0xE2 => !payload.starts_with(b"ICC_PROFILE\0"), // APP2: 色の情報(ICC)だけ残す
            0xE3..=0xEC | 0xEF => true,                     // そのほかの APPn(機種ごとの情報)
            _ => false, // APP0(JFIF)・APP14(Adobe。色の変換に要る)・表など
        };
        if !drop {
            out.extend_from_slice(seg);
        }
        i += 2 + len;
    }
}

fn strip_png(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = b.get(..8)?.to_vec();
    let mut i = 8;
    while i < b.len() {
        let len = u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize;
        let ty = b.get(i + 4..i + 8)?;
        let chunk = b.get(i..i + 12 + len)?;
        if !matches!(ty, b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME") {
            out.extend_from_slice(chunk);
        }
        i += 12 + len;
        if ty == b"IEND" {
            break;
        }
    }
    Some(out)
}

fn strip_webp(b: &[u8]) -> Option<Vec<u8>> {
    let mut body = b"WEBP".to_vec();
    let mut i = 12;
    while i + 8 <= b.len() {
        let ty = b.get(i..i + 4)?;
        let len = u32::from_le_bytes(b.get(i + 4..i + 8)?.try_into().ok()?) as usize;
        let padded = len + (len & 1);
        let chunk = b.get(i..(i + 8 + padded).min(b.len()))?;
        match ty {
            b"EXIF" | b"XMP " => {}
            b"VP8X" => {
                let mut c = chunk.to_vec();
                // 中身の印から EXIF(0x08)と XMP(0x04)を外す
                *c.get_mut(8)? &= !(0x08 | 0x04);
                body.extend_from_slice(&c);
            }
            _ => body.extend_from_slice(chunk),
        }
        i += 8 + padded;
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy(w: u32, h: u32) -> RgbImage {
        // 縮みにくい画像(擬似乱数の点)
        let mut s: u32 = 12345;
        RgbImage::from_fn(w, h, |_, _| {
            s = s.wrapping_mul(1103515245).wrapping_add(12345);
            let v = (s >> 16) as u8;
            image::Rgb([v, v.wrapping_mul(3), v.wrapping_mul(7)])
        })
    }

    fn jpeg_with_exif(img: &RgbImage, orientation: Option<u16>) -> Vec<u8> {
        let base = encode_jpeg(img, 90).unwrap();
        // APP1 Exif(II、IFD0 に Orientation と GPS の印 0x8825 を入れる)と COM を SOI の直後に差し込む
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        let entries: Vec<(u16, u16, u32, u32)> = {
            let mut v = vec![(0x8825u16, 4u16, 1u32, 0u32)];
            if let Some(o) = orientation {
                v.insert(0, (0x0112, 3, 1, o as u32));
            }
            v
        };
        tiff.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, ty, n, val) in entries {
            tiff.extend_from_slice(&tag.to_le_bytes());
            tiff.extend_from_slice(&ty.to_le_bytes());
            tiff.extend_from_slice(&n.to_le_bytes());
            tiff.extend_from_slice(&val.to_le_bytes());
        }
        tiff.extend_from_slice(&0u32.to_le_bytes());
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x07]);
        out.extend_from_slice(b"GPS!\0");
        out.extend_from_slice(&base[2..]);
        out
    }

    #[test]
    fn rect_parses() {
        assert_eq!(
            "1,2,30,40".parse::<Rect>().unwrap(),
            Rect {
                x0: 1,
                y0: 2,
                x1: 30,
                y1: 40
            }
        );
        assert!("1,2,3".parse::<Rect>().is_err());
        assert!("5,5,5,9".parse::<Rect>().is_err());
    }

    #[test]
    fn sniffs_by_content_not_name() {
        assert_eq!(
            sniff(&encode_png(&noisy(4, 4)).unwrap()),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            sniff(&encode_jpeg(&noisy(4, 4), 80).unwrap()),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(sniff(b"GIF89a...."), None);
        assert!(matches!(
            prepare(b"%PDF-1.7", &PrepareOptions::default()),
            Err(Error::Image(_))
        ));
    }

    #[test]
    fn jpeg_exif_is_stripped_without_reencoding() {
        let src = jpeg_with_exif(&noisy(64, 48), None);
        assert!(src.windows(4).any(|w| w == b"Exif"));
        let p = prepare(&src, &PrepareOptions::default()).unwrap();
        assert!(!p.reencoded);
        assert!(!p.bytes.windows(4).any(|w| w == b"Exif"));
        assert!(!p.bytes.windows(4).any(|w| w == b"GPS!"));
        // 画素のデータ(SOS から後ろ)は同じ
        let sos = |b: &[u8]| b.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
        assert_eq!(&p.bytes[sos(&p.bytes)..], &src[sos(&src)..]);
        assert_eq!((p.width, p.height), (64, 48));
        image::load_from_memory(&p.bytes).unwrap();
    }

    #[test]
    fn orientation_is_applied_then_stripped() {
        // Orientation 6 = 時計回りに 90 度回して見る画像
        let src = jpeg_with_exif(&noisy(64, 48), Some(6));
        let p = prepare(&src, &PrepareOptions::default()).unwrap();
        assert!(p.reencoded);
        assert_eq!((p.width, p.height), (48, 64));
        assert!(!p.bytes.windows(4).any(|w| w == b"Exif"));
    }

    #[test]
    fn png_text_chunks_are_stripped() {
        let png = encode_png(&noisy(8, 8)).unwrap();
        // IHDR の後ろに tEXt を差し込む
        let mut chunk = Vec::new();
        let data = b"Comment\0lat=35.6";
        chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
        chunk.extend_from_slice(b"tEXt");
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&[0, 0, 0, 0]);
        let mut src = png[..33].to_vec();
        src.extend_from_slice(&chunk);
        src.extend_from_slice(&png[33..]);
        let p = prepare(&src, &PrepareOptions::default()).unwrap();
        assert!(!p.reencoded);
        assert_eq!(p.bytes, png);
    }

    #[test]
    fn webp_exif_is_stripped() {
        let mut body = b"WEBP".to_vec();
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&10u32.to_le_bytes());
        body.extend_from_slice(&[0x08 | 0x04, 0, 0, 0, 7, 0, 0, 7, 0, 0]);
        body.extend_from_slice(b"EXIF");
        body.extend_from_slice(&3u32.to_le_bytes());
        body.extend_from_slice(b"abc\0");
        body.extend_from_slice(b"VP8L");
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(b"zz");
        let mut src = b"RIFF".to_vec();
        src.extend_from_slice(&(body.len() as u32).to_le_bytes());
        src.extend_from_slice(&body);
        let out = strip_webp(&src).unwrap();
        assert!(!out.windows(4).any(|w| w == b"EXIF"));
        assert_eq!(out[20] & 0x0C, 0);
        assert_eq!(
            u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize,
            out.len() - 8
        );
    }

    #[test]
    fn masks_are_filled_black() {
        let img = RgbImage::from_pixel(40, 20, image::Rgb([255, 255, 255]));
        let src = encode_png(&img).unwrap();
        let opts = PrepareOptions {
            masks: vec![Rect {
                x0: 5,
                y0: 5,
                x1: 15,
                y1: 10,
            }],
            ..Default::default()
        };
        let p = prepare(&src, &opts).unwrap();
        assert!(p.reencoded);
        assert_eq!(p.content_type, "image/png");
        let out = image::load_from_memory(&p.bytes).unwrap().into_rgb8();
        assert_eq!(out.get_pixel(5, 5).0, [0, 0, 0]);
        assert_eq!(out.get_pixel(14, 9).0, [0, 0, 0]);
        assert_eq!(out.get_pixel(15, 9).0, [255, 255, 255]);
        assert_eq!(out.get_pixel(4, 5).0, [255, 255, 255]);
    }

    #[test]
    fn big_image_shrinks_to_fit_but_not_below_min_side() {
        let src = encode_png(&noisy(3000, 2000)).unwrap();
        assert!(src.len() > 4 * 1024 * 1024);
        let p = prepare(&src, &PrepareOptions::default()).unwrap();
        assert!(p.bytes.len() <= 4 * 1024 * 1024);
        assert!(p.width.max(p.height) >= 2240);
        assert_eq!((p.orig_width, p.orig_height), (3000, 2000));

        // 上限を小さくすると、min_side までしか縮めずに誤りにする
        let tight = PrepareOptions {
            max_bytes: 200_000,
            ..Default::default()
        };
        let e = prepare(&src, &tight).unwrap_err();
        assert!(e.to_string().contains("収まらない"), "{e}");
    }

    #[test]
    fn max_side_downscales_and_reports_scale() {
        let src = encode_jpeg(&noisy(1000, 500), 85).unwrap();
        let p = prepare(
            &src,
            &PrepareOptions {
                max_side: Some(500),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((p.width, p.height), (500, 250));
        assert_eq!(p.scale(), (2.0, 2.0));
    }

    #[test]
    fn alpha_is_flattened_on_white() {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        let opts = PrepareOptions {
            masks: vec![Rect {
                x0: 0,
                y0: 0,
                x1: 1,
                y1: 1,
            }],
            ..Default::default()
        };
        let p = prepare(&out.into_inner(), &opts).unwrap();
        let rgb = image::load_from_memory(&p.bytes).unwrap().into_rgb8();
        assert_eq!(rgb.get_pixel(3, 3).0, [255, 255, 255]);
    }
}
