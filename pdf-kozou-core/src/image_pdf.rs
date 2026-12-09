// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/image_pdf.rs
//
// 画像ファイル (JPEG / PNG) を、純 Rust (lopdf + image) で 1 ページの PDF にする。
// MuPDF を使わないので、PDF 操作が lopdf・描画が hayro のとき、画像を追加しても
// MuPDF へフォールバックしない。
//
// MuPDF (kozou_convert_to_pdf) と合わせた規則:
//   - 解像度が分からない画像は 96dpi として、ページ寸法 (pt) = 画素数 × 72 / dpi
//     (JPEG は JFIF の密度、PNG は pHYs を読む)
//   - ページサイズ固定 (fit) のときは、縦横比を保って中央に収める。
//     auto_orient なら画像の縦横に合わせてページの縦横を入れ替える
//   - JPEG の EXIF の向き (1〜8) は、配置行列で表示向きに直す (画素は変えない)
//
// JPEG は再圧縮せず、そのまま DCTDecode として埋め込む (8bit のグレー・RGB のベースライン/
// プログレッシブのみ。CMYK・12bit・算術符号化などは Err)。
// PNG は画素を復号して Flate で埋め込む。アルファは SMask にする。
// 扱えないものは Err を返すので、呼び出し側は MuPDF に任せられる。

use lopdf::{Document, Object, Stream, dictionary};

/// 解像度が分からない画像の既定値 (MuPDF と同じ)
const DEFAULT_DPI: f32 = 96.0;

/// ページサイズの固定指定 (pt)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageFit {
    pub page_w_pt: f32,
    pub page_h_pt: f32,
    /// true: 画像の縦横に合わせてページの縦横を入れ替える
    pub auto_orient: bool,
}

impl PageFit {
    /// 幅・高さが両方とも正のときだけ固定指定になる
    pub fn new(w: Option<f32>, h: Option<f32>, auto_orient: bool) -> Option<Self> {
        match (w, h) {
            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(PageFit {
                page_w_pt: w,
                page_h_pt: h,
                auto_orient,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Jpeg,
    Png,
}

fn sniff(data: &[u8]) -> Option<Kind> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Kind::Jpeg)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Kind::Png)
    } else {
        None
    }
}

/// この処理で扱える画像 (JPEG / PNG) の中身か
pub fn looks_like_image(data: &[u8]) -> bool {
    sniff(data).is_some()
}

/// 拡張子が、この処理で扱える画像 (jpg / jpeg / png) か
pub fn is_supported_ext(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            e.eq_ignore_ascii_case("jpg")
                || e.eq_ignore_ascii_case("jpeg")
                || e.eq_ignore_ascii_case("png")
        })
        .unwrap_or(false)
}

/// 取り込んだ画像の情報
#[derive(Debug)]
struct Decoded {
    /// 画素数 (保存されている向きのまま)
    w: u32,
    h: u32,
    dpi_x: f32,
    dpi_y: f32,
    /// EXIF の向き (1〜8)
    orientation: u8,
    /// 画像 XObject (SMask の参照は後で入れる)
    image: Stream,
    /// アルファのある画像の SMask
    smask: Option<Stream>,
}

fn valid_dpi(v: f32) -> Option<f32> {
    (v.is_finite() && v >= 1.0).then_some(v)
}

// ── JPEG ─────────────────────────────────────────────────────────────────────

fn be16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]))
}

/// EXIF (APP1 "Exif\0\0" の中身。TIFF ヘッダから) の向き。無い・不正なら 1
fn exif_orientation(tiff: &[u8]) -> u8 {
    fn parse(t: &[u8]) -> Option<u8> {
        let le = match t.get(0..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let u16_at = |i: usize| -> Option<u16> {
            let b = [*t.get(i)?, *t.get(i + 1)?];
            Some(if le {
                u16::from_le_bytes(b)
            } else {
                u16::from_be_bytes(b)
            })
        };
        let u32_at = |i: usize| -> Option<u32> {
            let b = [*t.get(i)?, *t.get(i + 1)?, *t.get(i + 2)?, *t.get(i + 3)?];
            Some(if le {
                u32::from_le_bytes(b)
            } else {
                u32::from_be_bytes(b)
            })
        };
        if u16_at(2)? != 42 {
            return None;
        }
        let ifd = usize::try_from(u32_at(4)?).ok()?;
        let n = usize::from(u16_at(ifd)?);
        for k in 0..n {
            let e = ifd.checked_add(2)?.checked_add(k.checked_mul(12)?)?;
            if u16_at(e)? == 0x0112 {
                // 型 SHORT (3)・個数 1 のとき、値は項目の先頭 2 バイト
                let v = u16_at(e + 8)?;
                return (1..=8).contains(&v).then_some(v as u8);
            }
        }
        None
    }
    parse(tiff).unwrap_or(1)
}

fn decode_jpeg(data: &[u8]) -> Result<Decoded, String> {
    let mut i = 2usize;
    let mut dpi: Option<(f32, f32)> = None;
    let mut orientation = 1u8;
    let mut sof: Option<(u8, u32, u32, u8, u8)> = None; // (marker, w, h, comps, precision)
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            return Err("invalid JPEG marker".into());
        }
        let m = data[i + 1];
        if m == 0xFF {
            i += 1; // 詰め物
            continue;
        }
        if m == 0xD8 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
            i += 2;
            continue;
        }
        if m == 0xD9 || m == 0xDA {
            break; // EOI / SOS: 以降は画素データ
        }
        let len = usize::from(be16(data, i + 2).ok_or("truncated JPEG")?);
        if len < 2 || i + 2 + len > data.len() {
            return Err("truncated JPEG segment".into());
        }
        let seg = &data[i + 4..i + 2 + len];
        match m {
            0xE0 if seg.len() >= 12 && seg.starts_with(b"JFIF\0") => {
                let (units, xd, yd) = (seg[7], be16(seg, 8), be16(seg, 10));
                if let (Some(xd), Some(yd)) = (xd, yd) {
                    let k = match units {
                        1 => 1.0,  // dots per inch
                        2 => 2.54, // dots per cm
                        _ => 0.0,  // 縦横比だけ
                    };
                    if k > 0.0
                        && let (Some(x), Some(y)) =
                            (valid_dpi(f32::from(xd) * k), valid_dpi(f32::from(yd) * k))
                    {
                        dpi = Some((x, y));
                    }
                }
            }
            0xE1 if seg.starts_with(b"Exif\0\0") => {
                orientation = exif_orientation(&seg[6..]);
            }
            0xC0..=0xCF if !matches!(m, 0xC4 | 0xC8 | 0xCC) => {
                if seg.len() < 6 {
                    return Err("invalid JPEG SOF".into());
                }
                let h = u32::from(be16(seg, 1).unwrap_or(0));
                let w = u32::from(be16(seg, 3).unwrap_or(0));
                sof = Some((m, w, h, seg[5], seg[0]));
                break;
            }
            _ => {}
        }
        i += 2 + len;
    }
    let (marker, w, h, comps, precision) = sof.ok_or("JPEG without SOF")?;
    if !matches!(marker, 0xC0..=0xC2) {
        return Err(format!("unsupported JPEG type (SOF 0x{marker:02X})"));
    }
    if precision != 8 {
        return Err(format!("unsupported JPEG precision {precision}"));
    }
    if w == 0 || h == 0 {
        return Err("JPEG with zero size".into());
    }
    let cs = match comps {
        1 => "DeviceGray",
        3 => "DeviceRGB",
        n => return Err(format!("unsupported JPEG components: {n}")),
    };
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => i64::from(w),
        "Height" => i64::from(h),
        "ColorSpace" => cs,
        "BitsPerComponent" => 8,
        "Filter" => "DCTDecode",
    };
    let (dx, dy) = dpi.unwrap_or((DEFAULT_DPI, DEFAULT_DPI));
    Ok(Decoded {
        w,
        h,
        dpi_x: dx,
        dpi_y: dy,
        orientation,
        image: Stream::new(dict, data.to_vec()),
        smask: None,
    })
}

// ── PNG ──────────────────────────────────────────────────────────────────────

/// pHYs チャンクの解像度 (dpi)。単位がメートルのときだけ
fn png_dpi(data: &[u8]) -> Option<(f32, f32)> {
    let mut i = 8usize;
    while i + 8 <= data.len() {
        let len = usize::try_from(u32::from_be_bytes(data[i..i + 4].try_into().ok()?)).ok()?;
        let kind = &data[i + 4..i + 8];
        let body = i.checked_add(8)?;
        if kind == b"pHYs" {
            let b = data.get(body..body.checked_add(9)?)?;
            if b[8] != 1 {
                return None;
            }
            let x = u32::from_be_bytes(b[0..4].try_into().ok()?) as f32 * 0.0254;
            let y = u32::from_be_bytes(b[4..8].try_into().ok()?) as f32 * 0.0254;
            return Some((valid_dpi(x)?, valid_dpi(y)?));
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return None; // pHYs は IDAT より前
        }
        i = body.checked_add(len)?.checked_add(4)?;
    }
    None
}

fn zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;
    let mut enc = ZlibEncoder::new(
        Vec::with_capacity(data.len() / 2 + 64),
        Compression::default(),
    );
    enc.write_all(data).map_err(|e| e.to_string())?;
    enc.finish().map_err(|e| e.to_string())
}

fn flate_image(w: u32, h: u32, cs: &str, raw: &[u8]) -> Result<Stream, String> {
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => i64::from(w),
        "Height" => i64::from(h),
        "ColorSpace" => cs,
        "BitsPerComponent" => 8,
        "Filter" => "FlateDecode",
    };
    Ok(Stream::new(dict, zlib(raw)?))
}

fn decode_png(data: &[u8]) -> Result<Decoded, String> {
    let img = image::load_from_memory_with_format(data, image::ImageFormat::Png)
        .map_err(|e| format!("PNG decode: {e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("PNG with zero size".into());
    }
    use image::DynamicImage as D;
    let (image, smask) = match img {
        D::ImageLuma8(_) | D::ImageLuma16(_) => (
            flate_image(w, h, "DeviceGray", img.to_luma8().as_raw())?,
            None,
        ),
        D::ImageLumaA8(_) | D::ImageLumaA16(_) => {
            let la = img.to_luma_alpha8();
            let px = la.as_raw();
            let (mut g, mut a) = (
                Vec::with_capacity(px.len() / 2),
                Vec::with_capacity(px.len() / 2),
            );
            for p in px.as_chunks::<2>().0.iter() {
                g.push(p[0]);
                a.push(p[1]);
            }
            (
                flate_image(w, h, "DeviceGray", &g)?,
                Some(flate_image(w, h, "DeviceGray", &a)?),
            )
        }
        D::ImageRgb8(_) | D::ImageRgb16(_) | D::ImageRgb32F(_) => (
            flate_image(w, h, "DeviceRGB", img.to_rgb8().as_raw())?,
            None,
        ),
        _ => {
            let rgba = img.to_rgba8();
            let px = rgba.as_raw();
            let n = px.len() / 4;
            let (mut c, mut a) = (Vec::with_capacity(n * 3), Vec::with_capacity(n));
            for p in px.as_chunks::<4>().0.iter() {
                c.extend_from_slice(&p[..3]);
                a.push(p[3]);
            }
            let opaque = a.iter().all(|&v| v == 255);
            (
                flate_image(w, h, "DeviceRGB", &c)?,
                (!opaque)
                    .then(|| flate_image(w, h, "DeviceGray", &a))
                    .transpose()?,
            )
        }
    };
    let (dx, dy) = png_dpi(data).unwrap_or((DEFAULT_DPI, DEFAULT_DPI));
    Ok(Decoded {
        w,
        h,
        dpi_x: dx,
        dpi_y: dy,
        orientation: 1,
        image,
        smask,
    })
}

// ── 配置 ─────────────────────────────────────────────────────────────────────

type M = [f32; 6];

/// PDF の行列の積 (a を先に適用し、次に b)
fn mul(a: M, b: M) -> M {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// 保存されている向きの単位正方形を、EXIF の向きで表示向きの単位正方形へ移す行列
fn orientation_matrix(o: u8) -> M {
    match o {
        2 => [-1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
        3 => [-1.0, 0.0, 0.0, -1.0, 1.0, 1.0],
        4 => [1.0, 0.0, 0.0, -1.0, 0.0, 1.0],
        5 => [0.0, -1.0, -1.0, 0.0, 1.0, 1.0],
        6 => [0.0, -1.0, 1.0, 0.0, 0.0, 1.0],
        7 => [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
        8 => [0.0, 1.0, -1.0, 0.0, 1.0, 0.0],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

/// (ページ幅, ページ高さ, 画像を置く行列)
fn layout(d: &Decoded, fit: Option<PageFit>) -> (f32, f32, M) {
    let mut sw = d.w as f32 * 72.0 / d.dpi_x;
    let mut sh = d.h as f32 * 72.0 / d.dpi_y;
    if d.orientation >= 5 {
        std::mem::swap(&mut sw, &mut sh);
    }
    let (pw, ph, dw, dh, ox, oy) = match fit {
        None => (sw, sh, sw, sh, 0.0, 0.0),
        Some(f) => {
            let (mut tw, mut th) = (f.page_w_pt, f.page_h_pt);
            if f.auto_orient && (sw > sh) != (tw > th) {
                std::mem::swap(&mut tw, &mut th);
            }
            let s = (tw / sw).min(th / sh);
            let (dw, dh) = (sw * s, sh * s);
            (tw, th, dw, dh, (tw - dw) * 0.5, (th - dh) * 0.5)
        }
    };
    let m = mul(
        orientation_matrix(d.orientation),
        [dw, 0.0, 0.0, dh, ox, oy],
    );
    (pw, ph, m)
}

fn build(d: Decoded, fit: Option<PageFit>) -> Result<Document, String> {
    let (pw, ph, m) = layout(&d, fit);
    if !(pw.is_finite() && ph.is_finite() && pw > 0.0 && ph > 0.0) {
        return Err("invalid page size".into());
    }
    let mut doc = Document::with_version("1.5");
    let mut image = d.image;
    if let Some(sm) = d.smask {
        let sid = doc.add_object(sm);
        image.dict.set("SMask", Object::Reference(sid));
    }
    let image_id = doc.add_object(image);
    let content = format!(
        "q {:.6} {:.6} {:.6} {:.6} {:.6} {:.6} cm /Im0 Do Q\n",
        m[0], m[1], m[2], m[3], m[4], m[5]
    );
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), pw.into(), ph.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Im0" => image_id },
        },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }
        .into(),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    Ok(doc)
}

/// 画像のバイト列を 1 ページの PDF (lopdf のドキュメント) にする。
pub fn image_bytes_to_document(data: &[u8], fit: Option<PageFit>) -> Result<Document, String> {
    let d = match sniff(data).ok_or("not a supported image (JPEG/PNG)")? {
        Kind::Jpeg => decode_jpeg(data)?,
        Kind::Png => decode_png(data)?,
    };
    build(d, fit)
}

/// 画像のバイト列を 1 ページの PDF のバイト列にする (描画用)。
pub fn image_bytes_to_pdf(data: &[u8], fit: Option<PageFit>) -> Result<Vec<u8>, String> {
    let mut doc = image_bytes_to_document(data, fit)?;
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// 画像ファイルを 1 ページの PDF にして書き出す。
pub fn convert_file(input: &str, output: &str, fit: Option<PageFit>) -> Result<(), String> {
    let data = std::fs::read(input).map_err(|e| format!("read: {e}"))?;
    let mut doc = image_bytes_to_document(&data, fit)?;
    doc.save(output).map_err(|e| format!("write: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageEncoder, codecs::jpeg::JpegEncoder, codecs::png::PngEncoder};

    fn png(w: u32, h: u32, color: image::ExtendedColorType, px: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(px, w, h, color)
            .unwrap();
        out
    }

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let px = vec![128u8; (w * h * 3) as usize];
        let mut out = Vec::new();
        JpegEncoder::new(&mut out)
            .write_image(&px, w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    /// JPEG に APP1 (EXIF の向きだけ) を SOI の直後へ差し込む
    fn with_exif(jpg: &[u8], orientation: u16, be: bool) -> Vec<u8> {
        let mut t = Vec::new();
        t.extend_from_slice(if be { b"MM" } else { b"II" });
        let w16 = |v: u16| if be { v.to_be_bytes() } else { v.to_le_bytes() };
        let w32 = |v: u32| if be { v.to_be_bytes() } else { v.to_le_bytes() };
        t.extend_from_slice(&w16(42));
        t.extend_from_slice(&w32(8));
        t.extend_from_slice(&w16(1));
        t.extend_from_slice(&w16(0x0112));
        t.extend_from_slice(&w16(3));
        t.extend_from_slice(&w32(1));
        t.extend_from_slice(&w16(orientation));
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&w32(0));
        let mut seg = b"Exif\0\0".to_vec();
        seg.extend_from_slice(&t);
        let mut out = jpg[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((seg.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&seg);
        out.extend_from_slice(&jpg[2..]);
        out
    }

    fn page_info(doc: &Document) -> (Vec<f32>, String) {
        let pages = doc.get_pages();
        assert_eq!(pages.len(), 1);
        let pid = *pages.values().next().unwrap();
        let page = doc.get_dictionary(pid).unwrap();
        let mb: Vec<f32> = page
            .get(b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o.as_float().unwrap())
            .collect();
        let c = doc.get_page_content(pid);
        (mb, String::from_utf8(c).unwrap())
    }

    fn cm(content: &str) -> Vec<f32> {
        content
            .split_whitespace()
            .skip(1)
            .take(6)
            .map(|v| v.parse().unwrap())
            .collect()
    }

    fn reload(doc: Document) -> Document {
        let mut d = doc;
        let mut buf = Vec::new();
        d.save_to(&mut buf).unwrap();
        Document::load_mem(&buf).unwrap()
    }

    #[test]
    fn jpeg_is_embedded_as_is_at_96dpi() {
        let j = jpeg(192, 96);
        let doc = reload(image_bytes_to_document(&j, None).unwrap());
        let (mb, c) = page_info(&doc);
        assert_eq!(mb, vec![0.0, 0.0, 144.0, 72.0]); // 192px @96dpi = 144pt
        assert_eq!(cm(&c), vec![144.0, 0.0, 0.0, 72.0, 0.0, 0.0]);
        let stream = doc
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .find(|s| s.dict.get(b"Subtype").ok().and_then(|v| v.as_name().ok()) == Some(b"Image"))
            .unwrap();
        assert_eq!(stream.content, j);
        assert_eq!(
            stream.dict.get(b"Filter").unwrap().as_name().unwrap(),
            b"DCTDecode"
        );
    }

    #[test]
    fn png_rgb_roundtrip_and_alpha_smask() {
        let rgb: Vec<u8> = (0..4 * 2 * 3).map(|i| i as u8 * 7).collect();
        let doc = reload(
            image_bytes_to_document(&png(4, 2, image::ExtendedColorType::Rgb8, &rgb), None)
                .unwrap(),
        );
        let img = doc
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .find(|s| s.dict.has(b"Width"))
            .unwrap();
        assert!(!img.dict.has(b"SMask"));
        assert_eq!(img.decompressed_content().unwrap(), rgb);

        let rgba: Vec<u8> = (0..4 * 2)
            .flat_map(|i| [10, 20, 30, if i == 0 { 0 } else { 255 }])
            .collect();
        let doc = reload(
            image_bytes_to_document(&png(4, 2, image::ExtendedColorType::Rgba8, &rgba), None)
                .unwrap(),
        );
        let img = doc
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .find(|s| s.dict.has(b"SMask"))
            .unwrap();
        let sm = doc
            .get_object(img.dict.get(b"SMask").unwrap().as_reference().unwrap())
            .unwrap()
            .as_stream()
            .unwrap();
        let a = sm.decompressed_content().unwrap();
        assert_eq!(a[0], 0);
        assert!(a[1..].iter().all(|&v| v == 255));

        // 完全に不透明なら SMask を付けない
        let opaque: Vec<u8> = (0..8).flat_map(|_| [1, 2, 3, 255]).collect();
        let doc = reload(
            image_bytes_to_document(&png(4, 2, image::ExtendedColorType::Rgba8, &opaque), None)
                .unwrap(),
        );
        assert!(
            !doc.objects
                .values()
                .filter_map(|o| o.as_stream().ok())
                .any(|s| s.dict.has(b"SMask"))
        );
    }

    #[test]
    fn png_gray_and_gray_alpha() {
        let g = [0u8, 64, 128, 255];
        let doc = reload(
            image_bytes_to_document(&png(2, 2, image::ExtendedColorType::L8, &g), None).unwrap(),
        );
        let img = doc
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .find(|s| s.dict.has(b"Width"))
            .unwrap();
        assert_eq!(
            img.dict.get(b"ColorSpace").unwrap().as_name().unwrap(),
            b"DeviceGray"
        );
        assert_eq!(img.decompressed_content().unwrap(), g);
        let ga = [10u8, 255, 20, 0, 30, 255, 40, 255];
        let doc = reload(
            image_bytes_to_document(&png(2, 2, image::ExtendedColorType::La8, &ga), None).unwrap(),
        );
        assert!(
            doc.objects
                .values()
                .filter_map(|o| o.as_stream().ok())
                .any(|s| s.dict.has(b"SMask"))
        );
    }

    #[test]
    fn png_phys_sets_page_size() {
        let mut p = png(
            300,
            150,
            image::ExtendedColorType::L8,
            &vec![0u8; 300 * 150],
        );
        // IHDR (25 バイト) の直後に pHYs (300dpi = 11811 ppm, 単位 = メートル) を差し込む
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&9u32.to_be_bytes());
        chunk.extend_from_slice(b"pHYs");
        let mut body = Vec::new();
        body.extend_from_slice(&11811u32.to_be_bytes());
        body.extend_from_slice(&11811u32.to_be_bytes());
        body.push(1);
        chunk.extend_from_slice(&body);
        chunk.extend_from_slice(&[0, 0, 0, 0]); // CRC (読み飛ばすので不問)
        p.splice(33..33, chunk);
        let (dx, dy) = png_dpi(&p).unwrap();
        assert!((dx - 300.0).abs() < 0.1 && (dy - 300.0).abs() < 0.1);
    }

    #[test]
    fn fit_centers_and_auto_orient_swaps() {
        let j = jpeg(200, 100); // 150x75pt、横長
        let fit = PageFit::new(Some(595.0), Some(842.0), false).unwrap();
        let (mb, c) = page_info(&image_bytes_to_document(&j, Some(fit)).unwrap());
        assert_eq!(mb, vec![0.0, 0.0, 595.0, 842.0]);
        let m = cm(&c);
        assert!((m[0] - 595.0).abs() < 1e-2 && (m[3] - 297.5).abs() < 1e-2);
        assert!(m[4].abs() < 1e-2 && (m[5] - (842.0 - 297.5) / 2.0).abs() < 1e-2);

        let fit = PageFit::new(Some(595.0), Some(842.0), true).unwrap();
        let (mb, _) = page_info(&image_bytes_to_document(&j, Some(fit)).unwrap());
        assert_eq!(mb, vec![0.0, 0.0, 842.0, 595.0]); // 横長画像 → 横ページ
        let tall = jpeg(100, 200);
        let (mb, _) = page_info(&image_bytes_to_document(&tall, Some(fit)).unwrap());
        assert_eq!(mb, vec![0.0, 0.0, 595.0, 842.0]);
        assert!(PageFit::new(Some(0.0), Some(10.0), true).is_none());
        assert!(PageFit::new(None, Some(10.0), true).is_none());
    }

    #[test]
    fn exif_orientation_is_applied_by_matrix() {
        let j = jpeg(200, 100); // 150x75pt
        for be in [true, false] {
            let r = with_exif(&j, 6, be);
            assert_eq!(exif_orientation(&r[12..]), 6);
            let doc = image_bytes_to_document(&r, None).unwrap();
            let (mb, c) = page_info(&doc);
            assert_eq!(mb, vec![0.0, 0.0, 75.0, 150.0]); // 縦横が入れ替わる
            // 6 = 時計回り 90 度: 保存画像の左上 (0,1) は表示の右上 (75,150) へ
            let m = cm(&c);
            let (x, y) = (m[2] * 1.0 + m[4], m[3] * 1.0 + m[5]);
            assert!((x - 75.0).abs() < 1e-3 && (y - 150.0).abs() < 1e-3, "{m:?}");
            // 保存画像の右下 (1,0) は表示の左下 (0,0)
            let (x, y) = (m[0] + m[4], m[1] + m[5]);
            assert!(x.abs() < 1e-3 && y.abs() < 1e-3, "{m:?}");
        }
        // 全向きで、単位正方形の 4 隅が表示ボックスの 4 隅に移る
        for o in 1..=8u8 {
            let r = with_exif(&j, u16::from(o), false);
            let (mb, c) = page_info(&image_bytes_to_document(&r, None).unwrap());
            let (pw, ph) = (mb[2], mb[3]);
            let m = cm(&c);
            let mut seen = std::collections::BTreeSet::new();
            for (u, v) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                let x = m[0] * u + m[2] * v + m[4];
                let y = m[1] * u + m[3] * v + m[5];
                assert!(
                    (x.abs() < 1e-3 || (x - pw).abs() < 1e-3)
                        && (y.abs() < 1e-3 || (y - ph).abs() < 1e-3),
                    "o={o} {m:?}"
                );
                seen.insert(((x > 1.0) as u8, (y > 1.0) as u8));
            }
            assert_eq!(seen.len(), 4, "o={o}");
        }
        // 不正な値は 1 とみなす
        assert_eq!(exif_orientation(b"II*\0"), 1);
        assert_eq!(exif_orientation(&with_exif(&j, 9, false)[12..]), 1);
    }

    #[test]
    fn jfif_density_is_used_and_rejects_unsupported() {
        // JFIF: units=1 (dpi) 72x72 を持つ JPEG (image クレートの出力は JFIF 密度 1:1 / units=0 のことが多い)
        let mut j = jpeg(144, 72);
        let pos = j.windows(5).position(|w| w == b"JFIF\0").unwrap();
        j[pos + 7] = 1;
        j[pos + 8..pos + 10].copy_from_slice(&72u16.to_be_bytes());
        j[pos + 10..pos + 12].copy_from_slice(&72u16.to_be_bytes());
        let (mb, _) = page_info(&image_bytes_to_document(&j, None).unwrap());
        assert_eq!(mb, vec![0.0, 0.0, 144.0, 72.0]);
        // dots per cm
        j[pos + 7] = 2;
        j[pos + 8..pos + 10].copy_from_slice(&28u16.to_be_bytes()); // 71.12dpi
        let d = decode_jpeg(&j).unwrap();
        assert!((d.dpi_x - 71.12).abs() < 0.01);

        assert!(image_bytes_to_document(b"GIF89a....", None).is_err());
        assert!(image_bytes_to_document(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 2], None).is_err());
        // 4 成分 (CMYK) の SOF0 は未対応
        let mut cmyk = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 20, 8, 0, 2, 0, 2, 4];
        cmyk.extend_from_slice(&[0; 12]);
        assert!(decode_jpeg(&cmyk).unwrap_err().contains("components"));
        // 12bit は未対応
        let mut p12 = cmyk.clone();
        p12[6] = 12;
        p12[11] = 3;
        assert!(decode_jpeg(&p12).unwrap_err().contains("precision"));
        assert!(
            is_supported_ext("a.JPG") && is_supported_ext("b.png") && !is_supported_ext("c.gif")
        );
    }

    #[test]
    fn pdf_bytes_reload() {
        let b = image_bytes_to_pdf(&jpeg(10, 10), None).unwrap();
        assert!(b.starts_with(b"%PDF-"));
        assert_eq!(Document::load_mem(&b).unwrap().get_pages().len(), 1);
    }
}
