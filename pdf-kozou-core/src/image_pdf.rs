// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/image_pdf.rs
//
// 画像ファイル (JPEG / PNG / BMP / GIF / TIFF / WebP) を、純 Rust (lopdf + image) で 1 ページの PDF にする。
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
// PNG・BMP・GIF・TIFF・WebP は画素を復号して Flate で埋め込む。アルファは SMask にする。
// 複数ページの TIFF・複数フレームの GIF は、1 ページにできないので Err にする。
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
    Bmp,
    Gif,
    Tiff,
    WebP,
}

fn sniff(data: &[u8]) -> Option<Kind> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Kind::Jpeg)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Kind::Png)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(Kind::Gif)
    } else if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        Some(Kind::Tiff)
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some(Kind::WebP)
    } else if data.len() >= 26 && data.starts_with(b"BM") {
        Some(Kind::Bmp)
    } else {
        None
    }
}

/// この処理で扱える画像 (JPEG / PNG / BMP / GIF / TIFF / WebP) の中身か
pub fn looks_like_image(data: &[u8]) -> bool {
    sniff(data).is_some()
}

/// 拡張子が、この処理で扱える画像か
pub fn is_supported_ext(path: &str) -> bool {
    const EXTS: [&str; 8] = ["jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp"];
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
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

/// TIFF (EXIF の APP1 の中身も同じ構造) の IFD0 を読む小さなリーダ
struct Tiff<'a> {
    t: &'a [u8],
    le: bool,
    ifd0: usize,
}

impl<'a> Tiff<'a> {
    fn new(t: &'a [u8]) -> Option<Self> {
        let le = match t.get(0..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let mut r = Tiff { t, le, ifd0: 0 };
        if r.u16_at(2)? != 42 {
            return None;
        }
        r.ifd0 = usize::try_from(r.u32_at(4)?).ok()?;
        Some(r)
    }

    fn u16_at(&self, i: usize) -> Option<u16> {
        let b = [*self.t.get(i)?, *self.t.get(i + 1)?];
        Some(if self.le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn u32_at(&self, i: usize) -> Option<u32> {
        let b = [
            *self.t.get(i)?,
            *self.t.get(i + 1)?,
            *self.t.get(i + 2)?,
            *self.t.get(i + 3)?,
        ];
        Some(if self.le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }

    /// IFD0 の項目 (タグ, 型, 個数, 値フィールドの位置)
    fn entries(&self) -> Option<Vec<(u16, u16, u32, usize)>> {
        let n = usize::from(self.u16_at(self.ifd0)?);
        (0..n)
            .map(|k| {
                let e = self.ifd0.checked_add(2)?.checked_add(k.checked_mul(12)?)?;
                Some((
                    self.u16_at(e)?,
                    self.u16_at(e + 2)?,
                    self.u32_at(e + 4)?,
                    e + 8,
                ))
            })
            .collect()
    }

    /// SHORT 1 個の値
    fn short(&self, tag: u16) -> Option<u16> {
        let (_, ty, count, at) = self.entries()?.into_iter().find(|e| e.0 == tag)?;
        (ty == 3 && count == 1).then(|| self.u16_at(at)).flatten()
    }

    /// RATIONAL 1 個の値 (値フィールドは、データの位置)
    fn rational(&self, tag: u16) -> Option<f32> {
        let (_, ty, count, at) = self.entries()?.into_iter().find(|e| e.0 == tag)?;
        if ty != 5 || count != 1 {
            return None;
        }
        let off = usize::try_from(self.u32_at(at)?).ok()?;
        let (num, den) = (self.u32_at(off)?, self.u32_at(off.checked_add(4)?)?);
        (den != 0).then(|| num as f32 / den as f32)
    }

    /// IFD (ページ) の数。壊れていれば None。ループを避けるため上限を設ける
    fn ifd_count(&self) -> Option<usize> {
        let mut at = self.ifd0;
        for count in 1..=64 {
            let n = usize::from(self.u16_at(at)?);
            let next =
                usize::try_from(self.u32_at(at.checked_add(2)?.checked_add(n * 12)?)?).ok()?;
            if next == 0 {
                return Some(count);
            }
            at = next;
        }
        None
    }
}

/// EXIF (APP1 "Exif\0\0" の中身。TIFF ヘッダから) または TIFF ファイルの向き。無い・不正なら 1
fn exif_orientation(tiff: &[u8]) -> u8 {
    Tiff::new(tiff)
        .and_then(|t| t.short(0x0112))
        .filter(|v| (1..=8).contains(v))
        .map_or(1, |v| v as u8)
}

/// TIFF の解像度 (dpi)。単位が無い (1) ・解像度が無いときは None
fn tiff_dpi(data: &[u8]) -> Option<(f32, f32)> {
    let t = Tiff::new(data)?;
    // ResolutionUnit: 既定は 2 (インチ)。3 = センチメートル
    let k = match t.short(0x0128).unwrap_or(2) {
        2 => 1.0,
        3 => 2.54,
        _ => return None,
    };
    let x = valid_dpi(t.rational(0x011A)? * k)?;
    let y = valid_dpi(t.rational(0x011B)? * k)?;
    Some((x, y))
}

/// BMP (BITMAPINFOHEADER 以降) の解像度 (dpi)。無ければ None
fn bmp_dpi(data: &[u8]) -> Option<(f32, f32)> {
    let size = u32::from_le_bytes(data.get(14..18)?.try_into().ok()?);
    if size < 40 {
        return None; // BITMAPCOREHEADER には解像度が無い
    }
    let x = i32::from_le_bytes(data.get(38..42)?.try_into().ok()?) as f32 * 0.0254;
    let y = i32::from_le_bytes(data.get(42..46)?.try_into().ok()?) as f32 * 0.0254;
    Some((valid_dpi(x)?, valid_dpi(y)?))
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

/// 復号した画素を、画像 XObject (と、アルファがあれば SMask) にする
fn from_dynamic(
    img: image::DynamicImage,
    dpi: Option<(f32, f32)>,
    orientation: u8,
) -> Result<Decoded, String> {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("image with zero size".into());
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
    let (dx, dy) = dpi.unwrap_or((DEFAULT_DPI, DEFAULT_DPI));
    Ok(Decoded {
        w,
        h,
        dpi_x: dx,
        dpi_y: dy,
        orientation,
        image,
        smask,
    })
}

/// JPEG 以外 (PNG・BMP・GIF・TIFF・WebP) を、`image` クレートで復号して取り込む
fn decode_raster(kind: Kind, data: &[u8]) -> Result<Decoded, String> {
    use image::ImageFormat as F;
    let (format, name) = match kind {
        Kind::Png => (F::Png, "PNG"),
        Kind::Bmp => (F::Bmp, "BMP"),
        Kind::Gif => (F::Gif, "GIF"),
        Kind::Tiff => (F::Tiff, "TIFF"),
        Kind::WebP => (F::WebP, "WebP"),
        Kind::Jpeg => return Err("JPEG is not decoded".into()),
    };
    let (dpi, orientation) = match kind {
        Kind::Png => (png_dpi(data), 1),
        Kind::Bmp => (bmp_dpi(data), 1),
        Kind::Tiff => {
            // 複数ページの TIFF は、1 ページにできない
            if Tiff::new(data).and_then(|t| t.ifd_count()).unwrap_or(1) > 1 {
                return Err("multi-page TIFF".into());
            }
            (tiff_dpi(data), exif_orientation(data))
        }
        Kind::Gif => {
            // アニメーション (複数フレーム) の GIF は、1 ページにできない
            use image::AnimationDecoder;
            let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(data))
                .map_err(|e| format!("GIF decode: {e}"))?;
            if dec.into_frames().take(2).count() > 1 {
                return Err("multi-frame GIF".into());
            }
            (None, 1)
        }
        _ => (None, 1),
    };
    let img = image::load_from_memory_with_format(data, format)
        .map_err(|e| format!("{name} decode: {e}"))?;
    from_dynamic(img, dpi, orientation)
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
    let d = match sniff(data).ok_or("not a supported image")? {
        Kind::Jpeg => decode_jpeg(data)?,
        kind => decode_raster(kind, data)?,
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

        // GIF の印だけで中身が壊れているものは Err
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
        for ok in [
            "a.JPG", "b.png", "c.Gif", "d.tif", "d.tiff", "e.webp", "f.bmp",
        ] {
            assert!(is_supported_ext(ok), "{ok}");
        }
        for ng in ["g.svg", "h.docx", "i.pdf", "j"] {
            assert!(!is_supported_ext(ng), "{ng}");
        }
    }

    #[test]
    fn pdf_bytes_reload() {
        let b = image_bytes_to_pdf(&jpeg(10, 10), None).unwrap();
        assert!(b.starts_with(b"%PDF-"));
        assert_eq!(Document::load_mem(&b).unwrap().get_pages().len(), 1);
    }

    fn encode(img: &image::DynamicImage, f: image::ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, f).unwrap();
        out.into_inner()
    }

    fn first_image(doc: &Document) -> &Stream {
        doc.objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .find(|s| s.dict.has(b"Width"))
            .unwrap()
    }

    /// 4x2 の RGB 画像 (画素はすべて異なる)
    fn rgb_4x2() -> (image::DynamicImage, Vec<u8>) {
        let px: Vec<u8> = (0..4 * 2 * 3).map(|i| i as u8 * 9 + 3).collect();
        let img =
            image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(4, 2, px.clone()).unwrap());
        (img, px)
    }

    #[test]
    fn bmp_tiff_webp_keep_pixels_exactly() {
        use image::ImageFormat as F;
        let (img, px) = rgb_4x2();
        for (f, kind) in [
            (F::Bmp, Kind::Bmp),
            (F::Tiff, Kind::Tiff),
            (F::WebP, Kind::WebP),
        ] {
            let data = encode(&img, f);
            assert_eq!(sniff(&data), Some(kind), "{f:?}");
            let doc = reload(image_bytes_to_document(&data, None).unwrap());
            let im = first_image(&doc);
            assert_eq!(
                (
                    im.dict.get(b"Width").unwrap().as_i64().unwrap(),
                    im.dict.get(b"Height").unwrap().as_i64().unwrap()
                ),
                (4, 2)
            );
            assert_eq!(im.decompressed_content().unwrap(), px, "{f:?}");
            let (mb, _) = page_info(&doc);
            assert_eq!(mb, vec![0.0, 0.0, 3.0, 1.5], "{f:?}"); // 96dpi
        }
    }

    #[test]
    fn gif_single_frame_ok_animated_is_err() {
        use image::{Delay, Frame, RgbaImage, codecs::gif::GifEncoder};
        let (img, _) = rgb_4x2();
        let data = encode(&img, image::ImageFormat::Gif);
        let doc = reload(image_bytes_to_document(&data, None).unwrap());
        let im = first_image(&doc);
        assert_eq!(im.dict.get(b"Width").unwrap().as_i64().unwrap(), 4);

        let mut anim = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut anim);
            let frames: Vec<Frame> = (0..2u8)
                .map(|i| {
                    Frame::from_parts(
                        RgbaImage::from_pixel(4, 2, image::Rgba([i * 100, 0, 0, 255])),
                        0,
                        0,
                        Delay::from_numer_denom_ms(100, 1),
                    )
                })
                .collect();
            enc.encode_frames(frames).unwrap();
        }
        let e = image_bytes_to_document(&anim, None).unwrap_err();
        assert!(e.contains("multi-frame"), "{e}");
    }

    #[test]
    fn bmp_resolution_is_read() {
        let (img, _) = rgb_4x2();
        let mut b = encode(&img, image::ImageFormat::Bmp);
        assert_eq!(u32::from_le_bytes(b[14..18].try_into().unwrap()), 40);
        b[38..42].copy_from_slice(&11811i32.to_le_bytes()); // 300dpi
        b[42..46].copy_from_slice(&11811i32.to_le_bytes());
        let (x, y) = bmp_dpi(&b).unwrap();
        assert!((x - 300.0).abs() < 0.1 && (y - 300.0).abs() < 0.1);
        let (mb, _) = page_info(&image_bytes_to_document(&b, None).unwrap());
        assert!((mb[2] - 4.0 * 72.0 / 300.0).abs() < 0.01);
        b[38..46].fill(0); // 解像度なし → 96dpi
        assert!(bmp_dpi(&b).is_none());
    }

    /// IFD0 だけの TIFF を組み立てる。項目は (タグ, 型, 個数, 値)。SHORT は値フィールドの先頭に置く
    fn tiff_with(le: bool, entries: &[(u16, u16, u32, u32)], next: u32, extra: &[u8]) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut t = Vec::new();
        t.extend_from_slice(if le { b"II" } else { b"MM" });
        t.extend_from_slice(&w16(42));
        t.extend_from_slice(&w32(8));
        t.extend_from_slice(&w16(entries.len() as u16));
        for &(tag, ty, count, v) in entries {
            t.extend_from_slice(&w16(tag));
            t.extend_from_slice(&w16(ty));
            t.extend_from_slice(&w32(count));
            if ty == 3 {
                t.extend_from_slice(&w16(v as u16));
                t.extend_from_slice(&[0, 0]);
            } else {
                t.extend_from_slice(&w32(v));
            }
        }
        t.extend_from_slice(&w32(next));
        t.extend_from_slice(extra);
        t
    }

    #[test]
    fn tiff_resolution_orientation_and_page_count() {
        for le in [true, false] {
            let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
            // IFD0 は 4 項目: 8 + 2 + 48 + 4 = 62 から、有理数 2 つ (各 8 バイト)
            let mut extra = Vec::new();
            for (n, d) in [(28u32, 1u32), (56, 2)] {
                extra.extend_from_slice(&w32(n));
                extra.extend_from_slice(&w32(d));
            }
            let entries = [
                (0x011A, 5, 1, 62),
                (0x011B, 5, 1, 70),
                (0x0128, 3, 1, 3), // センチメートル
                (0x0112, 3, 1, 6),
            ];
            let t = tiff_with(le, &entries, 0, &extra);
            let (x, y) = tiff_dpi(&t).unwrap();
            assert!(
                (x - 71.12).abs() < 0.01 && (y - 71.12).abs() < 0.01,
                "{x} {y}"
            );
            assert_eq!(exif_orientation(&t), 6);
            assert_eq!(Tiff::new(&t).unwrap().ifd_count(), Some(1));

            // 次の IFD (ページ) がある
            let two = tiff_with(
                le,
                &entries,
                78,
                &[extra.clone(), vec![0, 0, 0, 0, 0, 0]].concat(),
            );
            assert_eq!(Tiff::new(&two).unwrap().ifd_count(), Some(2));
            // 単位なし (1) は解像度なしとみなす
            let none = tiff_with(
                le,
                &[(0x011A, 5, 1, 62), (0x011B, 5, 1, 70), (0x0128, 3, 1, 1)],
                0,
                &extra,
            );
            assert!(tiff_dpi(&none).is_none());
        }
    }

    #[test]
    fn multi_page_tiff_is_err() {
        // 実際の TIFF (image クレートの出力) の IFD の次の IFD の位置を書き換えて、2 ページにする
        let (img, _) = rgb_4x2();
        let mut t = encode(&img, image::ImageFormat::Tiff);
        let tf = Tiff::new(&t).unwrap();
        let n = usize::from(tf.u16_at(tf.ifd0).unwrap());
        let at = tf.ifd0 + 2 + n * 12;
        let end = t.len() as u32;
        let le = tf.le;
        t[at..at + 4].copy_from_slice(&if le {
            end.to_le_bytes()
        } else {
            end.to_be_bytes()
        });
        t.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let e = image_bytes_to_document(&t, None).unwrap_err();
        assert!(e.contains("multi-page"), "{e}");
    }
}
