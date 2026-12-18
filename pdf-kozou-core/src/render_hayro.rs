// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/render_hayro.rs
// hayro (純 Rust 製 PDF ラスタライザ) によるページ描画。
//
// - feature "hayro" 有効時のみビルドされる。
// - 埋め込みフォントを持たない PDF では、OS にインストールされているフォントを
//   fontdb で探して代替に使う。見つからない場合のみ hayro 同梱の標準フォント
//   (Liberation 互換) にフォールバックする。
// - このモジュールは crate 内の他モジュールに依存しない (単体で検証できるようにするため)。
//   エラーは文字列で返し、呼び出し側 (render.rs) が MuPDF 描画へフォールバックする。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use hayro::hayro_interpret::TransformExt;
use hayro::hayro_interpret::font::{FallbackFontQuery, FontData, FontQuery};
use hayro::hayro_interpret::hayro_cmap::CidFamily;
use hayro::hayro_interpret::hayro_syntax::object::{Dict, Stream};
use hayro::hayro_interpret::hayro_syntax::page::{Page, Resources};
use hayro::hayro_interpret::{InterpreterSettings, hayro_syntax::Pdf};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{self, Pixmap, RenderContext};
use hayro::{RenderCache, RenderSettings, render_into};

/// hayro での描画結果 (エンコード済み画像)
pub struct HayroImage {
    pub bytes: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    pub page_w_pt: f32,
    pub page_h_pt: f32,
}

/// 描画できない場合は Err(理由)。呼び出し側は MuPDF にフォールバックする。
/// `supersample_max`: 高品質アンチエイリアス。1 以下 = 無効。2〜6 で dpi<300 のときだけ、
/// 内部を最大その倍率の高解像度で描いてから目標サイズへ縮小する (MuPDF 実装と同じ方針)。
pub fn render_page(
    path: &str,
    page_index: i32,
    dpi: u32,
    png: bool,
    quality: u8,
    supersample_max: i32,
    preview: bool,
) -> Result<HayroImage, String> {
    let pdf = load_pdf(path)?;
    let pages = pdf.pages();
    let idx = usize::try_from(page_index).map_err(|_| "negative page index".to_string())?;
    let page = pages
        .get(idx)
        .ok_or_else(|| format!("page {idx} out of range ({})", pages.len()))?;

    let dpi_f = dpi.max(1) as f32;
    let scale = dpi_f / 72.0;
    let (page_w_pt, page_h_pt) = page.render_dimensions();
    // 目標画素数は MuPDF と同様、ページ寸法×dpi/72 を切り上げる。倍率は軸ごとに
    // 「目標画素数 / ページ寸法」とし、画素格子をページ範囲にぴったり合わせる。
    let w = (page_w_pt * scale).ceil();
    let h = (page_h_pt * scale).ceil();
    // hayro の Pixmap は u16 サイズ。範囲外は MuPDF に任せる。
    if !(w >= 1.0 && h >= 1.0 && w <= u16::MAX as f32 && h <= u16::MAX as f32) {
        return Err(format!("unsupported pixmap size {w}x{h}"));
    }

    // hayro が未対応の機能を使うページは描画せず、呼び出し側 (MuPDF) に任せる
    if let Some(feature) = unsupported_feature(page) {
        return Err(format!("unsupported feature: {feature}"));
    }

    let settings = interpreter_settings();
    let cache = RenderCache::new();
    let (width_px, height_px) = (w as u32, h as u32);
    let rgb = raster_rgb(
        page,
        &cache,
        &settings,
        width_px,
        height_px,
        dpi_f,
        supersample_max,
    )?;
    // ビューワー用 (preview) はトレリスを使わない (ページ送りを遅くしないため)
    let mut jpeg_opts = current_jpeg_options();
    if preview {
        jpeg_opts.trellis = false;
    }
    let out = encode_rgb_with(&rgb, width_px, height_px, png, quality, jpeg_opts)?;

    Ok(HayroImage {
        bytes: out,
        width_px,
        height_px,
        page_w_pt,
        page_h_pt,
    })
}

/// hayro-svg での SVG 出力結果
pub struct HayroSvg {
    pub svg: String,
    pub page_w_pt: f32,
    pub page_h_pt: f32,
}

/// ページを SVG にする (MuPDF を使わない)。出せない場合は Err(理由)。呼び出し側は MuPDF にフォールバックする。
///
/// 文書の描画 (render_page) と同じ読み込み・フォント解決・未対応機能の判定を使う。
/// 画像ファイルは 1 ページの PDF にしてから SVG にするので、画像を埋め込んだ SVG になる。
pub fn render_svg_page(path: &str, page_index: i32) -> Result<HayroSvg, String> {
    let pdf = load_pdf(path)?;
    let pages = pdf.pages();
    let idx = usize::try_from(page_index).map_err(|_| "negative page index".to_string())?;
    let page = pages
        .get(idx)
        .ok_or_else(|| format!("page {idx} out of range ({})", pages.len()))?;

    if let Some(feature) = unsupported_feature(page) {
        return Err(format!("unsupported feature: {feature}"));
    }
    let (page_w_pt, page_h_pt) = page.render_dimensions();
    let cache = hayro_svg::RenderCache::new();
    let svg = hayro_svg::convert(
        page,
        &cache,
        &interpreter_settings(),
        &hayro_svg::SvgRenderSettings::default(),
    );
    if !svg.contains("<svg") {
        return Err("hayro-svg produced no <svg> element".into());
    }
    Ok(HayroSvg {
        svg,
        page_w_pt,
        page_h_pt,
    })
}

// ── 高品質アンチエイリアス (スーパーサンプリング) ────────────────────────────
//
// MuPDF 実装 (kozou_compute_supersample_mult) と同じ方針:
//   - dpi が 300 以上なら無効 (細線の消失は起きない)
//   - 内部 dpi は 600 を超えない / 内部ビットマップは 5,000 万画素を超えない
//   - 呼び出し側の指定 (supersample_max) を超えない
// 縮小は整数倍の箱平均 (面積平均)。目標サイズに整数倍でぴったり合わせて描くため、
// 端数のリサンプリングは生じない。

const SUPERSAMPLE_DPI_THRESHOLD: f32 = 300.0;
const SUPERSAMPLE_ABS_DPI_CAP: f32 = 600.0;
const SUPERSAMPLE_MAX_PIXELS: f64 = 50_000_000.0;

/// hayro の細線 (パス) の最小幅 (最終出力の画素単位) の推奨値。既定 (「オン」)。
///
/// hayro は既定で「1 デバイス画素に満たない線を 1 画素に太らせる」(PDF 仕様どおり) ため、
/// イラストの輪郭などの極細線 (例: 線幅 0.13pt) が、72〜150dpi 程度の描画では黒く太く見える。
/// MuPDF は細線をほぼ被覆率どおりに描くため、これより小さい値にして見え方を揃える。
/// 超解像度で描くときは内部画素に換算する (`min_stroke_widths_for`)。
const HAYRO_MIN_STROKE_WIDTH: f32 = 0.3;

/// hayro の文字の輪郭線 (テキスト描画モード 1/2 など) の最小幅の推奨値。既定 (「オン」)。
/// hayro 本来の値 (0.25)。パスより小さいのは、大きいと低解像度で文字が太く見えるため。
const HAYRO_MIN_TEXT_STROKE_WIDTH: f32 = 0.25;

/// カスタム値の上限 (これ以上は実質「太らせすぎ」。入力ミスの防止)
const HAYRO_MIN_STROKE_WIDTH_MAX: f32 = 4.0;

/// 環境変数 (GUI / API で未設定のときの既定。CLI からの指定手段)
pub const MIN_STROKE_ENV: &str = "PDF_KOZOU_HAYRO_MIN_STROKE";

/// 太らせ補正の設定 (パスとテキストを別々に持つ)
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MinStroke {
    /// オン: 推奨値 (パス 0.3px / テキスト 0.25px)
    On,
    /// オフ: 太らせない (パス・テキストとも 0)
    Off,
    /// カスタム: 指定した画素幅 (0 なら太らせない)
    Custom { path: f32, text: f32 },
}

impl MinStroke {
    /// 実際に hayro へ渡す画素幅 (パス, テキスト)
    pub fn widths(self) -> (f32, f32) {
        match self {
            MinStroke::On => (HAYRO_MIN_STROKE_WIDTH, HAYRO_MIN_TEXT_STROKE_WIDTH),
            MinStroke::Off => (0.0, 0.0),
            MinStroke::Custom { path, text } => (path, text),
        }
    }
}

fn parse_width(t: &str, whole: &str) -> Result<f32, String> {
    let v: f32 = t
        .trim()
        .parse()
        .map_err(|_| format!("invalid min stroke width: {whole:?} (use on|off|<path>,<text>)"))?;
    if !v.is_finite() || v < 0.0 {
        return Err(format!("min stroke width must be >= 0: {whole:?}"));
    }
    Ok(v.min(HAYRO_MIN_STROKE_WIDTH_MAX))
}

/// "on" | "off" | "<パス>,<テキスト>" (画素幅) を解釈する。数値 1 つだけなら両方に使う。
/// 空文字 / "default" は None (未設定に戻す)。
pub fn parse_min_stroke(spec: &str) -> Result<Option<MinStroke>, String> {
    let t = spec.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("default") {
        return Ok(None);
    }
    if t.eq_ignore_ascii_case("on") {
        return Ok(Some(MinStroke::On));
    }
    if t.eq_ignore_ascii_case("off") {
        return Ok(Some(MinStroke::Off));
    }
    match t.split_once(',') {
        Some((p, x)) => Ok(Some(MinStroke::Custom {
            path: parse_width(p, spec)?,
            text: parse_width(x, spec)?,
        })),
        None => {
            let v = parse_width(t, spec)?;
            Ok(Some(MinStroke::Custom { path: v, text: v }))
        }
    }
}

/// GUI 等から設定するプロセス全体の値 (None = 未設定)
static MIN_STROKE: Mutex<Option<MinStroke>> = Mutex::new(None);

/// 太らせ補正を設定する (プロセス全体)。"on" | "off" | "<パス>,<テキスト>" (画素幅)。
/// 空文字 / "default" で未設定に戻す (環境変数 `PDF_KOZOU_HAYRO_MIN_STROKE` → オン)。
pub fn set_min_stroke(spec: &str) -> Result<(), String> {
    let m = parse_min_stroke(spec)?;
    *MIN_STROKE.lock().unwrap_or_else(|e| e.into_inner()) = m;
    Ok(())
}

/// 現在有効な太らせ補正 (設定 → 環境変数 → オン)
pub fn current_min_stroke() -> MinStroke {
    if let Some(m) = *MIN_STROKE.lock().unwrap_or_else(|e| e.into_inner()) {
        return m;
    }
    if let Ok(v) = std::env::var(MIN_STROKE_ENV) {
        match parse_min_stroke(&v) {
            Ok(Some(m)) => return m,
            Ok(None) => {}
            Err(e) => eprintln!("[render] {MIN_STROKE_ENV}: {e}; using on"),
        }
    }
    MinStroke::On
}

/// 推奨値 (「オン」の画素幅): (パス, テキスト)。UI の表示用
pub fn recommended_min_stroke() -> (f32, f32) {
    MinStroke::On.widths()
}

/// 内部描画が最終出力の `mult` 倍の解像度のときの、内部画素単位での最小線幅 (パス, テキスト)
fn min_stroke_widths_for(mult: u32) -> (f32, f32) {
    let (p, t) = current_min_stroke().widths();
    let m = mult.max(1) as f32;
    (p * m, t * m)
}

/// 超解像度の倍率 (1 = 無効)
pub(crate) fn supersample_mult(dpi: f32, supersample_max: i32, tw: u32, th: u32) -> u32 {
    if supersample_max <= 1 || dpi <= 0.0 || dpi >= SUPERSAMPLE_DPI_THRESHOLD {
        return 1;
    }
    let by_dpi = ((SUPERSAMPLE_ABS_DPI_CAP / dpi).floor() as i64).max(1);
    let target_px = tw as f64 * th as f64;
    let by_mem = if target_px > 0.0 {
        ((SUPERSAMPLE_MAX_PIXELS / target_px).sqrt().floor() as i64).max(1)
    } else {
        supersample_max as i64
    };
    // hayro の Pixmap は u16 サイズ
    let by_u16 = (u16::MAX as i64 / tw.max(th).max(1) as i64).max(1);
    (supersample_max as i64)
        .min(by_dpi)
        .min(by_mem)
        .min(by_u16)
        .max(1) as u32
}

/// ページ内の矩形 `region` = (x, y, 幅, 高さ) (pt、左上原点の描画座標) を、`width`×`height` の
/// Pixmap に描く。面付け解除 (ページを cols×rows に分けた 1 セルだけを描く) で使う。
/// ページ全体なら region = (0, 0, ページ幅, ページ高)。
fn render_pixmap_region<'a>(
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    width: u16,
    height: u16,
    mult: u32,
    region: (f32, f32, f32, f32),
) -> Pixmap {
    let (rx, ry, rw, rh) = region;
    let sx = width as f64 / rw as f64;
    let sy = height as f64 / rh as f64;
    let mut ctx = RenderContext::new(width, height);
    let transform = Affine::scale_non_uniform(sx, sy)
        * Affine::translate((-(rx as f64), -(ry as f64)))
        * page.initial_transform(true).to_kurbo();
    // 画像は常にバイリニア補間で描く。hayro は /Interpolate の無い画像を最近傍補間 (拡大するとブロック状)
    // で描くが、MuPDF や poppler など一般のビューアは拡大時にも補間して滑らかに描く。
    let (min_stroke_width, min_text_stroke_width) = min_stroke_widths_for(mult);
    let render_settings = RenderSettings {
        force_image_interpolation: true,
        // hayro 0.9 で増えた設定。縮小前提の描画なのでヒンティングは使わず、アンチエイリアスは有効のまま。
        aliasing_threshold: None,
        hinting: false,
        glyph_caching: true,
        min_stroke_width,
        min_text_stroke_width,
    };
    render_into(page, cache, settings, &render_settings, &mut ctx, transform);
    ctx.flush();
    let mut pixmap = Pixmap::new(ctx.width(), ctx.height());
    ctx.render_with(
        &mut pixmap,
        &mut vello_cpu::Resources::default(),
        vello_cpu::RasterizerSettings {
            target_init: vello_cpu::TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );
    pixmap
}

/// ページを `tw`×`th` の RGB8 に描画する。`supersample_max` > 1 なら高解像度で描いて縮小。
fn raster_rgb<'a>(
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    tw: u32,
    th: u32,
    dpi: f32,
    supersample_max: i32,
) -> Result<Vec<u8>, String> {
    let (pw, ph) = page.render_dimensions();
    raster_rgb_region(
        page,
        cache,
        settings,
        tw,
        th,
        dpi,
        supersample_max,
        (0.0, 0.0, pw, ph),
    )
}

/// `raster_rgb` の矩形指定版。`region` はページ内の描画範囲 (x, y, 幅, 高さ。pt)。
#[allow(clippy::too_many_arguments)]
fn raster_rgb_region<'a>(
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    tw: u32,
    th: u32,
    dpi: f32,
    supersample_max: i32,
    region: (f32, f32, f32, f32),
) -> Result<Vec<u8>, String> {
    if tw < 1 || th < 1 || tw > u16::MAX as u32 || th > u16::MAX as u32 {
        return Err(format!("unsupported pixmap size {tw}x{th}"));
    }
    let m = supersample_mult(dpi, supersample_max, tw, th);
    let pixmap = render_pixmap_region(
        page,
        cache,
        settings,
        (tw * m) as u16,
        (th * m) as u16,
        m,
        region,
    );
    // 背景は不透明な白のため、premultiplied RGBA の RGB をそのまま使える
    let src = pixmap.data_as_u8_slice();
    let (tw, th, m) = (tw as usize, th as usize, m as usize);
    let mut rgb = Vec::with_capacity(tw * th * 3);
    if m == 1 {
        for px in src.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[..3]);
        }
        return Ok(rgb);
    }
    // m×m の箱平均 (面積平均)
    let big_w = tw * m;
    let area = (m * m) as u32;
    for y in 0..th {
        for x in 0..tw {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for dy in 0..m {
                let row = ((y * m + dy) * big_w + x * m) * 4;
                for px in src[row..row + m * 4].as_chunks::<4>().0 {
                    r += px[0] as u32;
                    g += px[1] as u32;
                    b += px[2] as u32;
                }
            }
            rgb.extend_from_slice(&[
                ((r + area / 2) / area) as u8,
                ((g + area / 2) / area) as u8,
                ((b + area / 2) / area) as u8,
            ]);
        }
    }
    Ok(rgb)
}

pub(crate) fn interpreter_settings() -> InterpreterSettings {
    InterpreterSettings {
        font_resolver: Arc::new(resolve_font),
        ..Default::default()
    }
}

/// RGB8 のピクセル列を PNG / JPEG にエンコードする (JPEG の設定は `current_jpeg_options`)
pub fn encode_rgb(
    rgb: &[u8],
    width_px: u32,
    height_px: u32,
    png: bool,
    quality: u8,
) -> Result<Vec<u8>, String> {
    encode_rgb_with(
        rgb,
        width_px,
        height_px,
        png,
        quality,
        current_jpeg_options(),
    )
}

/// `encode_rgb` の JPEG 設定指定版
pub fn encode_rgb_with(
    rgb: &[u8],
    width_px: u32,
    height_px: u32,
    png: bool,
    quality: u8,
    jpeg_opts: JpegOptions,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    if png {
        use image::ImageEncoder;
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(rgb, width_px, height_px, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("png encode: {e}"))?;
    } else {
        // feature "mozjpeg" が有効なら mozjpeg-rs で。失敗したときは image クレートに任せる。
        #[cfg(feature = "mozjpeg")]
        match encode_jpeg_mozjpeg(rgb, width_px, height_px, quality, jpeg_opts) {
            Ok(v) => return Ok(v),
            Err(e) => eprintln!("[render] {e}; falling back to image crate"),
        }
        #[cfg(not(feature = "mozjpeg"))]
        let _ = jpeg_opts;
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
            .encode(rgb, width_px, height_px, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("jpeg encode: {e}"))?;
    }
    Ok(out)
}

// ── JPEG エンコーダ (mozjpeg-rs) ─────────────────────────────────────────────
//
// 白地に細線のイラストは、JPEG の量子化で線の周りにリンギング (にじみ・ざらつき) が出やすい。
// mozjpeg-rs の既定構成のうち、次を使って抑える。
//   - オーバーシュート・デリンギング (白地の硬いエッジ向け)
//   - ハフマン表の最適化 (同じ画質でファイルが小さくなる)
//   - 色差サブサンプリング (既定は 4:4:4 = なし。色付きの細線の色にじみを避ける)
// トレリス量子化は遅くなるが、サイズ・画質のバランスが良くなるため、既定では使う。
// ビューワーの描画 (render_page の preview) では、設定にかかわらず使わない。

/// 色差サブサンプリング。"444" (既定) / "422" / "420"
pub const JPEG_SUBSAMPLING_ENV: &str = "PDF_KOZOU_JPEG_SUBSAMPLING";
/// トレリス量子化の有無。"1" / "on" / "true" で有効、それ以外で無効 (未設定なら既定の有効)
pub const JPEG_TRELLIS_ENV: &str = "PDF_KOZOU_JPEG_TRELLIS";
/// 量子化表。"annexk" (既定。JPEG 標準 = libjpeg / MuPDF と同じ) / "mozjpeg" (mozjpeg-rs 既定の Robidoux 表)。
///
/// mozjpeg-rs の既定 (Robidoux 表) は、同じ quality でも標準表より高周波の刻みが大きい
/// (quality 85 の輝度で、平均 17 → 27、最高周波 30 → 125)。写真向けにサイズを削る設計のため、
/// 白地の文字・細線では輪郭が甘く (ぼやけて) 見える。MuPDF 版 (libjpeg の標準表) と
/// 同じ見え方にするため、既定は標準表。ファイルは大きくなるので、サイズ優先なら "mozjpeg"。
/// デフォルトはImageMagick(mozjpeg)と同じにする。annexkを指定すれば変更可能。
pub const JPEG_QTABLE_ENV: &str = "PDF_KOZOU_JPEG_QTABLE";

/// JPEG エンコードの設定
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JpegOptions {
    /// 色差サブサンプリング: 444 | 422 | 420
    pub subsampling: u16,
    /// トレリス量子化
    pub trellis: bool,
}

impl Default for JpegOptions {
    fn default() -> Self {
        Self {
            subsampling: 444,
            trellis: true,
        }
    }
}

fn parse_subsampling(t: &str) -> Option<u16> {
    match t.trim() {
        "444" | "4:4:4" => Some(444),
        "422" | "4:2:2" => Some(422),
        "420" | "4:2:0" => Some(420),
        _ => None,
    }
}

/// "<サブサンプリング>[,trellis]" を解釈する (例: "444" / "420,trellis")。
/// 空文字 / "default" は未設定 (None)。
pub fn parse_jpeg_options(spec: &str) -> Result<Option<JpegOptions>, String> {
    let t = spec.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("default") {
        return Ok(None);
    }
    let mut parts = t.split(',');
    let sub = parts.next().unwrap_or("");
    let subsampling = parse_subsampling(sub)
        .ok_or_else(|| format!("invalid jpeg subsampling {sub:?} (444 | 422 | 420)"))?;
    let mut trellis = false;
    for flag in parts {
        match flag.trim().to_ascii_lowercase().as_str() {
            "trellis" => trellis = true,
            other => return Err(format!("invalid jpeg option {other:?} (trellis)")),
        }
    }
    Ok(Some(JpegOptions {
        subsampling,
        trellis,
    }))
}

/// GUI 等から設定するプロセス全体の値 (None = 未設定)
static JPEG_OPTIONS: Mutex<Option<JpegOptions>> = Mutex::new(None);

/// JPEG エンコードの設定を変更する (プロセス全体)。
/// 空文字 / "default" で未設定に戻す (環境変数 → 既定)。
pub fn set_jpeg_options(spec: &str) -> Result<(), String> {
    let o = parse_jpeg_options(spec)?;
    *JPEG_OPTIONS.lock().unwrap_or_else(|e| e.into_inner()) = o;
    Ok(())
}

/// 現在有効な JPEG エンコードの設定 (設定 → 環境変数 → 既定)
pub fn current_jpeg_options() -> JpegOptions {
    if let Some(o) = *JPEG_OPTIONS.lock().unwrap_or_else(|e| e.into_inner()) {
        return o;
    }
    let mut o = JpegOptions::default();
    if let Ok(v) = std::env::var(JPEG_SUBSAMPLING_ENV) {
        match parse_subsampling(&v) {
            Some(s) => o.subsampling = s,
            None => eprintln!("[render] {JPEG_SUBSAMPLING_ENV}: unknown value {v:?}; using 444"),
        }
    }
    if let Ok(v) = std::env::var(JPEG_TRELLIS_ENV) {
        o.trellis = matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true");
    }
    o
}

#[cfg(feature = "mozjpeg")]
fn encode_jpeg_mozjpeg(
    rgb: &[u8],
    width_px: u32,
    height_px: u32,
    quality: u8,
    opts: JpegOptions,
) -> Result<Vec<u8>, String> {
    use mozjpeg_rs::{Encoder, QuantTableIdx, Subsampling, TrellisConfig};

    let subsampling = match opts.subsampling {
        420 => Subsampling::S420,
        422 => Subsampling::S422,
        _ => Subsampling::S444,
    };
    // baseline_optimized: ハフマン最適化 + デリンギング (+ 既定ではトレリス)。
    // 出力はベースライン JPEG。必要ならこの後の optimize_or_keep がプログレッシブ化を試す。
    // 量子化表は標準 (Annex K) を既定にする。mozjpeg-rs 既定の Robidoux 表は高周波を粗く量子化し、
    // 文字や細線の輪郭が MuPDF 版より甘くなる (ぼやけて見える原因)。
    // default はImageMagickにする。
    let qtable = match std::env::var(JPEG_QTABLE_ENV)
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Ok("mozjpeg") | Ok("robidoux") | Ok("imagemagick") => QuantTableIdx::ImageMagick,
        Ok("annexk") => QuantTableIdx::JpegAnnexK,
        _ => QuantTableIdx::ImageMagick,
    };
    let mut enc = Encoder::baseline_optimized()
        .quality(quality.clamp(1, 100))
        .quant_tables(qtable)
        .subsampling(subsampling);
    if !opts.trellis {
        enc = enc.trellis(TrellisConfig::disabled());
    }
    enc.encode_rgb(rgb, width_px, height_px)
        .map_err(|e| format!("mozjpeg encode: {e}"))
}

pub(crate) fn load_pdf(path: &str) -> Result<Pdf, String> {
    let data = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
    let head = &data[..data.len().min(1024)];
    if !head.windows(5).any(|w| w == b"%PDF-") {
        // 画像ファイル (JPEG・PNG・BMP・GIF・TIFF・WebP) は、1 ページの PDF (1 画素 = 1pt) にして描く
        // (MuPDF にフォールバックしない)。変換結果はキャッシュを使い、ページ送りやズームのたびに
        // 復号し直さない。それ以外は PDF ではないので Err。
        if crate::image_pdf::looks_like_image(&data) {
            let pdf = match crate::image_pdf::pdf_copy_for_render(path) {
                Some(t) => std::fs::read(t.path()).map_err(|e| format!("read: {e}"))?,
                None => crate::image_pdf::image_bytes_to_pdf(&data, None)
                    .map_err(|e| format!("image to PDF: {e}"))?,
            };
            return Pdf::new(pdf).map_err(|e| format!("hayro load: {e:?}"));
        }
        return Err("not a PDF".into());
    }
    Pdf::new(data).map_err(|e| format!("hayro load: {e:?}"))
}

// ── 面付け (シート合成) ──────────────────────────────────────────────────────
//
// MuPDF 実装 (mupdf_safe.c の kozou_render_imposition / kozou_compose_sheet_pixmap) と
// 同じ配置規則:
//   セルの大きさ = シート内の有効ページの最大幅・最大高さ (pt) × dpi/72 を四捨五入
//   各ページはセルに縦横比を保って収め、セル内で中央寄せ
//   セル間と外周に gap_px の隙間。空白セル (ページ番号 0 / 範囲外) は白のまま
// 高品質アンチエイリアス (supersample_max) も MuPDF と同じ方針で対応する (raster_rgb)。

/// 合成済みのシート (RGB8)
pub struct Sheet {
    pub rgb: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    /// セルの大きさ (pt)。画像 PDF のページ寸法の算出に使う
    pub cell_w_pt: f32,
    pub cell_h_pt: f32,
}

/// 入力 PDF を一度だけ開き、各シートを合成して順に `on_sheet` へ渡す
/// (メモリ上に同時に持つシートは 1 枚だけ)。
/// 描画できない場合 (PDF 以外、未対応機能、サイズ超過など) は Err。
#[allow(clippy::too_many_arguments)]
pub fn compose_sheets(
    path: &str,
    sheets: &[&[i32]],
    cols: i32,
    rows: i32,
    dpi: f32,
    gap_px: i32,
    supersample_max: i32,
    mut on_sheet: impl FnMut(usize, Sheet) -> Result<(), String>,
) -> Result<(), String> {
    if cols < 1 || rows < 1 || dpi.is_nan() || dpi <= 0.0 {
        return Err("invalid imposition parameters".into());
    }
    let pdf = load_pdf(path)?;
    let pages = pdf.pages();
    let settings = interpreter_settings();
    let cache = RenderCache::new();
    for (si, nums) in sheets.iter().enumerate() {
        let valid: Vec<Option<&Page<'_>>> = nums
            .iter()
            .map(|&n| usize::try_from(n - 1).ok().and_then(|i| pages.get(i)))
            .collect();
        let sheet = compose_one(
            &valid,
            &cache,
            &settings,
            cols,
            rows,
            dpi,
            gap_px,
            supersample_max,
        )?;
        on_sheet(si, sheet)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compose_one<'a>(
    cells: &[Option<&'a Page<'a>>],
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    cols: i32,
    rows: i32,
    dpi: f32,
    gap_px: i32,
    supersample_max: i32,
) -> Result<Sheet, String> {
    // セルの大きさ: 有効ページの最大寸法 (有効ページが無ければ A4)
    let (mut max_w, mut max_h) = (595.0f32, 842.0f32);
    let mut first = true;
    for page in cells.iter().flatten() {
        if let Some(feature) = unsupported_feature(page) {
            return Err(format!("unsupported feature: {feature}"));
        }
        let (w, h) = page.render_dimensions();
        if first {
            (max_w, max_h) = (w, h);
            first = false;
        } else {
            max_w = max_w.max(w);
            max_h = max_h.max(h);
        }
    }
    let scale = dpi / 72.0;
    let cell_w = (max_w * scale + 0.5) as i64;
    let cell_h = (max_h * scale + 0.5) as i64;
    let g = gap_px.max(0) as i64;
    let (cols_l, rows_l) = (cols as i64, rows as i64);
    let total_w = cols_l * cell_w + (cols_l + 1) * g;
    let total_h = rows_l * cell_h + (rows_l + 1) * g;
    if cell_w < 1 || cell_h < 1 || cell_w > u16::MAX as i64 || cell_h > u16::MAX as i64 {
        return Err(format!("unsupported cell size {cell_w}x{cell_h}"));
    }
    let total_bytes = (total_w as u128) * (total_h as u128) * 3;
    if total_bytes > 1024 * 1024 * 1024 {
        return Err(format!(
            "imposition: output too large ({total_w}x{total_h} @ 3ch = {}MB > 1024MB)",
            total_bytes / (1024 * 1024)
        ));
    }

    let (tw, th) = (total_w as usize, total_h as usize);
    let mut rgb = vec![255u8; tw * th * 3];
    for (i, cell) in cells.iter().enumerate() {
        let (col, row) = (i as i64 % cols_l, i as i64 / cols_l);
        if row >= rows_l {
            break;
        }
        let Some(page) = cell else { continue }; // 空白セルは白のまま
        let (pw, ph) = page.render_dimensions();
        if !(pw > 0.0 && ph > 0.0) {
            continue;
        }
        let fit = (cell_w as f32 / pw).min(cell_h as f32 / ph);
        // セル内の目標画素数 (四捨五入)。倍率は軸ごとに画素数/ページ寸法で合わせる
        let rw = ((pw * fit + 0.5) as i64).clamp(1, cell_w);
        let rh = ((ph * fit + 0.5) as i64).clamp(1, cell_h);
        let cell_rgb = raster_rgb(
            page,
            cache,
            settings,
            rw as u32,
            rh as u32,
            dpi,
            supersample_max,
        )?;
        let cell_x = g + col * (cell_w + g);
        let cell_y = g + row * (cell_h + g);
        let off_x = cell_x + (cell_w - rw) / 2;
        let off_y = cell_y + (cell_h - rh) / 2;
        let copy_w = rw.min(total_w - off_x);
        let copy_h = rh.min(total_h - off_y);
        if copy_w <= 0 || copy_h <= 0 {
            continue;
        }
        for r in 0..copy_h as usize {
            let s_start = r * rw as usize * 3;
            let d_start = ((off_y as usize + r) * tw + off_x as usize) * 3;
            let n = copy_w as usize * 3;
            rgb[d_start..d_start + n].copy_from_slice(&cell_rgb[s_start..s_start + n]);
        }
    }

    Ok(Sheet {
        rgb,
        width_px: total_w as u32,
        height_px: total_h as u32,
        cell_w_pt: max_w,
        cell_h_pt: max_h,
    })
}

/// 1 シートを合成して PNG / JPEG にエンコードして返す (render_imposition 用)
#[allow(clippy::too_many_arguments)]
pub fn render_sheet_encoded(
    path: &str,
    page_nums: &[i32],
    cols: i32,
    rows: i32,
    dpi: f32,
    gap_px: i32,
    png: bool,
    quality: u8,
    supersample_max: i32,
) -> Result<Vec<u8>, String> {
    let mut out = None;
    compose_sheets(
        path,
        &[page_nums],
        cols,
        rows,
        dpi,
        gap_px,
        supersample_max,
        |_, sheet| {
            out = Some(encode_rgb(
                &sheet.rgb,
                sheet.width_px,
                sheet.height_px,
                png,
                quality,
            )?);
            Ok(())
        },
    )?;
    out.ok_or_else(|| "no sheet".to_string())
}

/// RGB8 のピクセル列から、PDF の画像 XObject (DeviceRGB, 8bit) を作る。
///  - JPEG: jpegtran 方式で可逆最適化してから DCT のまま埋め込む (再圧縮なし)
///  - PNG : RGB を Flate で可逆圧縮して埋め込む
fn image_stream(
    rgb: Vec<u8>,
    width_px: u32,
    height_px: u32,
    png: bool,
    quality: u8,
) -> Result<lopdf::Stream, String> {
    use lopdf::{Stream, dictionary};
    let mut dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => width_px as i64,
        "Height" => height_px as i64,
        "ColorSpace" => "DeviceRGB",
        "BitsPerComponent" => 8,
    };
    if png {
        let mut st = Stream::new(dict, rgb);
        st.compress().map_err(|e| format!("flate: {e}"))?;
        Ok(st)
    } else {
        let jpeg = encode_rgb(&rgb, width_px, height_px, false, quality)?;
        // jpegtran 方式の可逆最適化 (ハフマン表の最適化 / プログレッシブ化、画素は不変)。
        // 小さくならない・画素が一致しない場合は元の JPEG をそのまま使う。
        let jpeg = crate::jpeg_optimize::optimize_or_keep(jpeg);
        dict.set("Filter", "DCTDecode");
        Ok(Stream::new(dict, jpeg))
    }
}

/// 1 ページ 1 枚の画像化 PDF を書き出す (compress::rasterize 用)。
/// `pages` は 1 ベースのページ番号 (None = 全ページ)。ページ寸法は元ページと同じ。
pub fn rasterize_pdf(
    input: &str,
    output: &str,
    dpi: f32,
    png: bool,
    quality: u8,
    pages: Option<&[i32]>,
    supersample_max: i32,
) -> Result<(), String> {
    let list: Vec<i32> = match pages {
        Some(p) if !p.is_empty() => p.to_vec(),
        _ => {
            let n = load_pdf(input)?.pages().len();
            (1..=n as i32).collect()
        }
    };
    rasterize_imposition_pdf(
        input,
        output,
        &list,
        1,
        1,
        1,
        dpi,
        0,
        png,
        quality,
        supersample_max,
    )
}

/// テキストを描かない 1 ページ 1 枚の画像化 PDF を書き出す (compress::rasterize_no_text 用)。
/// lopdf でテキスト描画命令 (Tj / TJ / \' / ") を除いた複製 PDF を作り、それを hayro で描く。
/// (hayro の描画デバイスは外から差し替えられないため、内容ストリーム側で除去する。)
pub fn rasterize_pdf_no_text(
    input: &str,
    output: &str,
    dpi: f32,
    png: bool,
    quality: u8,
    pages: Option<&[i32]>,
    supersample_max: i32,
) -> Result<(), String> {
    let data = std::fs::read(input).map_err(|e| format!("read: {e}"))?;
    let (stripped, stats) = crate::content_filter::remove_text_bytes(&data)?;
    eprintln!(
        "[render] no-text: removed {} text operator(s) in {} content stream(s)",
        stats.removed_ops, stats.streams
    );
    let dir = std::env::temp_dir().join("pdf-kozou");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("kozou_notext_{}.pdf", std::process::id()));
    std::fs::write(&tmp, &stripped).map_err(|e| format!("write temp: {e}"))?;
    let tmp_str = tmp.to_string_lossy().to_string();
    let result = rasterize_pdf(&tmp_str, output, dpi, png, quality, pages, supersample_max);
    let _ = std::fs::remove_file(&tmp);
    result
}

/// 面付け画像 PDF を書き出す (rasterize_imposition 用)。
/// 各シートを 1 枚の画像に合成し、1 PDF ページに埋め込む。PDF の組み立ては lopdf。
///  - JPEG: DCT のまま埋め込む (再圧縮なし)
///  - PNG : RGB を Flate で可逆圧縮して埋め込む
///    ページ寸法 (pt) は MuPDF 実装と同じ: cols*cell_w + (cols+1)*gap (gap は px→pt 換算)。
#[allow(clippy::too_many_arguments)]
pub fn rasterize_imposition_pdf(
    input: &str,
    output: &str,
    sheet_pages: &[i32],
    cells_per_sheet: usize,
    cols: i32,
    rows: i32,
    dpi: f32,
    gap_px: i32,
    png: bool,
    quality: u8,
    supersample_max: i32,
) -> Result<(), String> {
    use lopdf::{Document, Object, Stream, dictionary};

    if cells_per_sheet == 0 {
        return Err("cells_per_sheet is 0".into());
    }
    let sheets: Vec<&[i32]> = sheet_pages.chunks(cells_per_sheet).collect();
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids: Vec<Object> = Vec::new();
    let g_pt = if gap_px > 0 {
        gap_px as f32 * 72.0 / dpi
    } else {
        0.0
    };

    compose_sheets(
        input,
        &sheets,
        cols,
        rows,
        dpi,
        gap_px,
        supersample_max,
        |_, sheet| {
            let img_stream =
                image_stream(sheet.rgb, sheet.width_px, sheet.height_px, png, quality)?;
            let img_id = doc.add_object(img_stream);

            let page_w = cols as f32 * sheet.cell_w_pt + (cols + 1) as f32 * g_pt;
            let page_h = rows as f32 * sheet.cell_h_pt + (rows + 1) as f32 * g_pt;
            let content = format!("q\n{page_w:.4} 0 0 {page_h:.4} 0 0 cm\n/Im0 Do\nQ\n");
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), page_w.into(), page_h.into()],
                "Resources" => dictionary! {
                    "XObject" => dictionary! { "Im0" => img_id },
                },
                "Contents" => content_id,
            });
            kids.push(page_id.into());
            Ok(())
        },
    )?;

    if kids.is_empty() {
        return Err("no sheets".into());
    }
    let count = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => count,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(output).map_err(|e| format!("save: {e}"))?;
    Ok(())
}

// ── 面付け解除 (ページを cols×rows のセルに分けて 1 セルずつ画像化) ─────────────
//
// MuPDF 実装 (mupdf_safe.c の kozou_render_cell / kozou_split_imposition_pdf) と同じ規則:
//   ページ (回転後の表示寸法) を cols×rows に均等分割し、(cell_row, cell_col) の 1 セルだけを描く
//   (行は上から、列は左から)。セルの画素数 = セル寸法 (pt) × dpi/72 の四捨五入
//   ページ番号 0 (空白セル) は白紙ページ。寸法は最初の有効セルと同じ (無ければ A4 相当)
//   範囲外のページ番号は読み飛ばす

/// 描画した 1 セル (RGB8)
struct CellImage {
    rgb: Vec<u8>,
    width_px: u32,
    height_px: u32,
    /// セルの大きさ (pt)。画像 PDF のページ寸法に使う
    cell_w_pt: f32,
    cell_h_pt: f32,
}

#[allow(clippy::too_many_arguments)]
fn render_cell<'a>(
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    cols: i32,
    rows: i32,
    cell_row: i32,
    cell_col: i32,
    dpi: f32,
    supersample_max: i32,
) -> Result<CellImage, String> {
    if cols < 1 || rows < 1 || dpi.is_nan() || dpi <= 0.0 {
        return Err("invalid split parameters".into());
    }
    if cell_row < 0 || cell_row >= rows || cell_col < 0 || cell_col >= cols {
        return Err(format!(
            "cell ({cell_row},{cell_col}) out of range ({rows}x{cols})"
        ));
    }
    if let Some(feature) = unsupported_feature(page) {
        return Err(format!("unsupported feature: {feature}"));
    }
    let (pw, ph) = page.render_dimensions();
    if !(pw > 0.0 && ph > 0.0) {
        return Err("empty page".into());
    }
    let cw = pw / cols as f32;
    let ch = ph / rows as f32;
    let scale = dpi / 72.0;
    let px_w = ((cw * scale + 0.5) as i64).max(1);
    let px_h = ((ch * scale + 0.5) as i64).max(1);
    if px_w > u16::MAX as i64 || px_h > u16::MAX as i64 {
        return Err(format!("unsupported cell size {px_w}x{px_h}"));
    }
    let total_bytes = (px_w as u128) * (px_h as u128) * 3;
    if total_bytes > 1024 * 1024 * 1024 {
        return Err(format!(
            "split: output too large ({px_w}x{px_h} @ 3ch = {}MB > 1024MB)",
            total_bytes / (1024 * 1024)
        ));
    }
    let rgb = raster_rgb_region(
        page,
        cache,
        settings,
        px_w as u32,
        px_h as u32,
        dpi,
        supersample_max,
        (cell_col as f32 * cw, cell_row as f32 * ch, cw, ch),
    )?;
    Ok(CellImage {
        rgb,
        width_px: px_w as u32,
        height_px: px_h as u32,
        cell_w_pt: cw,
        cell_h_pt: ch,
    })
}

/// 面付け解除した 1 セルを PNG / JPEG にエンコードして返す (split_cell_render 用)。
/// `page_no` は 1 始まり。
#[allow(clippy::too_many_arguments)]
pub fn render_split_cell_encoded(
    path: &str,
    page_no: i32,
    cols: i32,
    rows: i32,
    cell_row: i32,
    cell_col: i32,
    dpi: f32,
    png: bool,
    quality: u8,
    supersample_max: i32,
) -> Result<Vec<u8>, String> {
    let pdf = load_pdf(path)?;
    let pages = pdf.pages();
    let page = usize::try_from(page_no - 1)
        .ok()
        .and_then(|i| pages.get(i))
        .ok_or_else(|| format!("page {page_no} out of range ({})", pages.len()))?;
    let settings = interpreter_settings();
    let cache = RenderCache::new();
    let cell = render_cell(
        page,
        &cache,
        &settings,
        cols,
        rows,
        cell_row,
        cell_col,
        dpi,
        supersample_max,
    )?;
    encode_rgb(&cell.rgb, cell.width_px, cell.height_px, png, quality)
}

/// 面付け解除した 1 セルを SVG にする (split_cell_render 用)。`page_no` は 1 始まり。
///
/// ページ全体を hayro-svg で SVG にし、ルート要素の viewBox をセルの矩形にする。ベクターのまま
/// 切り出せるが、セルの外の内容も (表示されないだけで) データには残る。MuPDF 版も同様に、
/// ページ全体をセル寸法の SVG デバイスへ描いている。
pub fn render_split_cell_svg(
    path: &str,
    page_no: i32,
    cols: i32,
    rows: i32,
    cell_row: i32,
    cell_col: i32,
) -> Result<String, String> {
    if cols < 1 || rows < 1 || cell_row < 0 || cell_row >= rows || cell_col < 0 || cell_col >= cols
    {
        return Err(format!(
            "cell ({cell_row},{cell_col}) out of range ({rows}x{cols})"
        ));
    }
    let page_index = page_no.checked_sub(1).ok_or("invalid page number")?;
    let page = render_svg_page(path, page_index)?;
    let cw = page.page_w_pt / cols as f32;
    let ch = page.page_h_pt / rows as f32;
    crop_svg_root(
        &page.svg,
        cell_col as f32 * cw,
        cell_row as f32 * ch,
        cw,
        ch,
    )
}

/// SVG のルート要素の viewBox / width / height を、指定した矩形に置き換える。
fn crop_svg_root(svg: &str, x: f32, y: f32, w: f32, h: f32) -> Result<String, String> {
    let start = svg.find("<svg").ok_or("no <svg> element")?;
    let end = start + svg[start..].find('>').ok_or("unterminated <svg> tag")?;
    let mut tag = svg[start..end].to_string();
    for (name, value) in [
        ("viewBox", format!("{x} {y} {w} {h}")),
        ("width", w.to_string()),
        ("height", h.to_string()),
    ] {
        let key = format!(" {name}=\"");
        let from = tag
            .find(&key)
            .ok_or_else(|| format!("<svg> has no {name}"))?
            + key.len();
        let to = from + tag[from..].find('"').ok_or("unterminated attribute")?;
        tag.replace_range(from..to, &value);
    }
    Ok(format!("{}{tag}{}", &svg[..start], &svg[end..]))
}

/// 面付け解除して画像 PDF を書き出す (split_imposition_pdf 用)。
/// `cells` は出力順の [ページ(1 始まり。0 = 白紙), 行, 列]。1 セルが 1 PDF ページ。
/// PDF の組み立ては lopdf (JPEG は DCT のまま、PNG は Flate)。
#[allow(clippy::too_many_arguments)]
pub fn split_cells_pdf(
    input: &str,
    output: &str,
    cells: &[[i32; 3]],
    cols: i32,
    rows: i32,
    dpi: f32,
    png: bool,
    quality: u8,
    supersample_max: i32,
) -> Result<(), String> {
    use lopdf::{Document, Object, Stream, dictionary};

    if cols < 1 || rows < 1 || dpi.is_nan() || dpi <= 0.0 {
        return Err("invalid split parameters".into());
    }
    let pdf = load_pdf(input)?;
    let pages = pdf.pages();
    if pages.is_empty() {
        return Err("document has no pages".into());
    }
    let settings = interpreter_settings();
    let cache = RenderCache::new();

    // 白紙ページの寸法: 最初の有効セルの大きさ (無ければ A4 相当)
    let mut blank = (595.0f32, 842.0f32);
    for c in cells {
        if let Some(p) = usize::try_from(c[0] - 1).ok().and_then(|i| pages.get(i)) {
            let (w, h) = p.render_dimensions();
            if w > 0.0 && h > 0.0 {
                blank = (w / cols as f32, h / rows as f32);
            }
            break;
        }
    }

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids: Vec<Object> = Vec::new();

    for c in cells {
        if c[0] < 1 {
            // 空白セル
            let content_id = doc.add_object(Stream::new(dictionary! {}, b" ".to_vec()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), blank.0.into(), blank.1.into()],
                "Resources" => dictionary! {},
                "Contents" => content_id,
            });
            kids.push(page_id.into());
            continue;
        }
        let Some(page) = usize::try_from(c[0] - 1).ok().and_then(|i| pages.get(i)) else {
            continue; // 範囲外のページは読み飛ばす (MuPDF 実装と同じ)
        };
        let cell = render_cell(
            page,
            &cache,
            &settings,
            cols,
            rows,
            c[1],
            c[2],
            dpi,
            supersample_max,
        )?;
        let img_stream = image_stream(cell.rgb, cell.width_px, cell.height_px, png, quality)?;
        let img_id = doc.add_object(img_stream);
        let content = format!(
            "q\n{:.4} 0 0 {:.4} 0 0 cm\n/Im0 Do\nQ\n",
            cell.cell_w_pt, cell.cell_h_pt
        );
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), cell.cell_w_pt.into(), cell.cell_h_pt.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im0" => img_id },
            },
            "Contents" => content_id,
        });
        kids.push(page_id.into());
    }

    if kids.is_empty() {
        return Err("no pages".into());
    }
    let count = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => count,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(output).map_err(|e| format!("save: {e}"))?;
    Ok(())
}

// ── キープテキスト (背景ラスタ + テキスト層) ─────────────────────────────────
//
// 非テキスト要素 (画像・図形) を 1 ページ 1 枚の背景ラスタに焼き込み、テキストは
// 元のフォントのままベクターで残す。流れ:
//   1. テキスト層: lopdf で内容ストリームからテキスト以外の描画を除く (content_filter::TextOnly)
//   2. 背景: lopdf でテキストを除いた複製を hayro で描く (content_filter::RemoveText)
//   3. 背景画像をページ内容の先頭に重ね、選ばれなかったページを落として保存
// ページの /Rotate は、背景画像の配置行列で吸収する (テキスト層はページの座標系のまま)。
//
// 未対応 (Err を返し、呼び出し側が MuPDF にフォールバックする):
//   - 部分的に隠れたテキストの隠し直し (呼び出し側が事前に検出して使い分ける)
//   - Tr 4〜7、外観ストリームを持つ注釈、種類不明の XObject、/UserUnit != 1
//   - ページ指定が昇順・重複なしでない場合

/// 数値オブジェクト (参照を含む) を f32 にする
fn num_of(doc: &lopdf::Document, o: &lopdf::Object) -> Option<f32> {
    use lopdf::Object;
    match o {
        Object::Integer(i) => Some(*i as f32),
        Object::Real(r) => Some(*r),
        Object::Reference(id) => doc.get_object(*id).ok().and_then(|o| num_of(doc, o)),
        _ => None,
    }
}

/// 継承を考慮してページの属性を探す (最も近い祖先のもの)
fn inherited<'a>(
    doc: &'a lopdf::Document,
    page_id: lopdf::ObjectId,
    key: &[u8],
) -> Option<&'a lopdf::Object> {
    let mut node = page_id;
    for _ in 0..32 {
        let d = doc.get_dictionary(node).ok()?;
        if let Ok(v) = d.get(key) {
            return Some(v);
        }
        node = d.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

fn box_of(doc: &lopdf::Document, page_id: lopdf::ObjectId, key: &[u8]) -> Option<[f32; 4]> {
    let obj = inherited(doc, page_id, key)?;
    let obj = match obj {
        lopdf::Object::Reference(id) => doc.get_object(*id).ok()?,
        o => o,
    };
    let a = obj.as_array().ok()?;
    if a.len() != 4 {
        return None;
    }
    let v: Vec<f32> = a.iter().filter_map(|o| num_of(doc, o)).collect();
    if v.len() != 4 {
        return None;
    }
    Some([
        v[0].min(v[2]),
        v[1].min(v[3]),
        v[0].max(v[2]),
        v[1].max(v[3]),
    ])
}

/// 表示領域 (CropBox ∩ MediaBox) と、正規化した /Rotate (0/90/180/270)
fn page_geometry(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Result<([f32; 4], i32), String> {
    let media = box_of(doc, page_id, b"MediaBox").ok_or("no MediaBox")?;
    let b = match box_of(doc, page_id, b"CropBox") {
        Some(c) => [
            media[0].max(c[0]),
            media[1].max(c[1]),
            media[2].min(c[2]),
            media[3].min(c[3]),
        ],
        None => media,
    };
    if !(b[2] > b[0] && b[3] > b[1]) {
        return Err("empty page box".into());
    }
    if let Some(u) = inherited(doc, page_id, b"UserUnit").and_then(|o| num_of(doc, o))
        && (u - 1.0).abs() > 1e-6
    {
        return Err("UserUnit != 1".into());
    }
    let rot = inherited(doc, page_id, b"Rotate")
        .and_then(|o| num_of(doc, o))
        .map(|r| (r as i32).rem_euclid(360))
        .unwrap_or(0);
    if rot % 90 != 0 {
        return Err(format!("unsupported /Rotate {rot}"));
    }
    Ok((b, rot))
}

/// 背景画像 (単位正方形) を表示領域 `b` いっぱいに、ページの回転 `rot` を打ち消して置く行列
fn background_matrix(b: [f32; 4], rot: i32) -> [f32; 6] {
    let (x0, y0, x1, y1) = (b[0], b[1], b[2], b[3]);
    let (w, h) = (x1 - x0, y1 - y0);
    match rot {
        90 => [0.0, h, -w, 0.0, x1, y0],
        180 => [-w, 0.0, 0.0, -h, x1, y1],
        270 => [0.0, -h, w, 0.0, x0, y1],
        _ => [w, 0.0, 0.0, h, x0, y0],
    }
}

/// 隠し直しパッチ (cover_patch) を作るために、ページごとに持っておく情報
struct CoverJob {
    /// パッチを置いてよい範囲 (画素座標の矩形)
    zones: Vec<[f64; 4]>,
    /// 覆いを文字層へ残した範囲 (画素座標の矩形)。縁の境目を隠す帯を、`nt` の画素で敷く
    seams: Vec<[f64; 4]>,
    pno: i32,
    page_id: lopdf::ObjectId,
    tw: u32,
    th: u32,
    /// テキストを除いた描画 (等倍 = 超解像度なし。`full` / `comp` と同じ条件で描いた画素)
    nt: Vec<u8>,
    /// 実際に埋め込む背景画像を復号した画素 (JPEG のときは圧縮後の画素)
    bg: Vec<u8>,
    /// 背景画像を置く行列
    bg_m: [f32; 6],
}

/// 埋め込む JPEG を RGB8 に復号する (パッチの土台を、実際の背景画素に揃えるため)
fn decode_jpeg_rgb(jpeg: &[u8], tw: u32, th: u32) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)
        .map_err(|e| format!("jpeg decode: {e}"))?
        .to_rgb8();
    if img.width() != tw || img.height() != th {
        return Err(format!(
            "jpeg decode: size mismatch {}x{} vs {tw}x{th}",
            img.width(),
            img.height()
        ));
    }
    Ok(img.into_raw())
}

/// キープテキストの画像化 PDF (1up) を書き出す。`pages` は 1 ベース・昇順・重複なし (None = 全ページ)。
///
/// `cover_pages`: 隠し直しパッチ (cover_patch) を試すページ (1 ベース。None = 選んだ全ページ)。
/// 元の PDF で後から描いた物にテキストの一部が隠れていたページを渡す。そのページだけ、
/// 元の描画と出力の描画を hayro で比べ、見え方が違う箇所を、背景の画素で作ったマスク付きパッチで
/// テキストの上から隠し直す。
#[allow(clippy::too_many_arguments)]
pub fn keep_text_pdf(
    input: &str,
    output: &str,
    dpi: f32,
    png: bool,
    quality: u8,
    pages: Option<&[i32]>,
    supersample_max: i32,
    cover_pages: Option<&[i32]>,
) -> Result<(), String> {
    use crate::content_filter::{self, Mode};
    use lopdf::{Document, Object, Stream, dictionary};

    let data = std::fs::read(input).map_err(|e| format!("read: {e}"))?;
    if !data[..data.len().min(1024)]
        .windows(5)
        .any(|w| w == b"%PDF-")
    {
        return Err("not a PDF".into());
    }

    // 1) テキスト層
    let mut doc = Document::load_mem(&data).map_err(|e| format!("lopdf load: {e}"))?;
    if doc.is_encrypted() {
        return Err("encrypted".into());
    }
    // 覆い (文字の上に半透明に重なるベクターの Form) は、写真などの上でなければ、背景に焼かず
    // ベクターのまま文字層に残す (文字との描画順が元のままになり、文字がにじまない)。
    let settings = interpreter_settings();
    let dpi_f = dpi.max(1.0);
    let n_doc = doc.get_pages().len() as i32;
    let selected_pre: Vec<i32> = match pages {
        Some(p) if !p.is_empty() => p
            .iter()
            .copied()
            .filter(|&x| x >= 1 && x <= n_doc)
            .collect(),
        _ => (1..=n_doc).collect(),
    };
    let bake_all = crate::keeptext_mode::hayro_bake_all();
    let CoverPlan {
        covers: cover_set,
        bg_covers,
        nts: plain_nts,
        patch_zones,
        seam_zones,
        bake_pixels: bake_by_page,
        n_glyph,
    } = plan_cover_layers(&doc, &data, &selected_pre, dpi_f, &settings, bake_all);
    let tstats = content_filter::transform_covers(&mut doc, Mode::TextOnly, &cover_set)?;
    // 2) 背景 (テキストと覆いを除いた複製を hayro で描く)。新方式で字形クリップを付けた覆いは、
    //    背景から外さず、そのまま焼き込む (文字層の覆いは字形の形に絞って重ねる)
    let (no_text, _) = content_filter::remove_text_bytes_covers(&data, &bg_covers)?;
    let nt_pdf = Pdf::new(no_text).map_err(|e| format!("hayro load: {e:?}"))?;
    let nt_pages = nt_pdf.pages();
    let lo_pages = doc.get_pages();
    if nt_pages.len() != lo_pages.len() {
        return Err("page count mismatch".into());
    }
    let n = lo_pages.len() as i32;
    let selected: Vec<i32> = match pages {
        Some(p) if !p.is_empty() => p.to_vec(),
        _ => (1..=n).collect(),
    };
    if selected.iter().any(|&p| p < 1 || p > n) || selected.windows(2).any(|w| w[0] >= w[1]) {
        return Err("page list must be ascending, unique and within the document".into());
    }

    let cache = RenderCache::new();
    let scale = dpi_f / 72.0;
    let mut covers: Vec<CoverJob> = Vec::new();
    for &pno in &selected {
        let page = nt_pages
            .get((pno - 1) as usize)
            .ok_or_else(|| format!("page {pno} out of range"))?;
        if let Some(feature) = unsupported_feature(page) {
            return Err(format!("page {pno}: unsupported feature: {feature}"));
        }
        let (pw, ph) = page.render_dimensions();
        let (tw, th) = ((pw * scale).ceil(), (ph * scale).ceil());
        if !(tw >= 1.0 && th >= 1.0 && tw <= u16::MAX as f32 && th <= u16::MAX as f32) {
            return Err(format!("page {pno}: unsupported pixmap size {tw}x{th}"));
        }
        let (tw, th) = (tw as u32, th as u32);
        let mut rgb = raster_rgb(page, &cache, &settings, tw, th, dpi_f, supersample_max)?;
        // 文字層へ残した画像の覆い (顔隠しのアイコンなど) の、不透明な画素を背景へ焼き込む。
        // 背景は覆いを除いた下層なので、そのままだと覆いの下の写真 (顔) が背景に残り、
        // 文字層の覆いを外すと見えてしまう。焼いても、同じ覆いを重ねる見え方は変わらない
        if let (Some(nt), Some(idx)) = (plain_nts.get(&pno), bake_by_page.get(&pno)) {
            let n = crate::cover_patch::bake_pixels(&mut rgb, nt, idx);
            eprintln!(
                "[render] cover p{pno}: {n} opaque px of kept image cover(s) baked into the background (privacy)"
            );
        }
        // 覆いを層分割したページ (背景 rgb は覆いを除いた下層)。その元の見た目 (文字だけを除いた
        // 描画) は plan_cover_layers が等倍で描いてある
        let layered = plain_nts.get(&pno);
        // 隠し直しパッチを試すページ。パッチの位置は、add_cover_patches が、元で文字が隠れている画素
        // (文字だけを描いた画素があり、元の描画には文字が見えない画素) の近くに限る。元の描画と出力の
        // 描画の差は、文字の描き方の違い・縁の画素のずれでも出るため、ページ全体で比べると、不要な
        // パッチが大量にできる。plan_cover_layers が求めた範囲 (zones) も、その範囲に加える
        let zones = patch_zones.get(&pno).cloned().unwrap_or_default();
        let seams = seam_zones.get(&pno).cloned().unwrap_or_default();
        let want_cover = layered.is_some()
            || !zones.is_empty()
            || match cover_pages {
                None => true,
                Some(c) => c.contains(&pno),
            };
        // 隠し直しの比較 (nt / full / comp) は、超解像度を使わず等倍で行う。超解像度で描いた
        // 出力ページ (comp) は、背景画像を拡大→箱平均で戻すため埋め込んだ背景 (bg) と一致せず、
        // 背景の輪郭や細線がすべて「テキスト画素で見え方が違う」と判定され、巨大なパッチ
        // (無損失 RGB + SMask) が大量に付いてファイルが肥大化する。等倍なら comp の背景は bg と
        // 画素単位で一致する。パッチの画素 (bg + (full - nt)) は差分だけを使うので、
        // 背景自体は超解像度のままでよい。
        let (nt_rgb, bg_png) = if want_cover {
            let nt = if let Some(p) = layered {
                p.clone()
            } else if supersample_mult(dpi_f, supersample_max, tw, th) > 1 {
                raster_rgb(page, &cache, &settings, tw, th, dpi_f, 1)?
            } else {
                rgb.clone()
            };
            (
                Some(nt),
                if png && layered.is_none() {
                    Some(rgb.clone())
                } else {
                    None
                },
            )
        } else {
            (None, None)
        };
        let bg_stream = image_stream(rgb, tw, th, png, quality)?;
        let cover_src = match nt_rgb {
            Some(nt) => {
                // 層分割したページは、パッチの土台を「覆いを含む、文字だけを除いた描画」にする。
                // 出力ページ (背景 + 文字 + 覆い) との差は文字の画素だけになり、残った食い違いだけが
                // パッチになる (背景は覆いを除いた下層なので、背景の画素は土台に使えない)。
                let bg = if layered.is_some() {
                    nt.clone()
                } else {
                    match bg_png {
                        Some(b) => b,
                        None => decode_jpeg_rgb(&bg_stream.content, tw, th)?,
                    }
                };
                Some((nt, bg))
            }
            None => None,
        };
        let img_id = doc.add_object(bg_stream);

        // 表示領域とページ寸法の整合を確認してから背景を置く
        let page_id = lo_pages[&(pno as u32)];
        let (b, rot) = page_geometry(&doc, page_id)?;
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let (ew, eh) = if rot % 180 == 0 { (w, h) } else { (h, w) };
        if (ew - pw).abs() > 1.0 || (eh - ph).abs() > 1.0 {
            return Err(format!(
                "page {pno}: page box mismatch ({ew}x{eh} vs {pw}x{ph})"
            ));
        }
        let m = background_matrix(b, rot);
        if let Some((nt, bg)) = cover_src {
            covers.push(CoverJob {
                zones,
                seams,
                pno,
                page_id,
                tw,
                th,
                nt,
                bg,
                bg_m: m,
            });
        }
        let content = format!(
            "q {:.5} {:.5} {:.5} {:.5} {:.5} {:.5} cm /KozouBg Do Q\n",
            m[0], m[1], m[2], m[3], m[4], m[5]
        );
        let bg_content = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        // Contents の先頭に背景を重ねる (内容ストリームの並びは保つ)
        let mut contents: Vec<Object> = vec![bg_content.into()];
        contents.extend(doc.get_page_contents(page_id).into_iter().map(Object::from));
        // Resources (TextOnly 変換で、ページ自身の辞書として持たせてある) に背景を登録する
        let page_dict = doc
            .get_object_mut(page_id)
            .and_then(Object::as_dict_mut)
            .map_err(|e| format!("page dict: {e}"))?;
        page_dict.set("Contents", Object::Array(contents));
        let res = page_dict
            .get_mut(b"Resources")
            .and_then(Object::as_dict_mut)
            .map_err(|e| format!("page resources: {e}"))?;
        if !res.has(b"XObject") {
            res.set("XObject", Object::Dictionary(lopdf::Dictionary::new()));
        }
        res.get_mut(b"XObject")
            .and_then(Object::as_dict_mut)
            .map_err(|e| format!("page XObject: {e}"))?
            .set("KozouBg", Object::Reference(img_id));
    }

    // 部分的に隠れていたテキストを、背景の画素のパッチで隠し直す
    let mut n_patches = 0usize;
    if !covers.is_empty() {
        n_patches = add_cover_patches(&mut doc, &data, &covers, dpi_f, &settings)?;
    }

    // 選ばれなかったページを落とし、不要になったオブジェクトを捨てる
    let drop: Vec<u32> = lo_pages
        .keys()
        .copied()
        .filter(|k| !selected.contains(&(*k as i32)))
        .collect();
    if !drop.is_empty() {
        doc.delete_pages(&drop);
    }
    // テキスト層が使う元のフォントのうち、文字コードが GID の CID キー付き CFF は、charset で引く
    // ビューワでも表示できるように直す (直す前のフォントファイルは、次の prune で取り除かれる)
    let gid_fixed = crate::font_gidfix_lopdf::fix_gid_coded_cid_fonts(&mut doc);
    if gid_fixed.total() > 0 {
        eprintln!("[render] keep-text: fixed {}", gid_fixed.describe());
    }
    // ToUnicode が、グリフを康熙部首・CJK 互換漢字に対応づけているものは、通常の漢字に直す
    // (コピーや検索で、部首文字のままにならないようにする。見た目は変わらない)
    let tu_fixed = crate::tounicode_fix_lopdf::fix_tounicode_radicals(&mut doc);
    if tu_fixed > 0 {
        eprintln!(
            "[render] keep-text: fixed {tu_fixed} ToUnicode CMap(s) (radicals / compatibility ideographs)"
        );
    }
    doc.prune_objects();
    doc.compress();
    doc.save(output).map_err(|e| format!("save: {e}"))?;
    eprintln!(
        "[render] keep-text: {} page(s); text layer: {} paint op(s) neutralized, {} image op(s) removed; vector cover form(s): {} ({} baked into the background + glyph-clipped, {}); cover patches: {}",
        selected.len(),
        tstats.neutralized_paints,
        tstats.removed_images,
        cover_set.len(),
        n_glyph,
        if bake_all {
            "bake+glyph clip"
        } else {
            "separate text layer"
        },
        n_patches
    );
    Ok(())
}

/// 覆いの層分割を検証する最大回数 (食い違いが多いとき、覆いを 1 つずつ外して再検証する)
const MAX_LAYER_TRIES: usize = 6;

/// 食い違いの画素が、覆いの外接矩形にこの数以上あれば、その覆いが原因とみなして外す
const LAYER_ERR_PER_COVER: usize = 8;

/// `bytes` の PDF の `idx` ページ目を、`tw`×`th` の RGB8 に等倍で描く。
fn render_page_1x(
    bytes: Vec<u8>,
    idx: usize,
    tw: u32,
    th: u32,
    dpi: f32,
    settings: &InterpreterSettings,
) -> Result<Vec<u8>, String> {
    let pdf = Pdf::new(bytes).map_err(|e| format!("hayro load: {e:?}"))?;
    let pages = pdf.pages();
    let page = pages
        .get(idx)
        .ok_or_else(|| format!("page {idx} out of range"))?;
    let cache = RenderCache::new();
    raster_rgb(page, &cache, settings, tw, th, dpi, 1)
}

/// 覆い `set` を背景から抜いて文字層へ移したときの、見え方の検証 (cover_patch::layering_errors)。
/// 結果と、食い違いの画素マスクを返す。描けない・変換できないときは None。
#[allow(clippy::too_many_arguments)]
fn check_cover_layering(
    data: &[u8],
    set: &crate::content_filter::Covers,
    idx: usize,
    tw: u32,
    th: u32,
    dpi: f32,
    settings: &InterpreterSettings,
    nt: &[u8],
    near: &[bool],
) -> Option<(crate::cover_patch::LayerCheck, Vec<bool>)> {
    use crate::content_filter;
    let below_pdf = content_filter::remove_text_bytes_covers(data, set).ok()?.0;
    let cw_pdf = content_filter::covers_only_bytes(data, set, false).ok()?;
    let cb_pdf = content_filter::covers_only_bytes(data, set, true).ok()?;
    let below = render_page_1x(below_pdf, idx, tw, th, dpi, settings).ok()?;
    let cw = render_page_1x(cw_pdf, idx, tw, th, dpi, settings).ok()?;
    let cb = render_page_1x(cb_pdf, idx, tw, th, dpi, settings).ok()?;
    crate::cover_patch::layering_errors(nt, &below, &cw, &cb, near, tw, th)
}

/// 1 ページで、覆いが文字を隠しているかを画素で確かめる候補の最大数 (描画回数の上限)
const MAX_COVER_TESTS: usize = 96;

/// 文字の縁取りの図形 (文字の輪郭に沿った線・塗り) の候補を、1 ページで調べる最大数
const MAX_DECOR_TESTS: usize = 48;

/// 覆いの描画を絞る範囲 (隠された文字の画素を近くのものごとにまとめた矩形) の、まとめる距離と余白 (画素)
const ZONE_TILE_PX: u32 = 8;
const ZONE_PAD_PX: u32 = 3;
/// 画像の 1 回の描画 (顔や文字に掛かるキラキラなど) を文字層に残す範囲の余白 (画素)。
/// 範囲の外は背景に焼くので、狭いほど、文字層に別部品として残る部分が小さくなる。縁は、弱い判定まで
/// 広げた画素 (`grow_zone_mask`) で決まるので、余白は文字の縁のにじみ 3 画素分だけにする
const CLIP_ZONE_PAD_PX: u32 = 3;

/// 覆い 1 件の情報: (覆い, 外接矩形 (画素), 描画を絞る範囲 (ストリームのユーザー空間の四角形の
/// 一覧。空 = 絞らない), 文字層に残す範囲 (zone) の矩形 (画素))
type CoverEntry = (
    crate::content_filter::CoverKey,
    [f64; 4],
    Vec<[f64; 8]>,
    Vec<[f64; 4]>,
);

/// 覆いの集合 (描画を絞る範囲つき)
fn covers_with_clips(k: &[CoverEntry]) -> crate::content_filter::Covers {
    let mut set = crate::content_filter::Covers::from_keys(k.iter().map(|(key, _, _, _)| *key));
    for (key, _, clip, _) in k {
        set.set_clip(key, clip);
    }
    set
}

/// `plan_cover_layers` の結果
struct CoverPlan {
    /// 文字層へ残す覆い (字形クリップの指定を含む)
    covers: crate::content_filter::Covers,
    /// 背景 (文字を除いた描画) から取り除く覆い。字形クリップを付けた覆い (背景へ焼き込む) を除いた残り
    bg_covers: crate::content_filter::Covers,
    /// 層分割するページ → そのページの「文字だけを除いた描画」(等倍 RGB8)
    nts: HashMap<i32, Vec<u8>>,
    /// ページ → 隠し直しパッチを置いてよい範囲 (画素座標の矩形)
    patch_zones: HashMap<i32, Vec<[f64; 4]>>,
    /// ページ → 覆いを文字層へ残した範囲 (境目を隠す帯用。背景から外した覆いの分だけ)
    seam_zones: HashMap<i32, Vec<[f64; 4]>>,
    /// ページ → 背景へ焼き込む不透明な画素 (背景から外した覆いの分だけ)
    bake_pixels: HashMap<i32, Vec<u32>>,
    /// 字形クリップを付けた覆いの数
    n_glyph: usize,
}

/// 字形クリップのため、覆いの外接矩形のまわり何画素までの字形を集めるか
const GLYPH_NEAR_PAD_PX: f64 = 2.0;

/// 覆い (元の画像・Form・パスの塗り。content_filter::find_cover_candidates) のうち、背景に焼かず
/// 元のまま文字層に残すものと、そのページを決める。
///
/// 戻り値: (残す覆いの集合, 層分割するページ → そのページの「文字だけを除いた描画」(等倍 RGB8),
///          ページ → 隠し直しパッチ (cover_patch) を置いてよい範囲 (画素座標の矩形。覆いが文字を
///          隠している画素の近く)。範囲の無いページには、パッチを作らない)。
///
/// 覆いは「文字より後に描かれる」だけでは、文字を隠しているとは限らない (吹き出し・シール・顔アイコン
/// などは、自分の文字より奥にあることが多い)。そこで次の順に絞る。
/// 1. 外接矩形の中に、文字の中身の画素がある候補だけを調べる。文字の画素は、文字だけを白地・黒地に
///    描いた 2 枚から求める (白い文字も拾える。覆いに隠れた文字も含む)。
/// 2. 1 つずつ、文字と「その覆いだけ」を元の描画順で重ねた描画 (文字層と同じ構成) を、文字だけの
///    描画と比べる。文字の中身の画素が変わる (= 覆いが文字より後に描かれ、実際に文字を隠す・染める)
///    覆いだけを調べる。文字が覆いより上に描かれている覆いは、文字を隠していないので一枚画像に焼き込む。
/// 3. 画像の 1 回の描画 (CoverKey::Draw) は、不透明でも半透明でも、文字を隠している範囲 (隠された
///    文字の画素を、近くのものごとにまとめた狭い矩形) に絞って文字層に残す。範囲の外は背景に焼き込む
///    (範囲の内外で二重に掛からない)。
///    それ以外 (Form・パスの塗り) で、文字を隠している部分が不透明な覆いは、背景に焼き込み、隠した
///    文字だけを隠し直しパッチ (背景と同じ画素の写し。元で文字が見えている画素には置かない) で再現する。
///    半透明な覆いは、元のオブジェクトのまま文字層に残す (パッチにすると文字まで画素になる)。
///    不透明かどうかは、覆いだけを白地・黒地に描いた画素で実測する (ソフトマスクの画像は ca = 1 でも
///    半透明)。
/// 4. 覆いを背景から抜くと、元の描画順で覆いより後に描かれる画像・図形が、覆いの下に回ってしまう
///    ことがある。そこで、覆いを抜いた背景に覆いの層 (白地・黒地の 2 回の描画から復元) を重ねた
///    予測が、元の「文字を除いた描画」と一致するかを画素で確かめる。食い違いがあれば、その画素を
///    外接矩形に含む覆いを外して再検証する (食い違いを含む覆いが無ければ、最も早く描かれた覆いを外す)。
///    外した覆いが文字を隠していたページは、隠し直しパッチの対象にする。
///    判定できない (描画・変換に失敗した、回転ページなど) ページは対象にしない。
///
/// `bake_all` (新方式): 文字層へ残す覆いのうち、文字の字形の形にクリップできるものは、背景へも全て焼き込む
/// (背景から外さない)。文字層の覆いは字形の形に絞って重ねるので、二重に掛かる画素ができない。覆いを外しても
/// 覆いの下の顔などが背景に残らない。字形に絞れない覆いは、従来どおり背景から外して文字層へ残す。
fn plan_cover_layers(
    doc: &lopdf::Document,
    data: &[u8],
    selected: &[i32],
    dpi: f32,
    settings: &InterpreterSettings,
    bake_all: bool,
) -> CoverPlan {
    use crate::content_filter::{self, CoverKey, Covers};
    use crate::cover_patch::{
        HUG_DEEP_MAX_PCT, HUG_MAX_DEPTH_PX, HUG_MIN_PX, HUG_RADIUS_PX, LAYER_MIN_OVERLAP,
        LAYER_TEXT_DILATE, TEXT_PRE_MIN, ZONE_FAINT_THR, count_changed_text, count_in_rect,
        deep_stats, dilate, grow_zone_mask, hidden_mask, hidden_mask_thr, hug_stats,
        opaque_cover_pixels, opaque_in_mask, rects_from_mask, text_alpha, text_core_mask,
        text_mask_from_alpha, text_near_mask, underlay_is_flat,
    };
    use std::collections::HashSet;

    // 修復の試み: 回数の上限、1 回・全体で文字層へ移す図形の数の上限、移す図形の面積の上限 (ページに対する割合)
    const MAX_REPAIR_ROUNDS: usize = 6;
    const MAX_PULLED_PER_ROUND: usize = 256;
    const MAX_PULLED_TOTAL: usize = 512;
    const REPAIR_MAX_AREA: f64 = 0.02;
    // 修復の後に残った食い違いが、覆い 1 つの外接矩形あたりこの画素数より少なければ、採用する
    const REPAIR_ACCEPT_LOCAL_PX: usize = 48;
    // 画像の描画の外接矩形に対する、不透明な画素の割合がこれより小さければ、柔らかい光の画像とみなす
    const SOFT_DRAW_OPAQUE_MAX: f64 = 0.15;

    let none = || CoverPlan {
        covers: Covers::default(),
        bg_covers: Covers::default(),
        nts: HashMap::new(),
        patch_zones: HashMap::new(),
        seam_zones: HashMap::new(),
        bake_pixels: HashMap::new(),
        n_glyph: 0,
    };
    let lo_pages = doc.get_pages();
    let mut cands: Vec<(i32, [f64; 4], Vec<content_filter::CoverCandidate>)> = Vec::new();
    // 選んだページ全体での、Form XObject ごとの `Do` の回数 (字形クリップを掛けられる覆いかの判定に使う)
    let mut form_uses: HashMap<lopdf::ObjectId, usize> = HashMap::new();
    for &pno in selected {
        let Some(&pid) = lo_pages.get(&(pno as u32)) else {
            continue;
        };
        let (found, uses) = content_filter::find_cover_candidates_ex(doc, pid);
        for (id, n) in uses {
            *form_uses.entry(id).or_insert(0) += n;
        }
        let Some(geom) = content_filter::page_geom(doc, pid) else {
            continue;
        };
        if !found.is_empty() {
            cands.push((pno, geom, found));
        }
    }
    if cands.is_empty() {
        return none();
    }
    let Ok((plain, _)) = content_filter::remove_text_bytes(data) else {
        return none();
    };
    // 文字だけの描画 (白地・黒地)。文字の中身の画素と、覆いの手前に文字があるかの比較の基準
    let no_cover = Covers::default();
    let (Ok(t0w_bytes), Ok(t0b_bytes)) = (
        content_filter::text_only_bytes_covers(data, &no_cover, false),
        content_filter::text_only_bytes_covers(data, &no_cover, true),
    ) else {
        return none();
    };
    let (Ok(plain_pdf), Ok(full_pdf), Ok(t0w_pdf), Ok(t0b_pdf)) = (
        Pdf::new(plain),
        Pdf::new(data.to_vec()),
        Pdf::new(t0w_bytes),
        Pdf::new(t0b_bytes),
    ) else {
        return none();
    };
    let (plain_pages, full_pages) = (plain_pdf.pages(), full_pdf.pages());
    let (t0w_pages, t0b_pages) = (t0w_pdf.pages(), t0b_pdf.pages());
    let (cache_p, cache_f) = (RenderCache::new(), RenderCache::new());
    let (cache_w, cache_b) = (RenderCache::new(), RenderCache::new());
    let scale = dpi / 72.0;

    let mut keep: Vec<(CoverKey, Vec<[f64; 8]>)> = Vec::new();
    let mut rejected: HashSet<CoverKey> = HashSet::new();
    let mut nts: HashMap<i32, Vec<u8>> = HashMap::new();
    // 隠し直しパッチを置いてよい範囲 (ページごと。画素座標の矩形)。覆いが文字を隠している画素の近くだけ
    let mut patch_zones: HashMap<i32, Vec<[f64; 4]>> = HashMap::new();
    // 覆いを文字層へ残した範囲 (ページごと。画素座標の矩形)。背景との境目を隠す帯を敷くのに使う
    let mut seam_zones: HashMap<i32, Vec<[f64; 4]>> = HashMap::new();
    // 文字層へ残した画像の覆い (顔隠しのアイコンなど) が不透明な画素 (ページごと。画素の通し番号)。
    // 覆いを背景から外すと、覆いの下の写真 (顔) が背景一枚画像にそのまま残るので、この画素だけは
    // 背景へ焼き込む (不透明な画素は、同じ覆いを重ねても見え方が変わらない)
    let mut bake_pixels_by_page: HashMap<i32, Vec<u32>> = HashMap::new();
    // 新方式 (bake_all): 覆いごとの、字形クリップを掛ける箇所とパス。背景から外す覆い (従来方式) の
    // 境目の帯・不透明な画素の焼き込みは、最後に、字形クリップを付けなかった覆いの分だけ集める
    let mut glyph_sites: HashMap<
        CoverKey,
        Vec<(content_filter::ClipSite, content_filter::ClipPathSegs)>,
    > = HashMap::new();
    let mut seam_by_key: Vec<(i32, CoverKey, Vec<[f64; 4]>)> = Vec::new();
    let mut bake_by_key: Vec<(i32, CoverKey, Vec<u32>)> = Vec::new();
    for (pno, geom, found) in cands {
        let idx = (pno - 1) as usize;
        let (Some(pp), Some(fp), Some(wp), Some(bp)) = (
            plain_pages.get(idx),
            full_pages.get(idx),
            t0w_pages.get(idx),
            t0b_pages.get(idx),
        ) else {
            continue;
        };
        let (pw, ph) = pp.render_dimensions();
        let (tw, th) = ((pw * scale).ceil(), (ph * scale).ceil());
        if !(tw >= 1.0 && th >= 1.0 && tw <= u16::MAX as f32 && th <= u16::MAX as f32) {
            continue;
        }
        let (tw, th) = (tw as u32, th as u32);
        let pixels = (tw as usize) * (th as usize);
        let (Ok(t0w), Ok(t0b)) = (
            raster_rgb(wp, &cache_w, settings, tw, th, dpi, 1),
            raster_rgb(bp, &cache_b, settings, tw, th, dpi, 1),
        ) else {
            continue;
        };
        let Some(core) = text_core_mask(&t0w, &t0b, tw, th) else {
            continue;
        };
        // 文字のアルファと、文字の画素 (縁のぼけた画素も含む)。小さい文字・細い画線では、文字の中身だけだと
        // 画素が足りず、覆いが文字を隠していても、隠していないと誤判定される
        let Some(alpha) = text_alpha(&t0w, &t0b, tw, th) else {
            continue;
        };
        let tmask = text_mask_from_alpha(&alpha);
        // ページ座標 → 画素座標 (左上原点)
        let (sx, sy) = (
            tw as f64 / (geom[2] - geom[0]),
            th as f64 / (geom[3] - geom[1]),
        );
        let to_px = |b: [f64; 4]| {
            [
                (b[0] - geom[0]) * sx,
                (geom[3] - b[3]) * sy,
                (b[2] - geom[0]) * sx,
                (geom[3] - b[1]) * sy,
            ]
        };
        // 文字を隠している覆いだけ (外接矩形つき)
        // 1 回の描画で、文字を隠している覆いの候補を絞る。外接矩形に文字がある候補をまとめて重ねた
        // 描画 (文字層と同じ構成) を、文字だけの描画と比べ、外接矩形の中で文字の画素が変わる候補だけを、
        // 1 つずつ調べる (予定表のように候補が多いページで、検証の回数の上限に当たって、後ろの覆いが
        // 調べられずに漏れるのを防ぐ)
        let mut survivors: Vec<&content_filter::CoverCandidate> = Vec::new();
        for c in &found {
            let Some(bbox) = c.bbox else { continue };
            if count_in_rect(&tmask, tw, th, to_px(bbox)) >= TEXT_PRE_MIN {
                survivors.push(c);
            }
        }
        // 絞り込み前の候補 (外接矩形に文字がある候補)。文字の縁取りの図形を探すのに使う
        let pre: Vec<&content_filter::CoverCandidate> = survivors.clone();
        if survivors.len() > 4 {
            let all = Covers::from_keys(survivors.iter().map(|c| c.key));
            if let Ok(all_pdf) = content_filter::text_only_bytes_covers(data, &all, false)
                && let Ok(tc_all) = render_page_1x(all_pdf, idx, tw, th, dpi, settings)
            {
                // 半透明の覆いは、絞らずに残す (1 つずつ必ず調べる)
                survivors.retain(|c| {
                    c.translucent
                        || c.bbox.is_some_and(|b| {
                            count_changed_text(&alpha, &t0w, &tc_all, tw, th, to_px(b))
                                >= TEXT_PRE_MIN
                        })
                });
            }
        }
        // (覆い, 外接矩形 (画素), 描画を絞る範囲 (ストリームのユーザー空間の四角形の一覧。空 = 絞らない))
        let mut k: Vec<CoverEntry> = Vec::new();
        // 覆いごとの、文字層に残す範囲 (画素座標の矩形)。k と同じ覆いについて、境目を隠す帯に使う
        let mut clip_px: HashMap<CoverKey, Vec<[f64; 4]>> = HashMap::new();
        // 覆いごとの、不透明な画素 (背景へ焼き込む候補。画像の覆いだけ)
        let mut bake_px: HashMap<CoverKey, Vec<u32>> = HashMap::new();
        // 新方式: 覆いの下 (その覆いと文字を除いた描画) が平坦な覆い。覆いを外しても、隠れていたものは
        // 見えない (文字と平坦な背景にしか重なっていない) ので、背景へ焼かず、従来方式 (ベクターのまま
        // 文字層へ残す) にしてよい
        let mut flat_keys: HashSet<CoverKey> = HashSet::new();
        // 覆いの下の描画: そのページの、文字と、候補の覆いを全て除いた描画。ページに 1 回だけ (最初に必要に
        // なったとき) 描き、覆いごとの判定に使い回す (覆いごとに描くと、覆いの数だけ描画が増えて遅い)。
        // 他の覆いも除くので、覆いが重なり合っていても、その下に隠れていた本来の内容で判定できる
        let all_cover_keys: Vec<CoverKey> = survivors.iter().map(|c| c.key).collect();
        let mut underlay: Option<Option<Vec<u8>>> = None;
        let (mut n_text, mut n_opaque, mut n_tested) = (0usize, 0usize, 0usize);
        // 半透明の覆い (帯・影) を先に調べる。文字層に元のオブジェクトのまま残すべきもので、
        // 背景に焼くと、文字が覆いの下に回って原本より濃く見える。検証の上限 (下) で押し出さない
        survivors.sort_by_key(|c| !c.translucent);
        let mut n_skipped = 0usize;
        for c in survivors {
            let Some(bbox) = c.bbox else {
                continue;
            };
            let r = to_px(bbox);
            // 1. 外接矩形に文字が無ければ、文字を隠しようがない (一枚画像に焼き込む)。上で絞り済み
            n_text += 1;
            // 2. 文字 + その覆いだけを、元の順で重ねて、文字の中身の画素が変わるか確かめる
            // 検証の上限は、半透明でない覆いにだけ掛ける (半透明の覆いは、必ず調べる)
            if n_tested >= MAX_COVER_TESTS && !c.translucent {
                n_skipped += 1;
                continue;
            }
            n_tested += 1;
            let one = Covers::from_keys([c.key]);
            let Ok(tc_pdf) = content_filter::text_only_bytes_covers(data, &one, false) else {
                continue;
            };
            let Ok(tcw) = render_page_1x(tc_pdf, idx, tw, th, dpi, settings) else {
                continue;
            };
            // その覆いだけの描画 (白地)。「文字が覆いより先か後か」を、縁のぼけた画素でも見分けるのに使う
            let Ok(cw_pdf) = content_filter::covers_only_bytes(data, &one, false) else {
                continue;
            };
            let Ok(cw) = render_page_1x(cw_pdf, idx, tw, th, dpi, settings) else {
                continue;
            };
            let hid = hidden_mask(&alpha, &t0b, &tcw, &cw, tw, th, r);
            let n_hide = count_in_rect(&hid, tw, th, r);
            if n_hide < LAYER_MIN_OVERLAP {
                if c.translucent {
                    eprintln!(
                        "[render] cover p{pno}: {:?} translucent, over text but changes only {n_hide} text px (< {LAYER_MIN_OVERLAP}): baked",
                        c.key
                    );
                }
                continue;
            }
            // 文字を隠している画素を、近くのものごとにまとめた狭い矩形 (画素座標)
            let zones = rects_from_mask(&hid, tw, th, r, ZONE_TILE_PX, ZONE_PAD_PX);
            // 3. 文字を隠している部分が不透明な覆い (ベクターの図形・不透明な画像) は、背景に焼き込み、
            //    隠した文字だけを隠し直しパッチ (背景と同じ画素の写し) で再現する。文字層に残すと、
            //    覆いを外したときに、覆いの下の写真・顔が背景にそのまま残ってしまう。
            //    半透明な覆い (ソフトマスクの帯・影) は、パッチにすると文字まで画素になってぼやけるので、
            //    元のオブジェクトのまま文字層に残す。ca だけでなく、画素で実測する
            //    (ソフトマスクの画像は ca = 1 でも半透明)。
            //    画像の 1 回の描画 (Draw) は、不透明でも半透明でも、次の 4. の範囲に絞って文字層に残す
            //    (パッチにしない)。
            if !c.translucent
                && !matches!(c.key, CoverKey::Draw(..))
                && let Ok(cb_pdf) = content_filter::covers_only_bytes(data, &one, true)
                && let Ok(cb) = render_page_1x(cb_pdf, idx, tw, th, dpi, settings)
            {
                let (n_hidden, opq) = opaque_in_mask(&hid, &cw, &cb, tw, th, r);
                if n_hidden > 0 && opq * 10 >= n_hidden * 9 {
                    n_opaque += 1;
                    patch_zones
                        .entry(pno)
                        .or_default()
                        .extend(zones.iter().copied());
                    continue;
                }
            }
            // 4. 画像の 1 回の描画は、文字を隠している範囲 (隠された文字の画素の外接矩形 + 余白) に
            //    絞って文字層に残す。範囲の外は背景に焼き込む (顔などを隠す覆いが、文字に掛かる
            //    部分以外まで動かせる状態で残り、背景から抜けるのを防ぐ)。
            //    範囲の縁は、覆いが文字を染める量が小さくなる所までにする。強い判定 (zones) の縁のままだと、
            //    縁で、覆いの掛かった文字 (範囲の中) と掛からない文字 (範囲の外) の色が段差になり、
            //    拡大すると左右の縦線に見える。弱い判定の画素へ、つながりをたどって広げる。
            let clip_zones: Vec<[f64; 4]> = if matches!(c.key, CoverKey::Draw(..)) {
                let faint = hidden_mask_thr(&alpha, &t0b, &tcw, &cw, tw, th, r, ZONE_FAINT_THR);
                let grown = grow_zone_mask(&hid, &faint, tw, th);
                rects_from_mask(&grown, tw, th, r, ZONE_TILE_PX, CLIP_ZONE_PAD_PX)
            } else {
                Vec::new()
            };
            if matches!(c.key, CoverKey::Draw(..)) && !clip_zones.is_empty() {
                clip_px.insert(c.key, clip_zones.clone());
            }
            let clip: Vec<[f64; 8]> = if matches!(c.key, CoverKey::Draw(..)) {
                c.to_local
                    .map(|inv| {
                        clip_zones
                            .iter()
                            .map(|px| {
                                // 画素座標 (左上原点) → ページ座標 (to_px の逆)
                                let page = [
                                    geom[0] + px[0] / sx,
                                    geom[3] - px[3] / sy,
                                    geom[0] + px[2] / sx,
                                    geom[3] - px[1] / sy,
                                ];
                                content_filter::local_quad(&inv, page)
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            eprintln!(
                "[render] cover p{pno}: {:?} hides text ({} zone(s)), {}",
                c.key,
                zones.len(),
                if c.translucent {
                    "translucent"
                } else {
                    "not translucent by ca"
                }
            );
            // 文字層に残す覆いは、種類 (画像・ベクターの図形・Form) によらず、不透明な画素を背景にも
            // 焼く。文字層の覆いを外しても、覆いの下の顔が見えないようにする (プライバシー保護を、
            // 文字の見え方より優先する)。顔アイコンがベクターの図形 (絵文字) の PDF もあるため、
            // 画像だけに限らない
            if let Ok(cb_pdf) = content_filter::covers_only_bytes(data, &one, true)
                && let Ok(cb_full) = render_page_1x(cb_pdf, idx, tw, th, dpi, settings)
            {
                let mut px: Vec<u32> = Vec::new();
                opaque_cover_pixels(&cw, &cb_full, tw, th, r, &mut px);
                if !px.is_empty() {
                    bake_px.insert(c.key, px);
                }
                // 覆いの下が平坦か (文字と平坦な背景にしか重なっていないか)
                if bake_all {
                    let under = underlay.get_or_insert_with(|| {
                        let all = Covers::from_keys(all_cover_keys.iter().copied());
                        content_filter::remove_text_bytes_covers(data, &all)
                            .ok()
                            .and_then(|(u_pdf, _)| {
                                render_page_1x(u_pdf, idx, tw, th, dpi, settings).ok()
                            })
                    });
                    if let Some(under) = under
                        && underlay_is_flat(&cw, &cb_full, under, tw, th, r)
                    {
                        flat_keys.insert(c.key);
                    }
                }
            }
            k.push((c.key, r, clip, zones));
        }
        // 5. 文字の縁取りの図形 (文字の輪郭に沿った線・塗り。Canva の「縁取り」など)。文字を隠して
        //    いないので 1.〜4. では候補にならず、背景の一枚画像に焼かれる。文字そのものの一部なのに、
        //    画素になって粗くなる (文字は鮮明なベクターのまま、縁だけがぼやける)。そこで、塗り画素の
        //    ほとんどが文字の中身の近くにある、パスの塗り・線は、元の命令のまま文字層に残す (文字より
        //    前に描かれていれば、文字の下に残る)。背景の画像からは除く
        let mut n_decor = 0usize;
        // 文字の縁取りの図形 (文字の一部として、背景へは焼かない覆い)。字形クリップの対象にしない
        let mut decor_keys: HashSet<CoverKey> = HashSet::new();
        if !pre.is_empty() {
            let confirmed: HashSet<CoverKey> = k.iter().map(|(key, _, _, _)| *key).collect();
            let core_near = dilate(&core, tw as usize, th as usize, HUG_RADIUS_PX);
            let mut tests = 0usize;
            for c in &pre {
                if !matches!(c.key, CoverKey::Op(..)) || confirmed.contains(&c.key) {
                    continue;
                }
                let Some(bbox) = c.bbox else { continue };
                // 線の太さの分 (外接矩形はパスの点だけから求めている) 広げる
                let r0 = to_px(bbox);
                let pad = HUG_RADIUS_PX as f64;
                let r = [r0[0] - pad, r0[1] - pad, r0[2] + pad, r0[3] + pad];
                // ページの 4 割を超える図形は、文字の縁取りではない
                if (r[2] - r[0]) * (r[3] - r[1]) > 0.4 * (tw as f64) * (th as f64) {
                    continue;
                }
                if tests >= MAX_DECOR_TESTS {
                    break;
                }
                tests += 1;
                let one = Covers::from_keys([c.key]);
                let (Ok(cw_pdf), Ok(cb_pdf)) = (
                    content_filter::covers_only_bytes(data, &one, false),
                    content_filter::covers_only_bytes(data, &one, true),
                ) else {
                    continue;
                };
                let (Ok(cw), Ok(cb)) = (
                    render_page_1x(cw_pdf, idx, tw, th, dpi, settings),
                    render_page_1x(cb_pdf, idx, tw, th, dpi, settings),
                ) else {
                    continue;
                };
                let (total, near) = hug_stats(&core_near, &cw, &cb, tw, th, r);
                let text_px = count_in_rect(&core, tw, th, r);
                // 塗り画素の 7 割以上が文字の近くにあり、文字の面積の 8 倍までの大きさ。さらに、縁から
                // 深く入った画素がほとんどない (細い線・輪)。顔アイコンのような塊の図形は、文字の
                // 近くにあっても縁取りではなく、ふつうの図形として背景へ焼く (顔を隠すため)
                let (_, deep) = deep_stats(&cw, &cb, tw, th, r, HUG_MAX_DEPTH_PX);
                if total >= HUG_MIN_PX
                    && near * 10 >= total * 7
                    && total <= text_px * 8
                    && deep * 100 <= total * HUG_DEEP_MAX_PCT
                {
                    eprintln!(
                        "[render] decor p{pno}: {:?} hugs text ({near}/{total} px near), kept as vector",
                        c.key
                    );
                    // 文字の縁取りは文字の一部として扱い、背景へは焼かない (焼くと、拡大したときに
                    // 文字の縁が滲む)。ベクターのまま文字層に残す
                    k.push((c.key, r, Vec::new(), Vec::new()));
                    decor_keys.insert(c.key);
                    n_decor += 1;
                }
            }
        }
        let n_confirmed = k.len();
        let mut accepted = false;
        let mut why = String::from("no cover hides text");
        if !k.is_empty() {
            let (Ok(nt), Ok(full)) = (
                raster_rgb(pp, &cache_p, settings, tw, th, dpi, 1),
                raster_rgb(fp, &cache_f, settings, tw, th, dpi, 1),
            ) else {
                continue;
            };
            let Some(near) = text_near_mask(&full, &nt, tw, th, LAYER_TEXT_DILATE) else {
                continue;
            };
            // --- 修復の試み (検証の回数とは別の予算) ---
            // 層分割が崩れる原因が、描画順だけのときの修復。食い違いが覆い 1 つの外接矩形に出たら、
            //  (a) 範囲に絞った画像の描画の絞り込みをやめて、全体を文字層へ残す
            //  (b) 覆いより後に描かれ、外接矩形が重なる図形 (パスの塗り・画像の 1 回の描画。小さいものだけ)
            //      を、覆いとして文字層へ移す (背景に焼かれたままだと、文字層の覆いの下に隠れる)
            // 食い違いがなくなれば採用する。なくならなければ、修復を取り消して元の覆いに戻し、従来どおり
            // 食い違う覆いを外す。修復が検証の回数を使い切って、ページ全体が一枚画像になることはない
            let backup = (k.clone(), clip_px.clone(), bake_px.clone());
            let mut changed_any = false;
            let mut repaired_ok = false;
            let mut pulled_total = 0usize;
            let mut last_bad = 0usize;
            for round in 1..=MAX_REPAIR_ROUNDS {
                let set = covers_with_clips(&k);
                let Some((chk, err)) =
                    check_cover_layering(data, &set, idx, tw, th, dpi, settings, &nt, &near)
                else {
                    break;
                };
                let hits: Vec<(CoverKey, [f64; 4])> = k
                    .iter()
                    .filter(|(_, r, _, _)| count_in_rect(&err, tw, th, *r) >= LAYER_ERR_PER_COVER)
                    .map(|(key, r, _, _)| (*key, *r))
                    .collect();
                if hits.is_empty() {
                    // 覆いの矩形に食い違いがなく、ページ全体も許容内なら採用 (修復が不要だったときも同じ)
                    repaired_ok = chk.order_ok(pixels);
                    last_bad = chk.bad;
                    break;
                }
                let hit_rects: Vec<[f64; 4]> = hits.iter().map(|(_, r)| *r).collect();
                let mut top: Vec<(usize, CoverKey)> = k
                    .iter()
                    .map(|(key, r, _, _)| (count_in_rect(&err, tw, th, *r), *key))
                    .filter(|(n, _)| *n >= LAYER_ERR_PER_COVER)
                    .collect();
                top.sort_by_key(|a| std::cmp::Reverse(a.0));
                let max_hit = top.first().map_or(0, |t| t.0);
                {
                    let list: Vec<String> = top
                        .iter()
                        .take(6)
                        .map(|(n, key)| format!("{key:?}:{n}px"))
                        .collect();
                    eprintln!(
                        "[render] cover p{pno}: repair {round}: {} cover(s) with local mismatch (bad {} px, overall ok: {}); worst: {}",
                        hits.len(),
                        chk.bad,
                        chk.order_ok(pixels),
                        list.join(", ")
                    );
                }
                // (a) 範囲に絞った画像の描画のうち、食い違いの矩形と重なるものを、全体を残す
                let mut widened = 0usize;
                for (key, r, clip, _) in k.iter_mut() {
                    if clip.is_empty() {
                        continue;
                    }
                    let touches = hit_rects
                        .iter()
                        .any(|h| !(r[2] < h[0] || r[0] > h[2] || r[3] < h[1] || r[1] > h[3]));
                    if touches {
                        clip.clear();
                        clip_px.remove(key);
                        widened += 1;
                    }
                }
                if widened > 0 {
                    eprintln!(
                        "[render] cover p{pno}: repair {round}: {widened} clipped draw(s) widened to the whole image"
                    );
                    changed_any = true;
                    continue;
                }
                // (b) 食い違いの矩形と重なり、覆いより後に描かれる図形を、覆いとして文字層へ移す
                let in_k: HashSet<CoverKey> = k.iter().map(|(key, _, _, _)| *key).collect();
                let mut pulled: Vec<(CoverKey, [f64; 4])> = Vec::new();
                let mut pulled_set: HashSet<CoverKey> = HashSet::new();
                // 食い違いが出た覆いから始めて、移した図形の、さらに上に重なる図形も、位置の重なりで連鎖的に
                // 辿る (小さな図形は、1 つずつの食い違いが少なく、食い違いの画素数では連鎖を辿れない)
                // 作業リスト: (found の中での描画順の位置, 外接矩形)
                let mut work: Vec<(usize, [f64; 4])> = hits
                    .iter()
                    .filter_map(|(hk, hr)| {
                        found.iter().position(|c| c.key == *hk).map(|hp| (hp, *hr))
                    })
                    .collect();
                // 重なるのに移さなかった図形の数 (種類が Obj / 大きい / 却下済み)
                let (mut skip_kind, mut skip_area, mut skip_rejected) = (0usize, 0usize, 0usize);
                'work: while let Some((pos, rect)) = work.pop() {
                    for (ci, c) in found.iter().enumerate().skip(pos + 1) {
                        if in_k.contains(&c.key) || pulled_set.contains(&c.key) {
                            continue;
                        }
                        let Some(b) = c.bbox else { continue };
                        let rb = to_px(b);
                        if rb[2] < rect[0] || rb[0] > rect[2] || rb[3] < rect[1] || rb[1] > rect[3]
                        {
                            continue;
                        }
                        // パスの塗り・画像の 1 回の描画だけ。画像・Form (Obj) は、ページ中のすべての描画の
                        // 和の外接矩形になり、無関係な描画まで巻き込む
                        if !matches!(c.key, CoverKey::Op(..) | CoverKey::Draw(..)) {
                            skip_kind += 1;
                            continue;
                        }
                        if rejected.contains(&c.key) {
                            skip_rejected += 1;
                            continue;
                        }
                        // 大きな図形 (背景の模様など) は移さない
                        if (rb[2] - rb[0]) * (rb[3] - rb[1])
                            > f64::from(tw) * f64::from(th) * REPAIR_MAX_AREA
                        {
                            skip_area += 1;
                            continue;
                        }
                        if pulled.len() >= MAX_PULLED_PER_ROUND
                            || pulled_total + pulled.len() >= MAX_PULLED_TOTAL
                        {
                            break 'work;
                        }
                        pulled_set.insert(c.key);
                        pulled.push((c.key, rb));
                        work.push((ci, rb));
                    }
                }
                eprintln!(
                    "[render] cover p{pno}: repair {round}: overlapping later objects not moved: {skip_kind} other kind (Obj), {skip_area} too large, {skip_rejected} rejected"
                );
                if pulled.is_empty() {
                    // 移す図形がもう無い。残った食い違いが、覆い 1 つあたり少なく (顔の目・口のような
                    // 大きな食い違いではなく)、ページ全体も許容内なら、この状態を採用する
                    if changed_any && max_hit < REPAIR_ACCEPT_LOCAL_PX && chk.order_ok(pixels) {
                        repaired_ok = true;
                        last_bad = chk.bad;
                    }
                    break;
                }
                eprintln!(
                    "[render] cover p{pno}: repair {round}: {} blocker(s) drawn above a cover moved to the text layer",
                    pulled.len()
                );
                pulled_total += pulled.len();
                changed_any = true;
                // 移す図形の、不透明な画素を、まとめて 1 回の描画 (白地・黒地) で求め、背景にも焼く
                // (背景から外れるので、下の写真・顔が背景に残らないように)。焼く画素は、先頭の図形に持たせる
                let union =
                    pulled
                        .iter()
                        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |u, (_, r)| {
                            [
                                u[0].min(r[0]),
                                u[1].min(r[1]),
                                u[2].max(r[2]),
                                u[3].max(r[3]),
                            ]
                        });
                let set_p = Covers::from_keys(pulled.iter().map(|(key, _)| *key));
                if let (Ok(wp), Ok(bp)) = (
                    content_filter::covers_only_bytes(data, &set_p, false),
                    content_filter::covers_only_bytes(data, &set_p, true),
                ) && let (Ok(cwp), Ok(cbp)) = (
                    render_page_1x(wp, idx, tw, th, dpi, settings),
                    render_page_1x(bp, idx, tw, th, dpi, settings),
                ) {
                    let mut px: Vec<u32> = Vec::new();
                    opaque_cover_pixels(&cwp, &cbp, tw, th, union, &mut px);
                    if !px.is_empty() {
                        bake_px.insert(pulled[0].0, px);
                    }
                }
                for (key, rb) in pulled {
                    k.push((key, rb, Vec::new(), Vec::new()));
                }
            }
            if repaired_ok {
                accepted = true;
                why = if changed_any {
                    format!("repaired ({pulled_total} blocker(s) moved): order ok (bad {last_bad})")
                } else {
                    format!("try 1: order ok (bad {last_bad})")
                };
            } else if changed_any {
                eprintln!("[render] cover p{pno}: repair did not fix the order mismatch, reverted");
                (k, clip_px, bake_px) = backup;
            }
            for try_no in 1..=MAX_LAYER_TRIES {
                if accepted || k.is_empty() {
                    break;
                }
                let set = covers_with_clips(&k);
                let Some((chk, err)) =
                    check_cover_layering(data, &set, idx, tw, th, dpi, settings, &nt, &near)
                else {
                    why = format!("try {try_no}: render/convert failed");
                    break;
                };
                // ページ全体では食い違いが許容内でも、覆い 1 つの外接矩形にまとまった食い違いがあれば、
                // その覆いより上に描かれる図形 (顔アイコンの円の上の目・口など) が、文字層の覆いの下に
                // 隠れている。一部分でも見え方が変わるので、その覆いを外す (背景へ焼く)
                let local_bad = k
                    .iter()
                    .any(|(_, r, _, _)| count_in_rect(&err, tw, th, *r) >= LAYER_ERR_PER_COVER);
                if chk.order_ok(pixels) && !local_bad {
                    // 描画順を保てる。k はどれも文字を隠していると確かめ済み
                    accepted = true;
                    why = format!("try {try_no}: order ok (bad {})", chk.bad);
                    break;
                }
                why = if chk.order_ok(pixels) {
                    format!(
                        "try {try_no}: order ok overall but mismatch inside a cover box (bad {} px), dropping covers",
                        chk.bad
                    )
                } else {
                    format!(
                        "try {try_no}: order mismatch (bad {} px), dropping covers",
                        chk.bad
                    )
                };
                // 食い違いの画素を外接矩形に含む覆いを外す。無ければ、最も早く描かれた覆いを外す
                let before = k.len();
                let mut dropped_zones: Vec<[f64; 4]> = Vec::new();
                // 柔らかい光 (キラキラ) の画像の描画は、描画順の食い違いがあっても外さず、文字に掛かる範囲に絞って
                // 文字層へ残す。外すと、背景に焼かれた光の下に文字が来て、光が文字に掛からず、隠し直しパッチ
                // (四角い不透明な欠け) になる。残すときの誤差は、範囲の中で、上に重なる小さな図形が光の下に
                // なる程度。不透明な画素が多い画像 (顔アイコンなど) は、目・口が隠れるので、従来どおり外す
                let mut kept_soft: Vec<CoverKey> = Vec::new();
                k.retain(|(key, r, clip, z)| {
                    let hit = count_in_rect(&err, tw, th, *r) >= LAYER_ERR_PER_COVER;
                    if hit {
                        let area = ((r[2] - r[0]) * (r[3] - r[1])).max(1.0);
                        let opaque = bake_px.get(key).map_or(0, Vec::len) as f64;
                        if matches!(key, CoverKey::Draw(..))
                            && !clip.is_empty()
                            && opaque / area < SOFT_DRAW_OPAQUE_MAX
                        {
                            kept_soft.push(*key);
                            return true;
                        }
                        eprintln!(
                            "[render] cover p{pno}: {key:?} dropped (order mismatch inside its box)"
                        );
                        rejected.insert(*key);
                        dropped_zones.extend(z.iter().copied());
                    }
                    !hit
                });
                if !dropped_zones.is_empty() {
                    patch_zones.entry(pno).or_default().extend(dropped_zones);
                }
                if k.len() == before {
                    // 外す覆いが無い。食い違いが、どの覆いの外接矩形にも収まらない (覆いを外しても直らない、
                    // 覆いとは別の描画の差) か、柔らかい光の画像の描画だけの食い違いなので、覆いは残す
                    accepted = true;
                    why = if kept_soft.is_empty() {
                        format!(
                            "try {try_no}: mismatch (bad {} px) is outside every cover box, kept",
                            chk.bad
                        )
                    } else {
                        format!(
                            "try {try_no}: kept {} soft draw(s) despite order mismatch (bad {} px): {:?}",
                            kept_soft.len(),
                            chk.bad,
                            kept_soft
                        )
                    };
                    break;
                }
            }
            if accepted {
                nts.insert(pno, nt);
            }
        }
        let n_kept = if accepted { k.len() } else { 0 };
        // 文字を隠していたのに文字層へ残せなかった覆いは、隠し直しパッチで補う (その範囲だけ)
        if !accepted {
            for (_, _, _, z) in &k {
                patch_zones
                    .entry(pno)
                    .or_default()
                    .extend(z.iter().copied());
            }
        }
        let n_zones = patch_zones.get(&pno).map_or(0, Vec::len);
        eprintln!(
            "[render] cover layers p{pno}: {} candidate(s), {n_text} over text, {n_tested} tested ({n_skipped} skipped: cap), {n_opaque} opaque (baked + patches), {n_confirmed} hide text ({n_decor} text-outline decor), {n_kept} kept; {why}; {}; {n_zones} patch zone(s)",
            found.len(),
            if accepted { "layered" } else { "single image" },
        );
        if accepted {
            for (key, _, _, _) in &k {
                if let Some(z) = clip_px.get(key) {
                    seam_by_key.push((pno, *key, z.clone()));
                }
                // 覆いの下が平坦なら、背景へ焼かない (低解像度の画素が、ベクターの覆いの下に残らない)
                if let Some(px) = bake_px.get(key)
                    && !flat_keys.contains(key)
                {
                    bake_by_key.push((pno, *key, px.clone()));
                }
            }
            // 新方式: 文字層の覆いを、近くの文字の字形の形に絞るパスを作る
            if bake_all {
                let mut glyphs: Option<crate::glyph_outline_hayro::PageGlyphs> = None;
                // 原本で見えている字形 (覆いより上に描かれた字形) は、覆いを重ねる必要がない。
                // 画素で判定する (描画の数え方に頼らない)。描画を得られなければ、絞り込まない (全部入れる)
                let full_px = raster_rgb(fp, &cache_f, settings, tw, th, dpi, 1).ok();
                let ink = match (full_px.as_deref(), nts.get(&pno)) {
                    (Some(full), Some(nt)) => Some(crate::glyph_outline_hayro::InkRefs {
                        alpha: &alpha,
                        t0b: &t0b,
                        nt,
                        full,
                        tw,
                        th,
                    }),
                    _ => None,
                };
                let page_to_px_inv =
                    hayro::kurbo::Affine::new([1.0 / sx, 0.0, 0.0, -1.0 / sy, geom[0], geom[3]]);
                // 字形クリップを掛けず、従来方式 (背景から外し、元の描画順のままベクターで文字層へ残す) の
                // ままにする覆い。字形クリップは、字形の外側が背景の画素 (ラスタ) のままになるので、拡大すると、
                // 字形の内側 (ベクター) との差が目立つ。二重掛けの心配が無い不透明なパスの塗り
                // (CoverKey::Op・半透明でない。星・線・飾りなど) は、全体をベクターのまま残す。
                // 覆いの下が平坦 (文字と平坦な背景にしか重なっていない) なら、種類によらず同じ (背景へも焼かない)。
                // 文字の縁取りの図形 (decor) は、従来どおり。
                // ただし、描画順が後で、外接矩形が重なる覆いが字形クリップの側にあると、その覆いは字形の外では
                // 背景に焼かれて、前の覆い (背景の上に重ねる) の下に回ってしまう。後ろに重なる覆いが
                // すべて従来方式のときだけ、従来方式にする (後ろから順に決める)
                let classic_keys: HashSet<CoverKey> = {
                    // (描画順の位置, 覆い, 外接矩形 (画素), 従来方式にしてよい覆いか, 縁取りの図形か)
                    let mut ents: Vec<(usize, CoverKey, [f64; 4], bool, bool)> = Vec::new();
                    for (key, r, _, _) in &k {
                        let Some(pos) = found.iter().position(|c| c.key == *key) else {
                            continue;
                        };
                        let decor = decor_keys.contains(key);
                        // 半透明でないベクターのパスの塗り、または、下が平坦な覆い (種類によらない)
                        let opaque_vec = (matches!(key, CoverKey::Op(..))
                            && !found[pos].translucent)
                            || flat_keys.contains(key);
                        ents.push((pos, *key, *r, opaque_vec, decor));
                    }
                    ents.sort_by_key(|e| std::cmp::Reverse(e.0));
                    let mut set: HashSet<CoverKey> = HashSet::new();
                    let mut later: Vec<(CoverKey, [f64; 4])> = Vec::new();
                    for (_, key, r, opaque_vec, decor) in &ents {
                        let ok = *decor
                            || (*opaque_vec
                                && later.iter().all(|(lk, lr)| {
                                    set.contains(lk)
                                        || r[2] < lr[0]
                                        || r[0] > lr[2]
                                        || r[3] < lr[1]
                                        || r[1] > lr[3]
                                }));
                        if ok {
                            set.insert(*key);
                        }
                        later.push((*key, *r));
                    }
                    let n_vec = set.iter().filter(|kk| !decor_keys.contains(kk)).count();
                    if n_vec > 0 {
                        eprintln!(
                            "[render] cover p{pno}: {n_vec} opaque vector cover(s) kept whole as vector (no glyph clip)"
                        );
                    }
                    set
                };
                for (key, _, _, _) in &k {
                    if classic_keys.contains(key) {
                        continue;
                    }
                    let Some(c) = found.iter().find(|c| c.key == *key) else {
                        continue;
                    };
                    // 同じ Form ストリームを複数回たどる (描画箇所ごとに変換が違う) 覆いは、1 つのパスでは合わない
                    let stream_once = c.sites.iter().all(|st| match st.stream {
                        content_filter::StreamKey::Form(f) => form_uses.get(&f) == Some(&1),
                        content_filter::StreamKey::Page(_) => true,
                    });
                    if c.sites.is_empty() || !stream_once {
                        continue;
                    }
                    let g = glyphs.get_or_insert_with(|| {
                        crate::glyph_outline_hayro::collect_page_glyphs(fp, settings, tw, th)
                    });
                    // 字形は、覆いの描画箇所ごとに、その箇所の外接矩形の近くのものだけを入れる
                    // (離れた場所に何度も描く覆いで、全箇所の和の範囲の字形を、箇所の数だけ入れない)
                    let mut per_site = Vec::with_capacity(c.sites.len());
                    for site in &c.sites {
                        let mut near = g.near(to_px(site.bbox), GLYPH_NEAR_PAD_PX);
                        if let Some(r) = &ink {
                            near.retain(|s| !s.visible_in_original(r));
                        }
                        if near.is_empty() {
                            per_site.clear();
                            break;
                        }
                        let px_to_local = hayro::kurbo::Affine::new(site.to_local) * page_to_px_inv;
                        let segs = crate::glyph_outline_hayro::clip_segs(&near, px_to_local);
                        if segs.is_empty() {
                            per_site.clear();
                            break;
                        }
                        per_site.push((*site, segs));
                    }
                    if !per_site.is_empty() {
                        glyph_sites.entry(*key).or_default().extend(per_site);
                    }
                }
            }
            keep.extend(k.iter().map(|(key, _, clip, _)| (*key, clip.clone())));
        } else {
            rejected.extend(k.iter().map(|(key, _, _, _)| *key));
        }
    }
    // 別のページで条件を満たさなかった覆いは、共有されていても残さない
    // 同じ描画を指す覆いが複数のページから来て、絞る範囲が食い違うときは、絞らない (全体を残す)
    let mut finals: Vec<(CoverKey, Vec<[f64; 8]>)> = Vec::new();
    for (key, clip) in keep {
        if rejected.contains(&key) {
            continue;
        }
        match finals.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => {
                if e.1 != clip {
                    e.1.clear();
                }
            }
            None => finals.push((key, clip)),
        }
    }
    let mut covers = Covers::from_keys(finals.iter().map(|(k, _)| *k));
    for (key, clip) in &finals {
        covers.set_clip(key, clip);
    }
    // 新方式: 描画箇所すべてに字形クリップを作れた覆いだけ、背景へ焼き込む (背景から外さない)。
    // 覆いの Form (Obj) は、選んだページ全体での `Do` の回数と、クリップを作れた箇所の数が合うときだけ
    // (他のページ・他の箇所で、クリップ無しで二重に描かれるのを防ぐ)
    let mut glyph_keys: HashSet<CoverKey> = HashSet::new();
    for (key, sites) in glyph_sites {
        if !finals.iter().any(|(k, _)| *k == key) {
            continue;
        }
        let complete = match key {
            CoverKey::Obj(id) => form_uses.get(&id) == Some(&sites.len()),
            _ => true,
        };
        if !complete {
            continue;
        }
        for (site, segs) in sites {
            covers.set_glyph_clip(&site, segs);
        }
        glyph_keys.insert(key);
    }
    let mut bg_covers = Covers::from_keys(
        finals
            .iter()
            .map(|(k, _)| *k)
            .filter(|k| !glyph_keys.contains(k)),
    );
    for (key, clip) in &finals {
        if !glyph_keys.contains(key) {
            bg_covers.set_clip(key, clip);
        }
    }
    // 背景から外した覆いの分だけ、境目の帯と不透明な画素の焼き込みを使う
    for (pno, key, z) in seam_by_key {
        if !glyph_keys.contains(&key) {
            seam_zones.entry(pno).or_default().extend(z);
        }
    }
    for (pno, key, px) in bake_by_key {
        if !glyph_keys.contains(&key) {
            bake_pixels_by_page.entry(pno).or_default().extend(px);
        }
    }
    CoverPlan {
        covers,
        bg_covers,
        nts,
        patch_zones,
        seam_zones,
        bake_pixels: bake_pixels_by_page,
        n_glyph: glyph_keys.len(),
    }
}

/// 元のページと出力ページ (背景 + ベクターのテキスト) を hayro で描き比べ、見え方が違う箇所に
/// マスク付きパッチ画像をテキストの上へ重ねる。作ったパッチの数を返す。
///
/// ページの内容ストリームは `[背景, 元の内容...]` の並びになっている前提。元の内容を
/// `q` … `Q` で囲み (グラフィックス状態を元に戻して) から、最後にパッチを描く。
fn add_cover_patches(
    doc: &mut lopdf::Document,
    orig: &[u8],
    jobs: &[CoverJob],
    dpi: f32,
    settings: &InterpreterSettings,
) -> Result<usize, String> {
    use crate::content_filter::{self, Covers};
    use crate::cover_patch::{
        Params, compute_patches, dilate, max_abs_diff, patch_matrix, seam_patches, text_alpha,
        text_core_mask, text_mask_from_alpha,
    };
    use lopdf::{Object, Stream, dictionary};

    // 出力ページの描画用に、現時点の文書をメモリ上へ書き出す
    let mut buf = Vec::new();
    doc.save_to(&mut buf)
        .map_err(|e| format!("cover: save: {e}"))?;
    let full_pdf =
        Pdf::new(orig.to_vec()).map_err(|e| format!("cover: hayro load (orig): {e:?}"))?;
    let comp_pdf = Pdf::new(buf).map_err(|e| format!("cover: hayro load (output): {e:?}"))?;
    let full_pages = full_pdf.pages();
    let comp_pages = comp_pdf.pages();
    let cache_full = RenderCache::new();
    let cache_comp = RenderCache::new();
    let params = Params::default();
    // 文字だけを白地・黒地に描いた元の複製 (文字の中身の画素を、色によらず求める)。
    // 作れなければ、plan_cover_layers が求めた範囲だけを使う
    let no_cover = Covers::default();
    let t0w_pdf = content_filter::text_only_bytes_covers(orig, &no_cover, false)
        .ok()
        .and_then(|b| Pdf::new(b).ok());
    let t0b_pdf = content_filter::text_only_bytes_covers(orig, &no_cover, true)
        .ok()
        .and_then(|b| Pdf::new(b).ok());
    let t0w_pages = t0w_pdf.as_ref().map(|p| p.pages());
    let t0b_pages = t0b_pdf.as_ref().map(|p| p.pages());
    let (cache_t0w, cache_t0b) = (RenderCache::new(), RenderCache::new());

    let mut total = 0usize;
    for job in jobs {
        let idx = (job.pno - 1) as usize;
        let fp = full_pages
            .get(idx)
            .ok_or_else(|| format!("cover: page {} missing in the original", job.pno))?;
        let cp = comp_pages
            .get(idx)
            .ok_or_else(|| format!("cover: page {} missing in the output", job.pno))?;
        // 等倍で描く (理由は keep_text_pdf の nt の説明を参照)
        let full = raster_rgb(fp, &cache_full, settings, job.tw, job.th, dpi, 1)?;
        let comp = raster_rgb(cp, &cache_comp, settings, job.tw, job.th, dpi, 1)?;
        // パッチを置いてよい範囲の外は、差があっても無視する
        let mut allowed = vec![false; (job.tw as usize) * (job.th as usize)];
        for z in &job.zones {
            let (x0, y0) = (
                z[0].floor().max(0.0) as usize,
                z[1].floor().max(0.0) as usize,
            );
            let (x1, y1) = (
                (z[2].ceil().max(0.0) as usize).min(job.tw as usize),
                (z[3].ceil().max(0.0) as usize).min(job.th as usize),
            );
            for y in y0..y1 {
                allowed[y * job.tw as usize + x0..y * job.tw as usize + x1.max(x0)].fill(true);
            }
        }
        // 文字の画素 (縁のにじみまで)。覆いの縁の境目を隠す帯から、文字を除くのに使う
        let mut ink: Option<Vec<bool>> = None;
        // 元で文字が隠れている画素 (文字の中身の画素で、元の描画には文字が見えない) の近く。
        // 覆いの縁の画素のずれ・文字の描き方の違いで出る差は、文字の画素ではないので除く
        if let (Some(wp), Some(bp)) = (
            t0w_pages.as_ref().and_then(|p| p.get(idx)),
            t0b_pages.as_ref().and_then(|p| p.get(idx)),
        ) && let (Ok(a), Ok(b)) = (
            raster_rgb(wp, &cache_t0w, settings, job.tw, job.th, dpi, 1),
            raster_rgb(bp, &cache_t0b, settings, job.tw, job.th, dpi, 1),
        ) && let Some(core) = text_core_mask(&a, &b, job.tw, job.th)
        {
            ink = text_alpha(&a, &b, job.tw, job.th).map(|al| text_mask_from_alpha(&al));
            let n = (job.tw as usize) * (job.th as usize);
            let hidden: Vec<bool> = (0..n)
                .map(|i| {
                    core[i]
                        && max_abs_diff(&full[i * 3..i * 3 + 3], &job.nt[i * 3..i * 3 + 3])
                            <= params.hide_thr
                })
                .collect();
            let near = dilate(&hidden, job.tw as usize, job.th as usize, 2);
            for i in 0..n {
                if near[i] {
                    allowed[i] = true;
                }
            }
        }
        let mut patches = compute_patches(
            &full,
            &job.nt,
            &comp,
            &job.bg,
            job.tw,
            job.th,
            &params,
            Some(&allowed),
        );
        // 覆いを文字層へ残した範囲の縁の、背景との境目を隠す。背景のラスターは範囲の中だけ覆いが無く、
        // ビューアが補間・縮小すると境目が滲んで、ベクターの覆いが掛からない外側に細線が出る。
        // 縁に沿った帯を、覆いを含む文字なしの描画 (nt) の画素で、文字以外にだけ敷く
        if !job.seams.is_empty()
            && let Some(ink) = &ink
        {
            patches.extend(seam_patches(
                &job.nt,
                ink,
                &job.seams,
                job.tw,
                job.th,
                params.tile,
            ));
        }
        if patches.is_empty() {
            continue;
        }

        let mut tail = String::from("Q\n");
        let mut xobjs: Vec<(String, lopdf::ObjectId)> = Vec::new();
        for (k, p) in patches.iter().enumerate() {
            let mut mask = Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => p.w as i64,
                    "Height" => p.h as i64,
                    "ColorSpace" => "DeviceGray",
                    "BitsPerComponent" => 8,
                },
                p.mask.clone(),
            );
            mask.compress().map_err(|e| format!("cover: flate: {e}"))?;
            let mask_id = doc.add_object(mask);
            let mut img = Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => p.w as i64,
                    "Height" => p.h as i64,
                    "ColorSpace" => "DeviceRGB",
                    "BitsPerComponent" => 8,
                    "SMask" => Object::Reference(mask_id),
                },
                p.rgb.clone(),
            );
            img.compress().map_err(|e| format!("cover: flate: {e}"))?;
            let img_id = doc.add_object(img);
            let name = format!("KozouCov{k}");
            let m = patch_matrix(job.bg_m, p.x0, p.y0, p.x0 + p.w, p.y0 + p.h, job.tw, job.th);
            tail.push_str(&format!(
                "q {:.5} {:.5} {:.5} {:.5} {:.5} {:.5} cm /{name} Do Q\n",
                m[0], m[1], m[2], m[3], m[4], m[5]
            ));
            xobjs.push((name, img_id));
        }
        total += patches.len();

        let q_open = doc.add_object(Stream::new(dictionary! {}, b"q\n".to_vec()));
        let tail_id = doc.add_object(Stream::new(dictionary! {}, tail.into_bytes()));
        let page_dict = doc
            .get_object_mut(job.page_id)
            .and_then(Object::as_dict_mut)
            .map_err(|e| format!("cover: page dict: {e}"))?;
        let mut contents: Vec<Object> = page_dict
            .get(b"Contents")
            .and_then(Object::as_array)
            .map_err(|e| format!("cover: page contents: {e}"))?
            .clone();
        // contents[0] は背景。その直後 (元の内容の前) に q、最後に Q とパッチ
        contents.insert(1.min(contents.len()), q_open.into());
        contents.push(tail_id.into());
        page_dict.set("Contents", Object::Array(contents));
        let xo = page_dict
            .get_mut(b"Resources")
            .and_then(Object::as_dict_mut)
            .map_err(|e| format!("cover: page resources: {e}"))?
            .get_mut(b"XObject")
            .and_then(Object::as_dict_mut)
            .map_err(|e| format!("cover: page XObject: {e}"))?;
        for (name, id) in xobjs {
            xo.set(name, Object::Reference(id));
        }
    }
    Ok(total)
}

// ── 未対応機能の検出 ─────────────────────────────────────────────────────────
//
// hayro 0.8 で MuPDF と描画が食い違うことを確認済みの機能: ノックアウトグループ
// (透明グループ辞書の /K true)。ブレンドモード・アイソレーション・色キーマスクは
// 実測で一致したため検出対象にしていない (複合ケースは未検証)。

const MAX_DEPTH: usize = 16;

/// ページ (と、そこから辿れる Form XObject / SMask グループ) が未対応機能を使っていれば、
/// その名前を返す。
fn unsupported_feature(page: &Page<'_>) -> Option<&'static str> {
    // フォールバック先が無いので、エラーにはせず、警告して描画を続ける。
    if is_knockout_group(page.raw()) {
        eprintln!("[render] hayro: knockout group is not supported; output may differ");
    } else {
        let mut seen = std::collections::HashSet::new();
        if let Some(f) = scan_resources(page.resources(), 0, &mut seen) {
            eprintln!("[render] hayro: {f} is not supported; output may differ");
        }
    }
    None
}

fn is_knockout_group(dict: &Dict<'_>) -> bool {
    dict.get::<Dict<'_>>(b"Group")
        .and_then(|g| g.get::<bool>(b"K"))
        .unwrap_or(false)
}

fn scan_resources(
    res: &Resources<'_>,
    depth: usize,
    seen: &mut std::collections::HashSet<String>,
) -> Option<&'static str> {
    if depth > MAX_DEPTH {
        return None;
    }
    // Form XObject
    for key in res.x_objects.keys() {
        if let Some(stream) = res.x_objects.get::<Stream<'_>>(key.as_ref())
            && let Some(f) = scan_form(&stream, depth, seen)
        {
            return Some(f);
        }
    }
    // ExtGState の SMask グループ (/SMask << /G form >>)
    for key in res.ext_g_states.keys() {
        let Some(gs) = res.ext_g_states.get::<Dict<'_>>(key.as_ref()) else {
            continue;
        };
        if let Some(stream) = gs
            .get::<Dict<'_>>(b"SMask")
            .and_then(|sm| sm.get::<Stream<'_>>(b"G"))
            && let Some(f) = scan_form(&stream, depth, seen)
        {
            return Some(f);
        }
    }
    None
}

fn scan_form(
    stream: &Stream<'_>,
    depth: usize,
    seen: &mut std::collections::HashSet<String>,
) -> Option<&'static str> {
    // 循環参照・重複走査を避ける
    if !seen.insert(format!("{:?}", stream.obj_id())) {
        return None;
    }
    let dict = stream.dict();
    if is_knockout_group(dict) {
        return Some("knockout group");
    }
    let res = dict.get::<Dict<'_>>(b"Resources")?;
    scan_resources(&Resources::new(res), depth + 1, seen)
}

// ── フォント解決 ─────────────────────────────────────────────────────────────

/// hayro の font_resolver。
/// - 標準14フォント: hayro 同梱フォント (どの OS でも同じ見た目・メトリクス互換)
/// - 埋め込みなしフォント: 名前一致 → 文字集合(CJK等)・属性に応じた系統 →
///   hayro 同梱の標準フォント、の順で探す
fn resolve_font(query: &FontQuery) -> Option<(FontData, u32)> {
    match query {
        FontQuery::Standard(s) => Some(s.get_font_data()),
        FontQuery::Fallback(f) => {
            system_fallback(f).or_else(|| Some(f.pick_standard_font().get_font_data()))
        }
    }
}

struct SystemFonts {
    db: fontdb::Database,
    /// 読み込み済みフォントデータ (TTC は大きいので共有する)
    cache: Mutex<HashMap<fontdb::ID, FontData>>,
}

fn system_fonts() -> &'static SystemFonts {
    static FONTS: OnceLock<SystemFonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        // Android など fontdb が既定で見ないディレクトリ
        for dir in ["/system/fonts", "/system/font", "/data/fonts"] {
            if std::path::Path::new(dir).is_dir() {
                db.load_fonts_dir(dir);
            }
        }
        SystemFonts {
            db,
            cache: Mutex::new(HashMap::new()),
        }
    })
}

impl SystemFonts {
    fn data(&self, id: fontdb::ID) -> Option<(FontData, u32)> {
        let index = self.db.face(id)?.index;
        if let Some(d) = self.cache.lock().ok()?.get(&id) {
            return Some((d.clone(), index));
        }
        let bytes: Vec<u8> = self.db.with_face_data(id, |data, _| data.to_vec())?;
        let d: FontData = Arc::new(bytes);
        self.cache.lock().ok()?.insert(id, d.clone());
        Some((d, index))
    }
}

/// 比較用の正規化: 英数字のみ小文字化 ("MS-Gothic" と "MS Gothic" を同一視)
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// "Arial-BoldMT" "MS-PGothic,Bold" 等から、スタイル語尾を除いたファミリ名を作る。
/// ("MS-Gothic" のようにハイフンがファミリ名の一部のものは壊さない)
fn family_stem(name: &str) -> String {
    const STYLES: &[&str] = &[
        "bold",
        "italic",
        "oblique",
        "regular",
        "roman",
        "light",
        "medium",
        "semibold",
        "bolditalic",
        "boldoblique",
        "boldmt",
        "italicmt",
        "bolditalicmt",
        "bt",
        "mt",
    ];
    let base = name.split(',').next().unwrap_or(name).trim();
    if let Some((head, tail)) = base.rsplit_once('-')
        && STYLES.contains(&norm(tail).as_str())
    {
        return head.to_string();
    }
    base.to_string()
}

fn system_fallback(q: &FallbackFontQuery) -> Option<(FontData, u32)> {
    let sf = system_fonts();
    if sf.db.is_empty() {
        return None;
    }

    // 1) 名前一致 (PostScript 名 → フォント名 → ファミリ名)
    if let Some(id) = find_by_name(&sf.db, q) {
        return sf.data(id);
    }

    // 2) 文字集合 (CID フォント) に応じた系統。ここで見つからなければ、
    //    日本語等を無理に Latin フォントで描くより同梱標準フォントに任せる。
    if let Some(cc) = &q.character_collection {
        let candidates: &[&str] = match cc.family {
            CidFamily::AdobeJapan1 => JA_FAMILIES,
            CidFamily::AdobeGB1 => ZH_HANS_FAMILIES,
            CidFamily::AdobeCNS1 => ZH_HANT_FAMILIES,
            CidFamily::AdobeKorea1 => KO_FAMILIES,
            // Identity / Custom は言語不明。日本語→中国語→韓国語の順で広く持つものを試す。
            _ => {
                return find_by_families(&sf.db, q, &[JA_FAMILIES, ZH_HANS_FAMILIES, KO_FAMILIES])
                    .and_then(|id| sf.data(id));
            }
        };
        return find_by_families(&sf.db, q, &[candidates]).and_then(|id| sf.data(id));
    }

    // 3) Latin 系: 等幅 / セリフ / サンセリフ
    let group: &[&str] = if q.is_fixed_pitch {
        MONO_FAMILIES
    } else if q.is_serif {
        SERIF_FAMILIES
    } else {
        SANS_FAMILIES
    };
    find_by_families(&sf.db, q, &[group]).and_then(|id| sf.data(id))
}

fn weight_of(q: &FallbackFontQuery) -> fontdb::Weight {
    if q.is_bold {
        fontdb::Weight::BOLD
    } else {
        fontdb::Weight(q.font_weight.clamp(100, 900) as u16)
    }
}

fn style_of(q: &FallbackFontQuery) -> fontdb::Style {
    if q.is_italic {
        fontdb::Style::Italic
    } else {
        fontdb::Style::Normal
    }
}

fn find_by_name(db: &fontdb::Database, q: &FallbackFontQuery) -> Option<fontdb::ID> {
    // PostScript 名の完全一致 (正規化比較)
    if let Some(ps) = q.post_script_name.as_deref().or(q.font_name.as_deref()) {
        let want = norm(ps);
        if let Some(f) = db.faces().find(|f| norm(&f.post_script_name) == want) {
            return Some(f.id);
        }
    }
    // ファミリ名 (スタイル語尾を除いたもの) + 太さ・斜体で最近傍
    let mut names: Vec<String> = Vec::new();
    for n in [&q.font_family, &q.post_script_name, &q.font_name]
        .into_iter()
        .flatten()
    {
        let stem = family_stem(n);
        if !stem.is_empty() && !names.contains(&stem) {
            names.push(stem);
        }
    }
    for stem in names {
        let want = norm(&stem);
        // PDF の BaseFont 名は "ArialMT" のように末尾に MT 等が付くことがある
        let alt = want.strip_suffix("mt").map(str::to_string);
        let family = db.faces().find_map(|f| {
            f.families
                .iter()
                .map(|(n, _)| n)
                .find(|n| {
                    let nn = norm(n);
                    nn == want || alt.as_deref() == Some(nn.as_str())
                })
                .cloned()
        });
        if let Some(fam) = family {
            let id = db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(&fam)],
                weight: weight_of(q),
                stretch: fontdb::Stretch::Normal,
                style: style_of(q),
            });
            if id.is_some() {
                return id;
            }
        }
    }
    None
}

/// 候補ファミリ群を先頭から順に探し、最初に存在したもので最近傍の face を返す。
fn find_by_families(
    db: &fontdb::Database,
    q: &FallbackFontQuery,
    groups: &[&[&str]],
) -> Option<fontdb::ID> {
    for group in groups {
        for fam in *group {
            let want = norm(fam);
            let exists = db
                .faces()
                .any(|f| f.families.iter().any(|(n, _)| norm(n) == want));
            if !exists {
                continue;
            }
            let id = db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(fam)],
                weight: weight_of(q),
                stretch: fontdb::Stretch::Normal,
                style: style_of(q),
            });
            if id.is_some() {
                return id;
            }
        }
    }
    None
}

// 系統ごとの代替候補 (優先順)。OS 標準のものを先に、次に Noto/Source Han 等の汎用フォント。
const JA_FAMILIES: &[&str] = &[
    // Windows
    "Yu Gothic UI",
    "Yu Gothic",
    "Meiryo UI",
    "Meiryo",
    "MS PGothic",
    "MS Gothic",
    // macOS / iOS
    "Hiragino Sans",
    "Hiragino Kaku Gothic ProN",
    "Hiragino Kaku Gothic Pro",
    "Osaka",
    // Linux / Android / 汎用
    "Noto Sans CJK JP",
    "Noto Sans JP",
    "Source Han Sans JP",
    "Source Han Sans",
    "IPAexGothic",
    "IPAGothic",
    "IPAPGothic",
    "TakaoPGothic",
    "Takao Gothic",
    "VL Gothic",
    "VL PGothic",
    "Droid Sans Japanese",
    "Droid Sans Fallback",
    "Noto Serif CJK JP",
    "Noto Sans CJK SC",
    "WenQuanYi Micro Hei",
];
const ZH_HANS_FAMILIES: &[&str] = &[
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "SimSun",
    "SimHei",
    "PingFang SC",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Source Han Sans SC",
    "Source Han Sans CN",
    "WenQuanYi Micro Hei",
    "WenQuanYi Zen Hei",
    "Droid Sans Fallback",
    "Noto Sans CJK JP",
];
const ZH_HANT_FAMILIES: &[&str] = &[
    "Microsoft JhengHei UI",
    "Microsoft JhengHei",
    "MingLiU",
    "PMingLiU",
    "PingFang TC",
    "Noto Sans CJK TC",
    "Noto Sans TC",
    "Source Han Sans TC",
    "Source Han Sans TW",
    "WenQuanYi Zen Hei",
    "Droid Sans Fallback",
    "Noto Sans CJK JP",
];
const KO_FAMILIES: &[&str] = &[
    "Malgun Gothic",
    "Gulim",
    "Batang",
    "Apple SD Gothic Neo",
    "AppleGothic",
    "Noto Sans CJK KR",
    "Noto Sans KR",
    "Source Han Sans K",
    "Source Han Sans KR",
    "NanumGothic",
    "Droid Sans Fallback",
    "Noto Sans CJK JP",
];
const SANS_FAMILIES: &[&str] = &[
    "Arial",
    "Helvetica",
    "Helvetica Neue",
    "Segoe UI",
    "Liberation Sans",
    "Arimo",
    "DejaVu Sans",
    "Noto Sans",
    "Roboto",
    "Droid Sans",
];
const SERIF_FAMILIES: &[&str] = &[
    "Times New Roman",
    "Times",
    "Liberation Serif",
    "Tinos",
    "DejaVu Serif",
    "Noto Serif",
    "Droid Serif",
];
const MONO_FAMILIES: &[&str] = &[
    "Courier New",
    "Courier",
    "Menlo",
    "Consolas",
    "Liberation Mono",
    "Cousine",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Droid Sans Mono",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_ignores_separators_and_case() {
        assert_eq!(norm("MS-PGothic"), norm("MS PGothic"));
        assert_eq!(family_stem("Arial-BoldMT"), "Arial");
        assert_eq!(family_stem("MS-PGothic,Bold"), "MS-PGothic");
        assert_eq!(family_stem("MS-Gothic"), "MS-Gothic");
    }

    #[test]
    fn min_stroke_width_scales_with_supersample() {
        // グローバル設定に依存しないよう、現在値を基準に倍率だけを確かめる
        let (p, t) = current_min_stroke().widths();
        assert_eq!(min_stroke_widths_for(1), (p, t));
        assert_eq!(min_stroke_widths_for(2), (p * 2.0, t * 2.0));
        // 倍率 0 は 1 として扱う
        assert_eq!(min_stroke_widths_for(0), (p, t));
    }

    #[test]
    fn min_stroke_parse() {
        assert_eq!(parse_min_stroke("").unwrap(), None);
        assert_eq!(parse_min_stroke(" default ").unwrap(), None);
        assert_eq!(parse_min_stroke("ON").unwrap(), Some(MinStroke::On));
        assert_eq!(parse_min_stroke("off").unwrap(), Some(MinStroke::Off));
        assert_eq!(
            parse_min_stroke("0.15, 0.1").unwrap(),
            Some(MinStroke::Custom {
                path: 0.15,
                text: 0.1
            })
        );
        // 数値 1 つは両方に使う
        assert_eq!(
            parse_min_stroke("0").unwrap(),
            Some(MinStroke::Custom {
                path: 0.0,
                text: 0.0
            })
        );
        // 上限で丸める
        assert_eq!(
            parse_min_stroke("99,0.2").unwrap(),
            Some(MinStroke::Custom {
                path: HAYRO_MIN_STROKE_WIDTH_MAX,
                text: 0.2
            })
        );
        assert!(parse_min_stroke("-1").is_err());
        assert!(parse_min_stroke("nan").is_err());
        assert!(parse_min_stroke("abc").is_err());
        assert!(parse_min_stroke("0.3,").is_err());
        assert!(parse_min_stroke("0.3,0.2,0.1").is_err());
    }

    #[test]
    fn min_stroke_widths_values() {
        assert_eq!(MinStroke::On.widths(), (0.3, 0.25));
        assert_eq!(MinStroke::Off.widths(), (0.0, 0.0));
        assert_eq!(
            MinStroke::Custom {
                path: 0.2,
                text: 0.1
            }
            .widths(),
            (0.2, 0.1)
        );
    }

    #[test]
    fn jpeg_options_spec() {
        assert_eq!(parse_jpeg_options(""), Ok(None));
        assert_eq!(parse_jpeg_options("default"), Ok(None));
        assert_eq!(
            parse_jpeg_options("444"),
            Ok(Some(JpegOptions {
                subsampling: 444,
                trellis: false
            }))
        );
        assert_eq!(
            parse_jpeg_options("420,trellis"),
            Ok(Some(JpegOptions {
                subsampling: 420,
                trellis: true
            }))
        );
        assert_eq!(
            parse_jpeg_options("4:2:2, Trellis"),
            Ok(Some(JpegOptions {
                subsampling: 422,
                trellis: true
            }))
        );
        assert!(parse_jpeg_options("411").is_err());
        assert!(parse_jpeg_options("444,fast").is_err());
        assert_eq!(
            JpegOptions::default(),
            JpegOptions {
                subsampling: 444,
                trellis: true
            }
        );
    }

    /// 画像ファイル (1 ページの PDF にしてから) の SVG 出力: <svg> に画像が埋め込まれ、寸法は画素数 (1pt/画素)
    #[test]
    fn render_svg_page_embeds_image_files() {
        let dir = std::env::temp_dir().join(format!("kozou_hsvg_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rgba: Vec<u8> = (0..6 * 4)
            .flat_map(|i| [(i * 9) as u8, 40, 200, if i % 3 == 0 { 90 } else { 255 }])
            .collect();
        let img = image::RgbaImage::from_raw(6, 4, rgba).unwrap();
        let png = dir.join("a.png");
        img.save(&png).unwrap();

        let out = render_svg_page(png.to_str().unwrap(), 0).unwrap();
        assert!(
            out.svg.contains("<svg"),
            "{}",
            &out.svg[..out.svg.len().min(200)]
        );
        assert!(out.svg.contains("<image"));
        assert_eq!((out.page_w_pt, out.page_h_pt), (6.0, 4.0));
        // ページ番号が範囲外・PDF でも画像でもないものは Err (呼び出し側が MuPDF にフォールバックする)
        assert!(render_svg_page(png.to_str().unwrap(), 1).is_err());
        let txt = dir.join("a.txt");
        std::fs::write(&txt, "hello").unwrap();
        assert!(render_svg_page(txt.to_str().unwrap(), 0).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 面付け解除のセル SVG: ルート要素だけがセルの矩形になる
    #[test]
    fn crop_svg_root_replaces_only_root_attributes() {
        let svg = "<svg viewBox=\"0 0 6 4\" width=\"6\" height=\"4\" xmlns=\"x\"><image width=\"6\"/></svg>";
        assert_eq!(
            crop_svg_root(svg, 3.0, 0.0, 3.0, 4.0).unwrap(),
            "<svg viewBox=\"3 0 3 4\" width=\"3\" height=\"4\" xmlns=\"x\"><image width=\"6\"/></svg>"
        );
        assert!(crop_svg_root("<svg>", 0.0, 0.0, 1.0, 1.0).is_err());
    }
}
