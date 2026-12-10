// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/render.rs
// ページレンダリング (JPEG / PNG / SVG 対応)

use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Serialize, Deserialize)]
pub struct RenderRequest {
    pub path: String,
    pub page_index: i32,
    pub dpi: u32,
    /// "jpeg" / "png" / "svg"
    pub format: Option<String>,
    pub quality: Option<u8>,
    pub output: Option<String>,
    /// リフロー可能文書のレイアウト幅 (pt)。省略時は 450pt
    #[serde(default)]
    pub layout_w: Option<f32>,
    /// リフロー可能文書のレイアウト高さ (pt)。省略時は 600pt
    #[serde(default)]
    pub layout_h: Option<f32>,
    /// リフロー可能文書のフォントサイズ (pt)。省略時は 12pt
    #[serde(default)]
    pub layout_em: Option<f32>,
    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。1以下/省略=無効
    /// (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化され、
    /// 細い罫線/ヘアラインの消失・フェードを緩和する(生成時間はやや増える)。
    #[serde(default)]
    pub supersample_max: Option<i32>,
    /// 描画エンジン: "mupdf" / "auto" (hayro を試し、失敗時は MuPDF) /
    /// "hayro" (hayro のみ。失敗はエラー)。
    /// 省略時の優先順位: `set_default_engine` (GUI の設定) → 環境変数
    /// PDF_KOZOU_RENDER_ENGINE → "auto"。
    /// hayro は feature "hayro" を付けてビルドした場合のみ有効 (無効時 "auto" は MuPDF)。
    #[serde(default)]
    pub engine: Option<String>,
    /// 画面表示用の描画 (ビューワー)。true のとき、JPEG のトレリス量子化は設定にかかわらず
    /// 使わない (ページ送りを遅くしないため)。省略 = false
    #[serde(default)]
    pub preview: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
    MuPdf,
    Auto,
    Hayro,
}

impl Engine {
    fn parse(v: &str) -> Option<Self> {
        match v.trim().to_ascii_lowercase().as_str() {
            "mupdf" => Some(Engine::MuPdf),
            "auto" => Some(Engine::Auto),
            "hayro" => Some(Engine::Hayro),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Engine::MuPdf => "mupdf",
            Engine::Auto => "auto",
            Engine::Hayro => "hayro",
        }
    }

    /// 優先順位: リクエスト → set_default_engine → 環境変数 → auto
    fn resolve(req: &RenderRequest) -> Self {
        Self::resolve_with(req.engine.as_deref())
    }

    /// リクエストに engine 指定が無い処理 (面付け等) 用
    pub(crate) fn resolve_default() -> Self {
        Self::resolve_with(None)
    }

    fn resolve_with(requested: Option<&str>) -> Self {
        if let Some(v) = requested
            && let Some(e) = Self::parse(v)
        {
            return e;
        }
        if let Some(e) = Self::from_code(DEFAULT_ENGINE.load(Ordering::Relaxed)) {
            return e;
        }
        if let Ok(v) = std::env::var("PDF_KOZOU_RENDER_ENGINE")
            && !v.trim().is_empty()
        {
            match Self::parse(&v) {
                Some(e) => return e,
                None => eprintln!(
                    "[render] unknown PDF_KOZOU_RENDER_ENGINE={v:?} (use mupdf|auto|hayro); using auto"
                ),
            }
        }
        Engine::Auto
    }

    fn code(self) -> u8 {
        match self {
            Engine::MuPdf => 1,
            Engine::Auto => 2,
            Engine::Hayro => 3,
        }
    }

    fn from_code(c: u8) -> Option<Self> {
        match c {
            1 => Some(Engine::MuPdf),
            2 => Some(Engine::Auto),
            3 => Some(Engine::Hayro),
            _ => None,
        }
    }
}

/// GUI 等から設定するプロセス全体の既定エンジン (0 = 未設定)
static DEFAULT_ENGINE: AtomicU8 = AtomicU8::new(0);

/// プロセス全体の既定の描画エンジンを設定する。
/// "mupdf" | "auto" | "hayro"。空文字 / "default" で未設定に戻す (環境変数に従う)。
/// 不正な値は Err。feature "hayro" 無しのビルドでも設定自体は受け付ける
/// (描画時は MuPDF になる。`hayro_available` で確認できる)。
pub fn set_default_engine(name: &str) -> std::result::Result<(), String> {
    let n = name.trim();
    if n.is_empty() || n.eq_ignore_ascii_case("default") {
        DEFAULT_ENGINE.store(0, Ordering::Relaxed);
        return Ok(());
    }
    let e = Engine::parse(n).ok_or_else(|| format!("unknown render engine: {name:?}"))?;
    DEFAULT_ENGINE.store(e.code(), Ordering::Relaxed);
    Ok(())
}

/// 現在、リクエストで指定が無い場合に使われるエンジン名
pub fn default_engine_name() -> &'static str {
    Engine::from_code(DEFAULT_ENGINE.load(Ordering::Relaxed))
        .or_else(|| {
            std::env::var("PDF_KOZOU_RENDER_ENGINE")
                .ok()
                .and_then(|v| Engine::parse(&v))
        })
        .unwrap_or(Engine::Auto)
        .name()
}

/// hayro の細線・文字の太らせ補正を設定する (プロセス全体)。
/// "on" (推奨値: パス 0.3 / テキスト 0.25) | "off" (太らせない) | "<パス>,<テキスト>" (画素幅)。
/// 空文字 / "default" で未設定に戻す (環境変数 PDF_KOZOU_HAYRO_MIN_STROKE → on)。
/// feature "hayro" 無しのビルドでは何もしない (MuPDF の描画には影響しない)。
pub fn set_hayro_min_stroke(spec: &str) -> std::result::Result<(), String> {
    #[cfg(feature = "hayro")]
    {
        crate::render_hayro::set_min_stroke(spec)
    }
    #[cfg(not(feature = "hayro"))]
    {
        let _ = spec;
        Ok(())
    }
}

/// 現在の太らせ補正の状態 (GUI 表示用)
#[derive(Serialize)]
pub struct HayroStrokeState {
    /// "on" | "off" | "custom"
    pub mode: &'static str,
    /// 現在有効な画素幅 (パス)
    pub path: f32,
    /// 現在有効な画素幅 (テキスト)
    pub text: f32,
    /// 「オン」の画素幅 (パス)
    pub recommended_path: f32,
    /// 「オン」の画素幅 (テキスト)
    pub recommended_text: f32,
}

pub fn hayro_min_stroke_state() -> HayroStrokeState {
    #[cfg(feature = "hayro")]
    {
        use crate::render_hayro::{MinStroke, current_min_stroke, recommended_min_stroke};
        let m = current_min_stroke();
        let mode = match m {
            MinStroke::On => "on",
            MinStroke::Off => "off",
            MinStroke::Custom { .. } => "custom",
        };
        let (path, text) = m.widths();
        let (recommended_path, recommended_text) = recommended_min_stroke();
        HayroStrokeState {
            mode,
            path,
            text,
            recommended_path,
            recommended_text,
        }
    }
    #[cfg(not(feature = "hayro"))]
    {
        HayroStrokeState {
            mode: "on",
            path: 0.3,
            text: 0.25,
            recommended_path: 0.3,
            recommended_text: 0.25,
        }
    }
}

/// hayro 描画結果の JPEG エンコード設定を変更する (プロセス全体)。
/// "<サブサンプリング>[,trellis]" (例: "444" / "420" / "420,trellis")。
/// 空文字 / "default" で未設定に戻す (環境変数 PDF_KOZOU_JPEG_SUBSAMPLING /
/// PDF_KOZOU_JPEG_TRELLIS → 4:4:4・トレリスあり)。
/// feature "hayro" 無しのビルドでは何もしない (MuPDF の描画には影響しない)。
pub fn set_hayro_jpeg_options(spec: &str) -> std::result::Result<(), String> {
    #[cfg(feature = "hayro")]
    {
        crate::render_hayro::set_jpeg_options(spec)
    }
    #[cfg(not(feature = "hayro"))]
    {
        let _ = spec;
        Ok(())
    }
}

/// 現在の JPEG エンコード設定 (GUI 表示用)
#[derive(Serialize)]
pub struct HayroJpegState {
    /// 色差サブサンプリング: 444 | 422 | 420
    pub subsampling: u16,
    /// トレリス量子化 (ビューワーの描画では、この設定にかかわらず使わない)
    pub trellis: bool,
}

pub fn hayro_jpeg_options_state() -> HayroJpegState {
    #[cfg(feature = "hayro")]
    {
        let o = crate::render_hayro::current_jpeg_options();
        HayroJpegState {
            subsampling: o.subsampling,
            trellis: o.trellis,
        }
    }
    #[cfg(not(feature = "hayro"))]
    {
        HayroJpegState {
            subsampling: 444,
            trellis: true,
        }
    }
}

/// このビルドが hayro 描画を含むか (feature "hayro")
pub fn hayro_available() -> bool {
    cfg!(feature = "hayro")
}

#[derive(Serialize)]
pub struct RenderResponse {
    pub ok: bool,
    pub image_b64: String,
    pub format: String,
    pub width_px: u32,
    pub height_px: u32,
    pub page_w_pt: f32,
    pub page_h_pt: f32,
    pub dpi: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

pub fn render(req: &RenderRequest) -> Result<RenderResponse> {
    use crate::ffi::{
        FfiResult, kozou_drop_buffer, kozou_new_context, kozou_render_page as ffi_render,
    };
    use std::ffi::CString;
    use std::os::raw::c_int;

    let format = req.format.as_deref().unwrap_or("jpeg");

    // SVG 出力。hayro-svg (純 Rust) で出す。"auto" は失敗時に MuPDF (DocumentWriter) へフォールバックする。
    if format == "svg" {
        let engine = Engine::resolve(req);
        #[cfg(feature = "hayro")]
        if engine != Engine::MuPdf {
            let t0 = std::time::Instant::now();
            match crate::render_hayro::render_svg_page(&req.path, req.page_index) {
                Ok(s) => {
                    eprintln!(
                        "[render] engine=hayro-svg (requested={}) page={} {:?}",
                        engine.name(),
                        req.page_index,
                        t0.elapsed()
                    );
                    let metadata = crate::compress::collect_metadata(&req.path);
                    return finish_svg_string(req, s.svg, s.page_w_pt, s.page_h_pt, &metadata);
                }
                Err(e) if engine == Engine::Hayro => {
                    eprintln!("[render] engine=hayro svg failed (no fallback): {e}");
                    return Err(CoreError::Internal(format!("hayro svg: {e}")));
                }
                Err(e) => crate::engine_notice::report_fallback(
                    "render_svg",
                    Some(req.path.as_str()),
                    Some(req.page_index),
                    &e,
                ),
            }
        }
        #[cfg(not(feature = "hayro"))]
        if engine == Engine::Hayro {
            return Err(CoreError::InvalidArg(
                "built without the \"hayro\" feature".into(),
            ));
        }
        // MuPDF (従来の DocumentWriter 方式。Windows では動作しない場合あり)
        // TODO: SVG も C FFI 化する
        let mut doc =
            mupdf::Document::open(&req.path).map_err(|e| CoreError::MuPdf(e.to_string()))?;
        if doc.is_reflowable().unwrap_or(false) {
            let w = req.layout_w.unwrap_or(450.0);
            let h = req.layout_h.unwrap_or(600.0);
            let em = req.layout_em.unwrap_or(12.0);
            doc.layout(w, h, em)
                .map_err(|e| CoreError::MuPdf(e.to_string()))?;
        }
        let page = doc
            .load_page(req.page_index)
            .map_err(|e| CoreError::MuPdf(e.to_string()))?;
        let bounds = page.bounds().map_err(|e| CoreError::MuPdf(e.to_string()))?;
        let metadata = crate::compress::collect_metadata(&req.path);
        return render_svg(req, &page, &bounds, &metadata);
    }

    // hayro (純 Rust) での描画。"auto" は失敗時に下の MuPDF 描画へフォールバックする。
    // 注: release プロファイルは panic=abort のため、hayro 内部の panic はフォールバック
    // できない。既定を MuPDF にしているのはそのため (自己検証の導入後に見直す)。
    // 診断ログは他の描画ログと同様に stderr (eprintln!) へ出す。
    let engine = Engine::resolve(req);
    #[cfg(feature = "hayro")]
    if engine != Engine::MuPdf {
        let t0 = std::time::Instant::now();
        match crate::render_hayro::render_page(
            &req.path,
            req.page_index,
            req.dpi,
            format == "png",
            req.quality.unwrap_or(85),
            req.supersample_max.unwrap_or(1),
            req.preview.unwrap_or(false),
        ) {
            Ok(img) => {
                eprintln!(
                    "[render] engine=hayro (requested={}) page={} dpi={} {}x{}px {:?}",
                    engine.name(),
                    req.page_index,
                    req.dpi,
                    img.width_px,
                    img.height_px,
                    t0.elapsed()
                );
                return finish_render(
                    req,
                    format,
                    img.bytes,
                    img.width_px,
                    img.height_px,
                    img.page_w_pt,
                    img.page_h_pt,
                );
            }
            Err(e) if engine == Engine::Hayro => {
                eprintln!("[render] engine=hayro failed (no fallback): {e}");
                return Err(CoreError::Internal(format!("hayro render: {e}")));
            }
            Err(e) => crate::engine_notice::report_fallback(
                "render",
                Some(req.path.as_str()),
                Some(req.page_index),
                &e.to_string(),
            ),
        }
    }
    #[cfg(not(feature = "hayro"))]
    if engine != Engine::MuPdf {
        eprintln!(
            "[render] engine={} requested but this build has no \"hayro\" feature; using mupdf",
            engine.name()
        );
        if engine == Engine::Hayro {
            return Err(CoreError::InvalidArg(
                "built without the \"hayro\" feature".into(),
            ));
        }
    }

    // MuPDF は、文字コードが GID の CID キー付き CFF フォント (◀ など) を描けないので、直した
    // 一時コピーを渡す (直すものが無ければ元のまま。結果はファイルごとにキャッシュする)。
    // 画像 (JPEG・PNG など) は、MuPDF に直接開かせると、解像度メタデータでページ寸法が決まって、
    // hayro・変換と寸法が食い違う。1 画素 = 1pt の 1 ページ PDF にして渡す (作れなければ元のまま)。
    let img_pdf = crate::image_pdf::pdf_copy_for_render(req.path.as_str());
    let mu_input = match &img_pdf {
        Some(t) => crate::font_gidfix_lopdf::mupdf_input_if(false, &t.path()),
        None => crate::font_gidfix_lopdf::mupdf_input(req.path.as_str()),
    };
    let c_path =
        CString::new(mu_input.path()).map_err(|_| CoreError::InvalidArg("invalid path".into()))?;

    let fmt_code: c_int = if format == "png" { 1 } else { 0 };
    let quality = req.quality.unwrap_or(85) as c_int;
    let dpi = req.dpi as f32;
    let lw = req.layout_w.unwrap_or(0.0);
    let lh = req.layout_h.unwrap_or(0.0);
    let lem = req.layout_em.unwrap_or(0.0);

    let mut width: c_int = 0;
    let mut height: c_int = 0;
    let mut page_w_pt: f32 = 0.0;
    let mut page_h_pt: f32 = 0.0;
    let mut ffi_result = FfiResult::default();

    let buf_ptr = unsafe {
        let ctx = kozou_new_context();
        if ctx.is_null() {
            return Err(CoreError::MuPdf("kozou_new_context failed".into()));
        }
        let buf = ffi_render(
            ctx,
            c_path.as_ptr(),
            req.page_index,
            dpi,
            lw,
            lh,
            lem,
            fmt_code,
            quality,
            req.supersample_max.unwrap_or(1) as c_int,
            &mut width,
            &mut height,
            &mut page_w_pt,
            &mut page_h_pt,
            &mut ffi_result,
        );
        mupdf_sys::fz_drop_context(ctx);
        buf
    };

    if ffi_result.ok == 0 {
        return Err(CoreError::MuPdf(format!("{ffi_result}")));
    }
    if buf_ptr.is_null() {
        return Err(CoreError::MuPdf("render returned null buffer".into()));
    }

    // fz_buffer からバイト列を取得
    let raw_bytes: Vec<u8> = unsafe {
        let ctx = kozou_new_context();
        if ctx.is_null() {
            return Err(CoreError::MuPdf("kozou_new_context failed (drop)".into()));
        }
        let mut data_ptr: *const u8 = std::ptr::null();
        let len = crate::ffi::kozou_buffer_get_data(ctx, buf_ptr, &mut data_ptr);
        let bytes = if !data_ptr.is_null() && len > 0 {
            std::slice::from_raw_parts(data_ptr, len).to_vec()
        } else {
            vec![]
        };
        kozou_drop_buffer(ctx, buf_ptr);
        mupdf_sys::fz_drop_context(ctx);
        bytes
    };

    finish_render(
        req,
        format,
        raw_bytes,
        width as u32,
        height as u32,
        page_w_pt,
        page_h_pt,
    )
}

/// エンコード済み画像にメタデータを埋め込み、出力/レスポンスを組み立てる (エンジン共通)
fn finish_render(
    req: &RenderRequest,
    format: &str,
    raw_bytes: Vec<u8>,
    width_px: u32,
    height_px: u32,
    page_w_pt: f32,
    page_h_pt: f32,
) -> Result<RenderResponse> {
    // 画像ファイルとして書き出す JPEG は、ラスタライズ時に jpegtran 方式で可逆最適化する
    // (どのエンジンで描いても共通)。プレビュー (output 無し) は遅延を避けるため対象外。
    #[cfg(feature = "jpeg-optimize")]
    let raw_bytes = if format != "png" && req.output.is_some() {
        crate::jpeg_optimize::optimize_or_keep(raw_bytes)
    } else {
        raw_bytes
    };
    // メタデータを画像バイト列に埋め込む（PDF のみ・非 PDF はスキップ）
    let metadata = crate::compress::collect_metadata(&req.path);
    let image_bytes = if metadata.is_empty() {
        raw_bytes
    } else {
        match format {
            "png" => embed_metadata_png(raw_bytes, &metadata),
            _ => embed_metadata_jpeg(raw_bytes, &metadata),
        }
    };

    if let Some(out_path) = &req.output {
        std::fs::write(out_path, &image_bytes)?;
        return Ok(RenderResponse {
            ok: true,
            image_b64: String::new(),
            format: format.to_string(),
            width_px,
            height_px,
            page_w_pt,
            page_h_pt,
            dpi: req.dpi,
            output: Some(out_path.clone()),
        });
    }

    use base64::Engine as _;
    let image_b64 = base64::engine::general_purpose::STANDARD.encode(&image_bytes);
    Ok(RenderResponse {
        ok: true,
        image_b64,
        format: format.to_string(),
        width_px,
        height_px,
        page_w_pt,
        page_h_pt,
        dpi: req.dpi,
        output: None,
    })
}

// ── JPEG メタデータ埋め込み ─────────────────────────────────────────────────
//
// JPEG APP1 セグメント (FF E1) として EXIF を挿入する。
// EXIF は Windows エクスプローラ・macOS Finder・各種ビューアで
// タイトル・作者・著作権等として表示される標準フォーマット。
//
// COM セグメント (FF FE) も残してソフトウェアの互換性を確保する。
//
// 挿入順: SOI | APP1(EXIF) | COM | 元の残りデータ
pub fn embed_metadata_jpeg(jpeg_bytes: Vec<u8>, metadata: &[(String, String)]) -> Vec<u8> {
    if metadata.is_empty() || jpeg_bytes.len() < 2 {
        return jpeg_bytes;
    }

    // メタデータ値を取得するヘルパー
    let get = |key: &str| -> Option<&str> {
        metadata
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };

    // COM セグメント（互換性用テキストコメント）を構築
    // COM は ASCII/Latin-1 のみ対応。非 ASCII は含めない（Windows で文字化け）
    let comment = build_metadata_comment(metadata);
    let com_seg = if !comment.is_empty() && comment.is_ascii() {
        let cb = comment.as_bytes();
        let seg_len = (cb.len() + 2) as u16;
        let mut seg = Vec::with_capacity(4 + cb.len());
        seg.push(0xFF);
        seg.push(0xFE);
        seg.push((seg_len >> 8) as u8);
        seg.push((seg_len & 0xFF) as u8);
        seg.extend_from_slice(cb);
        seg
    } else {
        vec![]
    };

    // EXIF APP1 セグメントを構築
    eprintln!(
        "[exif] CreationDate={:?} ModDate={:?}",
        get("CreationDate"),
        get("ModDate")
    );
    let exif_payload = build_exif_payload(
        get("Title"),
        get("Author"),
        get("Creator"), // Software
        get("CreationDate"),
        get("ModDate"),
        get("Subject"),
        get("Keywords"),
    );

    let app1_seg = if !exif_payload.is_empty() {
        // APP1: FF E1 | length(2, BE, length フィールド自身含む) | "Exif\0\0" | TIFF
        let total_len = (exif_payload.len() + 2) as u16;
        let mut seg = Vec::with_capacity(4 + exif_payload.len());
        seg.push(0xFF);
        seg.push(0xE1);
        seg.push((total_len >> 8) as u8);
        seg.push((total_len & 0xFF) as u8);
        seg.extend_from_slice(&exif_payload);
        seg
    } else {
        vec![]
    };

    // 既存のAPP1(EXIF)とCOMを除いた残りを収集（二重挿入防止）
    let rest = skip_existing_app1_and_com(&jpeg_bytes[2..]);

    let mut result = Vec::with_capacity(2 + app1_seg.len() + com_seg.len() + rest.len());
    result.extend_from_slice(&jpeg_bytes[..2]); // SOI
    result.extend_from_slice(&app1_seg);
    result.extend_from_slice(&com_seg);
    result.extend_from_slice(rest);
    result
}

/// 既存の APP1(EXIF) と COM セグメントをスキップして残りを返す
fn skip_existing_app1_and_com(data: &[u8]) -> &[u8] {
    let mut pos = 0;
    while pos + 3 < data.len() {
        if data[pos] != 0xFF {
            break;
        }
        let marker = data[pos + 1];
        // COM (FF FE) または APP1 (FF E1) をスキップ
        if marker == 0xFE || marker == 0xE1 {
            let seg_len = ((data[pos + 2] as usize) << 8) | (data[pos + 3] as usize);
            pos += 2 + seg_len;
        } else {
            break;
        }
    }
    &data[pos..]
}

/// EXIF ペイロードを構築する（"Exif\0\0" + TIFF ヘッダ + IFD0 + Exif SubIFD）
///
/// 構造: "Exif\0\0" | TIFF-LE-header(8) | IFD0 | ExifSubIFD | value_area
/// TIFF ヘッダ: "II"(LE) | 0x002A | offset_to_IFD0(4)
///
/// Windows ファイルプロパティで表示される主要タグ:
///   IFD0:
///     0x010E ImageDescription (ASCII)  ← Title (ASCII のみ、互換性)
///     0x013B Artist            (ASCII)  ← Author
///     0x0131 Software          (ASCII)  ← Creator
///     0x8298 Copyright         (ASCII)  ← Keywords（著作権情報として転用）
///     0x0132 DateTime          (ASCII)  ← ModDate (YYYY:MM:DD HH:MM:SS)
///     0x8769 ExifIFD           (LONG)   ← Exif Sub IFD へのオフセット
///     0x9C9B XPTitle           (BYTE/UTF-16LE) ← Title（日本語対応）
///     0x9C9D XPAuthor          (BYTE/UTF-16LE) ← Author
///     0x9C9C XPComment         (BYTE/UTF-16LE) ← Subject
///     0x9C9F XPSubject         (BYTE/UTF-16LE) ← Subject
///     0x9C9E XPKeywords        (BYTE/UTF-16LE) ← Keywords
///   Exif SubIFD:
///     0x9003 DateTimeOriginal  (ASCII)  ← CreationDate
fn build_exif_payload(
    title: Option<&str>,
    artist: Option<&str>,
    software: Option<&str>,
    creation_date: Option<&str>,
    mod_date: Option<&str>,
    subject: Option<&str>,
    keywords: Option<&str>,
) -> Vec<u8> {
    // ASCII 形式タグに UTF-8 をそのまま格納（NUL終端）
    // EXIF 仕様上は ASCII 型だが UTF-8 を入れても
    // Windows・macOS・多くのビューアで読める。
    // XP タグ（UTF-16 LE）が主、こちらは補助的な格納。
    let to_ascii = |s: &str| -> Vec<u8> {
        // NUL バイトのみ除去してそのまま UTF-8 として格納
        let mut v: Vec<u8> = s.bytes().filter(|&b| b != 0).collect();
        v.push(0); // NUL 終端
        v
    };

    // UTF-16 LE 変換（XP タグ用、NUL終端）
    let to_utf16le = |s: &str| -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        v.push(0);
        v.push(0);
        v
    };

    // 日付文字列 → EXIF 日時 "YYYY:MM:DD HH:MM:SS\0"
    // PDF 形式: "D:YYYYMMDDHHmmSS"
    // ISO 8601: "YYYY-MM-DDTHH:MM:SSZ" （DOCX core.xml の dcterms:created）
    let to_exif_date = |s: &str| -> Vec<u8> {
        let s = s.strip_prefix("D:").unwrap_or(s);
        // すでに EXIF 形式 "YYYY:MM:DD HH:MM:SS" ならそのまま使う
        let date = if s.len() >= 19
            && s.chars().nth(4) == Some(':')
            && s.chars().nth(7) == Some(':')
            && s.chars().nth(10) == Some(' ')
        {
            s[..19].to_string()
        } else if s.contains('-') && s.contains('T') {
            // ISO 8601: "2024-01-15T09:30:00Z" or "2024-01-15T09:30:00+09:00"
            let parts: Vec<&str> = s.splitn(2, 'T').collect();
            let date_part = parts[0].replace('-', ":");
            let time_part = if parts.len() > 1 {
                // タイムゾーン記号より前の時刻本体のみ取る
                let t = parts[1];
                let time_body = if let Some(pos) = t.find(['+', '-', 'Z']) {
                    &t[..pos]
                } else {
                    t
                };
                if time_body.len() >= 8 {
                    time_body[..8].to_string()
                } else {
                    "00:00:00".to_string()
                }
            } else {
                "00:00:00".to_string()
            };
            format!("{date_part} {time_part}")
        } else if s.len() >= 14 {
            // PDF 形式 "YYYYMMDDHHMMSS"
            format!(
                "{}:{}:{} {}:{}:{}",
                &s[0..4],
                &s[4..6],
                &s[6..8],
                &s[8..10],
                &s[10..12],
                &s[12..14]
            )
        } else if s.len() >= 8 {
            format!("{}:{}:{} 00:00:00", &s[0..4], &s[4..6], &s[6..8])
        } else {
            return vec![];
        };
        let mut v = date.into_bytes();
        v.push(0);
        v
    };

    // ── IFD0 タグを構築 ────────────────────────────────────────────────────
    const TYPE_ASCII: u16 = 2;
    const TYPE_BYTE: u16 = 1;
    const TYPE_SHORT: u16 = 3;
    const TYPE_LONG: u16 = 4;
    const TYPE_UNDEFINED: u16 = 7; // UserComment 用

    // (tag_id, type, data)
    let mut ifd0_tags: Vec<(u16, u16, Vec<u8>)> = Vec::new();

    // 0x010E ImageDescription (ASCII のみ) ← Title
    // EXIF 仕様上 ASCII 型で日本語を入れると exiftool 等で文字化けする
    // 非 ASCII 文字を含む場合は省略し、XPTitle (UTF-16LE) のみ使用する
    if let Some(v) = title {
        let ascii_only = v.is_ascii();
        if ascii_only {
            ifd0_tags.push((0x010E, TYPE_ASCII, to_ascii(v)));
        }
        // Windows 用 XPTitle (UTF-16 LE) — 日本語対応
        ifd0_tags.push((0x9C9B, TYPE_BYTE, to_utf16le(v)));
    }

    // 0x013B Artist ← Author（ASCII のみ、非 ASCII は XPAuthor に任せる）
    if let Some(v) = artist {
        if v.is_ascii() {
            ifd0_tags.push((0x013B, TYPE_ASCII, to_ascii(v)));
        }
        // Windows 用 XPAuthor (UTF-16 LE) — 日本語対応
        ifd0_tags.push((0x9C9D, TYPE_BYTE, to_utf16le(v)));
    }

    // 0x8298 Copyright ← Author（ASCII のみ）
    if let Some(v) = artist
        && v.is_ascii()
    {
        ifd0_tags.push((0x8298, TYPE_ASCII, to_ascii(v)));
    }

    // 0x0131 Software ← Creator（ASCII のみ）
    if let Some(v) = software
        && v.is_ascii()
    {
        ifd0_tags.push((0x0131, TYPE_ASCII, to_ascii(v)));
    }

    // 0x0132 DateTime (ASCII) ← ModDate
    if let Some(v) = mod_date {
        let d = to_exif_date(v);
        if !d.is_empty() {
            ifd0_tags.push((0x0132, TYPE_ASCII, d));
        }
    }

    // Windows XP タグ（UTF-16 LE）
    // XPComment (0x9C9C) → Windows「コメント」プロパティに表示
    // Subject があればそれを、なければ Keywords を使う
    {
        let comment_val = subject.or(keywords);
        if let Some(v) = comment_val {
            ifd0_tags.push((0x9C9C, TYPE_BYTE, to_utf16le(v))); // XPComment
        }
    }
    if let Some(v) = subject {
        ifd0_tags.push((0x9C9F, TYPE_BYTE, to_utf16le(v))); // XPSubject
    }
    if let Some(v) = keywords {
        ifd0_tags.push((0x9C9E, TYPE_BYTE, to_utf16le(v))); // XPKeywords
    }

    // ExifSubIFD リンクは後で追加（オフセットが確定してから）
    // 0x8769 ExifIFD pointer を IFD0 に追加する

    // ── Exif SubIFD タグを構築 ─────────────────────────────────────────────
    let mut exif_sub_tags: Vec<(u16, u16, Vec<u8>)> = Vec::new();

    // Windows エクスプローラが「撮影日時」を表示するために必要な標準タグ
    // FlashPixVersion (0xA000): "0100" → Flashpix 1.0
    exif_sub_tags.push((0xA000, TYPE_UNDEFINED, b"0100".to_vec()));
    // ColorSpace (0xA001): 0xFFFF = Uncalibrated
    // MuPDF の fz_device_rgb は sRGB に近いが ICC プロファイル保証なし
    exif_sub_tags.push((0xA001, TYPE_SHORT, vec![0xFF, 0xFF]));

    // 0x9003 DateTimeOriginal ← CreationDate
    // macOS Finder「作成日」・Android・exiftool で表示
    if let Some(v) = creation_date {
        let d = to_exif_date(v);
        if !d.is_empty() {
            exif_sub_tags.push((0x9003, TYPE_ASCII, d.clone()));
            exif_sub_tags.push((0x9004, TYPE_ASCII, d)); // DateTimeDigitized も同値
        }
    }

    // 0x9286 UserComment ← Keywords（主）、Subject（あれば）
    // UserComment の形式:
    //   ASCII コンテンツ → "ASCII\0\0\0" (8バイト) + ASCII テキスト
    //   非 ASCII コンテンツ → "UNICODE\0" (8バイト) + UTF-16BE
    // Windows は "ASCII\0\0\0" 形式を正しく表示できる
    {
        let comment_parts: Vec<&str> = [
            subject.filter(|s| !s.is_empty()),
            keywords.filter(|s| !s.is_empty()),
        ]
        .iter()
        .flatten()
        .copied()
        .collect();

        if !comment_parts.is_empty() {
            let combined = comment_parts.join("; ");
            let uc = if combined.is_ascii() {
                // ASCII 形式: "ASCII\0\0\0" + ASCII テキスト
                let mut v: Vec<u8> = b"ASCII\0\0\0".to_vec();
                v.extend_from_slice(combined.as_bytes());
                v
            } else {
                // UNICODE 形式: "UNICODE\0" (8バイト) + UTF-16LE
                // Windows ExifPropertyHandler は UTF-16LE を期待する
                let mut v: Vec<u8> = b"UNICODE\0".to_vec();
                for unit in combined.encode_utf16() {
                    v.extend_from_slice(&unit.to_le_bytes()); // BE→LE に修正
                }
                v
            };
            exif_sub_tags.push((0x9286, TYPE_UNDEFINED, uc));
        }
    }

    let has_exif_sub = !exif_sub_tags.is_empty();

    if ifd0_tags.is_empty() && !has_exif_sub {
        return vec![];
    }

    // ExifIFD ポインタをソート前に追加（ダミー値 0、後で上書き）
    if has_exif_sub {
        ifd0_tags.push((0x8769, TYPE_LONG, vec![0, 0, 0, 0])); // ExifIFD オフセット（後で上書き）
    }

    // タグをタグ番号昇順にソート（TIFF 仕様要件）
    ifd0_tags.sort_by_key(|t| t.0);
    exif_sub_tags.sort_by_key(|t| t.0);

    // ── オフセット計算 ─────────────────────────────────────────────────────
    // TIFF ヘッダ: 8 バイト
    // IFD0: 2(count) + n*12(entries) + 4(next=0)
    // ExifSubIFD: 2(count) + m*12(entries) + 4(next=0)
    // value area: IFD0 の長い値 + ExifSubIFD の長い値

    let tiff_header_size: u32 = 8;
    let ifd0_n = ifd0_tags.len() as u32;
    let ifd0_size = 2 + ifd0_n * 12 + 4;

    let exif_sub_n = exif_sub_tags.len() as u32;
    let exif_sub_size = if has_exif_sub {
        2 + exif_sub_n * 12 + 4
    } else {
        0
    };

    let ifd0_start = tiff_header_size;
    let exif_sub_start = ifd0_start + ifd0_size;
    let value_area_start = exif_sub_start + exif_sub_size;

    // IFD0 の ExifIFD ポインタを正しいオフセットで上書き
    if has_exif_sub && let Some(entry) = ifd0_tags.iter_mut().find(|(tag, _, _)| *tag == 0x8769) {
        entry.2 = exif_sub_start.to_le_bytes().to_vec();
    }

    // ── IFD0 エントリを組み立て ────────────────────────────────────────────
    let mut value_area: Vec<u8> = Vec::new();
    let mut ifd0_entries: Vec<u8> = Vec::new();
    ifd0_entries.extend_from_slice(&(ifd0_n as u16).to_le_bytes());

    for (tag, typ, data) in &ifd0_tags {
        // count: 型ごとの「要素数」
        //   BYTE(1), ASCII(2), UNDEFINED(7) → バイト数 = 要素数
        //   SHORT(3) → バイト数 ÷ 2 = 要素数
        //   LONG(4)  → バイト数 ÷ 4 = 要素数
        let count: u32 = match *typ {
            3 /* SHORT */    => (data.len() / 2) as u32,
            4 /* LONG */     => (data.len() / 4) as u32,
            _ => data.len() as u32,
        };
        ifd0_entries.extend_from_slice(&tag.to_le_bytes());
        ifd0_entries.extend_from_slice(&typ.to_le_bytes());
        ifd0_entries.extend_from_slice(&count.to_le_bytes());
        if data.len() <= 4 {
            let mut val = [0u8; 4];
            val[..data.len()].copy_from_slice(data);
            ifd0_entries.extend_from_slice(&val);
        } else {
            let offset = (value_area_start + value_area.len() as u32).to_le_bytes();
            ifd0_entries.extend_from_slice(&offset);
            value_area.extend_from_slice(data);
        }
    }
    ifd0_entries.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

    // ── Exif SubIFD エントリを組み立て ────────────────────────────────────
    let mut exif_sub_entries: Vec<u8> = Vec::new();
    if has_exif_sub {
        exif_sub_entries.extend_from_slice(&(exif_sub_n as u16).to_le_bytes());
        for (tag, typ, data) in &exif_sub_tags {
            let count: u32 = match *typ {
                3 /* SHORT */    => (data.len() / 2) as u32,
                4 /* LONG */     => (data.len() / 4) as u32,
                _ => data.len() as u32,
            };
            exif_sub_entries.extend_from_slice(&tag.to_le_bytes());
            exif_sub_entries.extend_from_slice(&typ.to_le_bytes());
            exif_sub_entries.extend_from_slice(&count.to_le_bytes());
            if data.len() <= 4 {
                let mut val = [0u8; 4];
                val[..data.len()].copy_from_slice(data);
                exif_sub_entries.extend_from_slice(&val);
            } else {
                let offset = (value_area_start + value_area.len() as u32).to_le_bytes();
                exif_sub_entries.extend_from_slice(&offset);
                value_area.extend_from_slice(data);
            }
        }
        exif_sub_entries.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0
    }

    // ── TIFF ヘッダ組み立て ────────────────────────────────────────────────
    let mut tiff: Vec<u8> = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&0x002Au16.to_le_bytes());
    tiff.extend_from_slice(&ifd0_start.to_le_bytes());
    tiff.extend_from_slice(&ifd0_entries);
    tiff.extend_from_slice(&exif_sub_entries);
    tiff.extend_from_slice(&value_area);

    // ── EXIF ペイロード = "Exif\0\0" + TIFF ──────────────────────────────
    let mut payload = Vec::with_capacity(6 + tiff.len());
    payload.extend_from_slice(b"Exif\0\0");
    payload.extend_from_slice(&tiff);

    // デバッグ: ExifOffset の値を確認
    eprintln!(
        "[exif] ifd0_n={} exif_sub_start={} value_area_start={} payload_len={}",
        ifd0_n,
        exif_sub_start,
        value_area_start,
        payload.len()
    );

    payload
}

// ── PNG メタデータ埋め込み ──────────────────────────────────────────────────
//
// 複数のチャンクで各環境に対応する:
//   eXIf: Windows エクスプローラ・macOS Finder・Photoshop（EXIF データ）
//   iTXt: exiftool・GIMP 等（Title/Author/Keywords 等 UTF-8）
//   iTXt XML:com.adobe.xmp: Adobe 系・macOS（XMP メタデータ）
//
// 全チャンクを IHDR の直後に挿入する
pub fn embed_metadata_png(png_bytes: Vec<u8>, metadata: &[(String, String)]) -> Vec<u8> {
    if metadata.is_empty() || png_bytes.len() < 33 {
        return png_bytes;
    }

    let sig_ihdr_end = 33; // 8(シグネチャ) + 25(IHDRチャンク)

    let get = |key: &str| -> Option<&str> {
        metadata
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };

    let mut chunks: Vec<u8> = Vec::new();

    // ── 1. eXIf チャンク（EXIF）──────────────────────────────────────────
    // Windows エクスプローラ・macOS Finder・Photoshop 等で表示される
    let exif_payload = build_exif_payload(
        get("Title"),
        get("Author"),
        get("Creator"),
        get("CreationDate"),
        get("ModDate"),
        get("Subject"),
        get("Keywords"),
    );
    if !exif_payload.is_empty() {
        // eXIf チャンク: length | "eXIf" | TIFF-data (Exif\0\0 なし) | CRC
        // 注意: PNG の eXIf は "Exif\0\0" プレフィックスを含まない
        //       JPEG APP1 の場合は "Exif\0\0" が先頭に付くが PNG は不要
        let tiff_data = &exif_payload[6..]; // "Exif\0\0" の6バイトを除いた TIFF 部分
        let length = tiff_data.len() as u32;
        let chunk_type = b"eXIf";
        let crc = png_crc(chunk_type, tiff_data);
        chunks.extend_from_slice(&length.to_be_bytes());
        chunks.extend_from_slice(chunk_type);
        chunks.extend_from_slice(tiff_data);
        chunks.extend_from_slice(&crc.to_be_bytes());
    }

    // ── 2. iTXt チャンク（テキストメタデータ）─────────────────────────────
    // exiftool・GIMP・ImageMagick 等で表示される
    const PNG_TEXT_KEYS: &[(&str, &str)] = &[
        ("Title", "Title"),
        ("Author", "Author"),
        ("Subject", "Subject"),
        ("Keywords", "Keywords"),
        ("Creator", "Software"),
        ("CreationDate", "Creation Time"),
        ("ModDate", "Modification Time"),
    ];
    for (meta_key, png_key) in PNG_TEXT_KEYS {
        if let Some(value) = get(meta_key) {
            // 日付フィールドは ISO 8601 に正規化
            let iso;
            let val = if *meta_key == "CreationDate" || *meta_key == "ModDate" {
                iso = normalize_to_iso8601(value);
                if iso.is_empty() {
                    continue;
                }
                iso.as_str()
            } else {
                value
            };
            chunks.extend_from_slice(&build_png_itxt_chunk(png_key, val));
        }
    }

    // ── 3. XMP iTXt チャンク（Adobe/macOS）───────────────────────────────
    // macOS Finder の詳細情報・Adobe 製品で表示される
    let xmp = build_xmp_packet(metadata);
    if !xmp.is_empty() {
        chunks.extend_from_slice(&build_png_itxt_chunk("XML:com.adobe.xmp", &xmp));
    }

    if chunks.is_empty() {
        return png_bytes;
    }

    // IHDR 以降から既存の eXIf / iTXt / tEXt チャンクを除去してから挿入
    let mut rest: Vec<u8> = Vec::new();
    let mut pos = sig_ihdr_end;
    while pos + 12 <= png_bytes.len() {
        let length = u32::from_be_bytes([
            png_bytes[pos],
            png_bytes[pos + 1],
            png_bytes[pos + 2],
            png_bytes[pos + 3],
        ]) as usize;
        if pos + 8 + length + 4 > png_bytes.len() {
            rest.extend_from_slice(&png_bytes[pos..]);
            break;
        }
        let chunk_type = &png_bytes[pos + 4..pos + 8];
        // eXIf / iTXt / tEXt は上書きするので既存チャンクをスキップ
        let skip = matches!(chunk_type, b"eXIf" | b"iTXt" | b"tEXt");
        if !skip {
            rest.extend_from_slice(&png_bytes[pos..pos + 12 + length]);
        }
        pos += 12 + length;
    }

    let mut result = Vec::with_capacity(sig_ihdr_end + chunks.len() + rest.len());
    result.extend_from_slice(&png_bytes[..sig_ihdr_end]);
    result.extend_from_slice(&chunks);
    result.extend_from_slice(&rest);
    result
}

/// PNG CRC-32 計算 (チャンクタイプ + データに対して)
fn png_crc(chunk_type: &[u8], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in chunk_type.iter().chain(data.iter()) {
        let idx = ((crc ^ byte as u32) & 0xFF) as usize;
        crc = CRC_TABLE[idx] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// CRC-32 テーブル (IEEE 多項式)
static CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// SVG 文字列 (hayro-svg の出力) にメタデータを埋め込み、出力先 (req.output) へ書く。
/// 出力先が無いときは base64 にして返す (JSON モード)。
fn finish_svg_string(
    req: &RenderRequest,
    svg: String,
    page_w: f32,
    page_h: f32,
    metadata: &[(String, String)],
) -> Result<RenderResponse> {
    let svg = if metadata.is_empty() {
        svg
    } else {
        embed_metadata_svg(svg, metadata)
    };
    let (width_px, height_px) = (
        (page_w * req.dpi as f32 / 72.0) as u32,
        (page_h * req.dpi as f32 / 72.0) as u32,
    );
    if let Some(ref p) = req.output {
        std::fs::write(p, svg.as_bytes()).map_err(CoreError::Io)?;
        return Ok(RenderResponse {
            ok: true,
            image_b64: String::new(),
            format: "svg".to_string(),
            width_px,
            height_px,
            page_w_pt: page_w,
            page_h_pt: page_h,
            dpi: req.dpi,
            output: Some(p.clone()),
        });
    }
    use base64::Engine as _;
    Ok(RenderResponse {
        ok: true,
        image_b64: base64::engine::general_purpose::STANDARD.encode(svg.as_bytes()),
        format: "svg".into(),
        width_px,
        height_px,
        page_w_pt: page_w,
        page_h_pt: page_h,
        dpi: req.dpi,
        output: None,
    })
}

// ── SVG メタデータ埋め込み ──────────────────────────────────────────────────
//
// SVG の <metadata> 要素に Dublin Core (dc:) 形式で埋め込む。
// MuPDF が生成した SVG の <svg ...> タグの直後に挿入する。
fn render_svg(
    req: &RenderRequest,
    page: &mupdf::Page,
    bounds: &mupdf::Rect,
    metadata: &[(String, String)],
) -> Result<RenderResponse> {
    use mupdf::DocumentWriter;
    let page_w = bounds.x1 - bounds.x0;
    let page_h = bounds.y1 - bounds.y0;

    // ── MuPDFには一時ファイルに書き出させる（名前を任せる） ─────
    let tmp_dir = std::env::temp_dir();
    //let uuid = uuid::Uuid::new_v4().simple();
    let mut temp_path = tmp_dir.join(format!("kozou_svg_temp_{}.svg", req.page_index));
    // MuPDF writerが末尾に１を勝手につけることがほとんどなので後でリネームするため。
    let temp_path_ = tmp_dir.join(format!("kozou_svg_temp_{}1.svg", req.page_index));
    let mut temp_str = temp_path.to_string_lossy().into_owned();
    let temp_str_ = temp_path_.to_string_lossy().into_owned();

    eprintln!("DEBUG: MuPDF will write to temporary file: {}", temp_str);

    // MuPDFに書き出させる
    {
        let mut writer = DocumentWriter::new(&temp_str, "svg", "text=path")
            .map_err(|e| CoreError::MuPdf(format!("svg writer: {e}")))?;

        let dev = writer
            .begin_page(*bounds)
            .map_err(|e| CoreError::MuPdf(e.to_string()))?;

        page.run(&dev, &mupdf::Matrix::IDENTITY)
            .map_err(|e| CoreError::MuPdf(e.to_string()))?;

        writer
            .end_page(dev)
            .map_err(|e| CoreError::MuPdf(e.to_string()))?;
    }

    // 少し待ってからファイルが存在するか確認
    std::thread::sleep(std::time::Duration::from_millis(100));

    if !temp_path.exists() && !temp_path_.exists() {
        return Err(CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("MuPDF failed to create temporary SVG: {}", temp_str),
        )));
    }

    if !temp_path.exists() && temp_path_.exists() {
        temp_path = temp_path_.clone();
        temp_str = temp_str_.clone();
    }

    // ── 最終的な出力パスを決定 ───────────────────────────────────
    let final_path = if let Some(ref p) = req.output {
        eprintln!("DEBUG: Renaming to requested output: {}", p);
        p.clone()
    } else {
        temp_str.clone()
    };

    // リネーム実行
    if final_path != temp_str {
        if let Err(e) = std::fs::copy(&temp_path, &final_path) {
            eprintln!("Failed to copy {} -> {}: {}", temp_str, final_path, e);
            // リネーム失敗しても一時ファイルは残す
            return Err(CoreError::Io(e));
        }
        if let Err(e) = std::fs::remove_file(&temp_path) {
            eprintln!("Failed to remove {} -> {}", temp_str, e);
            // リネーム失敗しても一時ファイルは残す
            return Err(CoreError::Io(e));
        }
        eprintln!("DEBUG: Successfully renamed to: {}", final_path);
    }

    // ── メタデータ埋め込み ───────────────────────────────────────
    if !metadata.is_empty() {
        match std::fs::read_to_string(&final_path) {
            Ok(svg_str) => {
                let patched = embed_metadata_svg(svg_str, metadata);
                if let Err(e) = std::fs::write(&final_path, patched.as_bytes()) {
                    eprintln!("Metadata embed failed: {}", e);
                } else {
                    eprintln!("Metadata embedded successfully into {}", final_path);
                }
            }
            Err(e) => {
                eprintln!("Failed to read SVG for metadata: {}", e);
            }
        }
    }

    if req.output.is_some() {
        return Ok(RenderResponse {
            ok: true,
            image_b64: String::new(),
            format: "svg".to_string(),
            width_px: (page_w * req.dpi as f32 / 72.0) as u32,
            height_px: (page_h * req.dpi as f32 / 72.0) as u32,
            page_w_pt: page_w,
            page_h_pt: page_h,
            dpi: req.dpi,
            output: Some(final_path.clone()),
        });
    }

    // JSONモード時はbase64化して一時ファイルを削除
    let svg_bytes = std::fs::read(&final_path).map_err(CoreError::Io)?;
    let _ = std::fs::remove_file(&final_path);

    use base64::Engine as _;
    let image_b64 = base64::engine::general_purpose::STANDARD.encode(&svg_bytes);
    Ok(RenderResponse {
        ok: true,
        image_b64,
        format: "svg".into(),
        width_px: (page_w * req.dpi as f32 / 72.0) as u32,
        height_px: (page_h * req.dpi as f32 / 72.0) as u32,
        page_w_pt: page_w,
        page_h_pt: page_h,
        dpi: req.dpi,
        output: None,
    })
}

/// SVG 文字列の <svg ...> タグの直後に <metadata> ブロックを挿入する
pub fn embed_metadata_svg(svg: String, metadata: &[(String, String)]) -> String {
    // 既存の <metadata>...</metadata> ブロックを除去
    let svg = remove_svg_metadata_block(svg);

    // <svg ...> の閉じ `>` を探し、その直後に新しい <metadata> を挿入
    let insert_after = if let Some(pos) = find_svg_tag_end(&svg) {
        pos
    } else {
        return svg;
    };

    let meta_block = build_svg_metadata(metadata);
    let mut result = String::with_capacity(svg.len() + meta_block.len());
    result.push_str(&svg[..insert_after]);
    result.push('\n');
    result.push_str(&meta_block);
    result.push_str(&svg[insert_after..]);
    result
}

/// SVG から既存の <metadata>...</metadata> ブロックを全て除去する
fn remove_svg_metadata_block(svg: String) -> String {
    let mut result = String::with_capacity(svg.len());
    let mut last_end = 0usize;

    let mut pos = 0;
    while let Some(start) = svg[pos..].find("<metadata") {
        let start = pos + start;

        if let Some(rel_end) = svg[start..].find("</metadata>") {
            let end = start + rel_end + "</metadata>".len();

            // メタデータブロックより前の部分を追加
            result.push_str(&svg[last_end..start]);
            last_end = end;
            pos = end;
        } else {
            break;
        }
    }

    // 残りの部分を追加
    result.push_str(&svg[last_end..]);
    result
}

/// SVG の <svg ...> タグの終端 `>` の位置（次の文字のインデックス）を返す
fn find_svg_tag_end(svg: &str) -> Option<usize> {
    // "<svg" で始まる最初のタグを探す
    let start = svg.find("<svg")?;
    let rest = &svg[start..];
    // タグの終わり `>` を探す（属性値内の `>` を避けるため状態機械で走査）
    let mut in_quote = false;
    let mut quote_char = '"';
    for (i, ch) in rest.char_indices() {
        match ch {
            '"' | '\'' if !in_quote => {
                in_quote = true;
                quote_char = ch;
            }
            c if in_quote && c == quote_char => {
                in_quote = false;
            }
            '>' if !in_quote => {
                return Some(start + i + 1);
            }
            _ => {}
        }
    }
    None
}

/// SVG <metadata> ブロックを生成する（Dublin Core 形式）
fn build_svg_metadata(metadata: &[(String, String)]) -> String {
    let mut lines = vec![
        "<metadata>".to_string(),
        r#"  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#""#.to_string(),
        r#"           xmlns:dc="http://purl.org/dc/elements/1.1/">"#.to_string(),
        "    <rdf:Description>".to_string(),
    ];

    for (key, value) in metadata {
        let normalized;
        let val: &str = if matches!(key.as_str(), "CreationDate" | "ModDate") {
            normalized = normalize_to_iso8601(value);
            if normalized.is_empty() {
                continue;
            }
            normalized.as_str()
        } else {
            value.as_str()
        };

        if let Some(dk) = pdf_key_to_dc(key) {
            let escaped = xml_escape(val);
            lines.push(format!("      <dc:{dk}>{escaped}</dc:{dk}>"));
        }
    }

    lines.extend([
        "    </rdf:Description>".to_string(),
        "  </rdf:RDF>".to_string(),
        "</metadata>".to_string(),
    ]);

    lines.join("\n")
}

/// PDF /Info キー名を Dublin Core 要素名にマッピング
fn pdf_key_to_dc(key: &str) -> Option<&'static str> {
    match key {
        "Title" => Some("title"),
        "Author" => Some("creator"),
        "Subject" => Some("description"),
        "Keywords" => Some("subject"),
        "Creator" => Some("source"),
        "Producer" => Some("publisher"),
        "CreationDate" => Some("date"),
        _ => None,
    }
}

/// XML エスケープ
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

// ── 共通: メタデータをテキストコメント形式にまとめる ────────────────────────
/// XMP パケットを構築する（Dublin Core + xmp: 名前空間）
/// macOS Finder・Adobe 製品・多くの画像ビューアで読まれる
fn build_xmp_packet(metadata: &[(String, String)]) -> String {
    let get = |key: &str| -> Option<&str> {
        metadata
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let esc = |s: &str| -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };

    let mut props = String::new();
    if let Some(v) = get("Title") {
        props.push_str(&format!("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title>\n", esc(v)));
    }
    if let Some(v) = get("Author") {
        props.push_str(&format!(
            "   <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>\n",
            esc(v)
        ));
    }
    if let Some(v) = get("Subject") {
        props.push_str(&format!("   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>\n", esc(v)));
    }
    if let Some(v) = get("Keywords") {
        props.push_str(&format!(
            "   <dc:subject><rdf:Bag><rdf:li>{}</rdf:li></rdf:Bag></dc:subject>\n",
            esc(v)
        ));
    }
    if let Some(v) = get("Creator") {
        props.push_str(&format!(
            "   <xmp:CreatorTool>{}</xmp:CreatorTool>\n",
            esc(v)
        ));
    }
    if let Some(v) = get("CreationDate") {
        // ISO 8601 形式に正規化
        let date = normalize_to_iso8601(v);
        if !date.is_empty() {
            props.push_str(&format!("   <xmp:CreateDate>{date}</xmp:CreateDate>\n"));
            props.push_str(&format!("   <xmp:MetadataDate>{date}</xmp:MetadataDate>\n"));
        }
    }
    if let Some(v) = get("ModDate") {
        let date = normalize_to_iso8601(v);
        if !date.is_empty() {
            props.push_str(&format!("   <xmp:ModifyDate>{date}</xmp:ModifyDate>\n"));
        }
    }

    if props.is_empty() {
        return String::new();
    }

    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:xmp="http://ns.adobe.com/xap/1.0/">
{props}  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="r"?>"#
    )
}

/// 日付文字列を ISO 8601 形式 "YYYY-MM-DDTHH:MM:SS" に正規化する
fn normalize_to_iso8601(s: &str) -> String {
    let s = s.strip_prefix("D:").unwrap_or(s);
    if s.contains('-') && s.contains('T') {
        // 既に ISO 8601 → タイムゾーン含めてそのまま
        s.trim().to_string()
    } else if s.len() >= 19
        && s.chars().nth(4) == Some(':')
        && s.chars().nth(7) == Some(':')
        && s.chars().nth(10) == Some(' ')
    {
        // EXIF 形式 "YYYY:MM:DD HH:MM:SS" → ISO 8601
        format!("{}-{}-{}T{}", &s[0..4], &s[5..7], &s[8..10], &s[11..19])
    } else if s.len() >= 14 {
        // PDF 形式 "YYYYMMDDHHMMSS"
        format!(
            "{}-{}-{}T{}:{}:{}",
            &s[0..4],
            &s[4..6],
            &s[6..8],
            &s[8..10],
            &s[10..12],
            &s[12..14]
        )
    } else if s.len() >= 8 {
        format!("{}-{}-{}T00:00:00", &s[0..4], &s[4..6], &s[6..8])
    } else {
        String::new()
    }
}

fn build_metadata_comment(metadata: &[(String, String)]) -> String {
    let parts: Vec<String> = metadata
        .iter()
        .filter(|(k, _)| {
            matches!(
                k.as_str(),
                "Title" | "Author" | "Subject" | "Keywords" | "Creator" | "Producer"
            )
        })
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    parts.join("; ")
}

/// PNG iTXt チャンクを正しく構築（UTF-8対応 + フィールド完全）
fn build_png_itxt_chunk(keyword: &str, text: &str) -> Vec<u8> {
    let mut data: Vec<u8> = Vec::new();

    // 1. keyword (ASCIIのみ + NUL)
    data.extend_from_slice(keyword.as_bytes());
    data.push(0x00);

    // 2. compression flag (0 = uncompressed)
    data.push(0x00);

    // 3. compression method (0 = zlibなし)
    data.push(0x00);

    // 4. language tag (空 + NUL)
    data.push(0x00);

    // 5. translated keyword (空 + NUL)
    data.push(0x00);

    // 6. text (UTF-8 のまま)
    data.extend_from_slice(text.as_bytes());

    // チャンクヘッダ + CRC
    let length = data.len() as u32;
    let chunk_type = b"iTXt";
    let crc = png_crc(chunk_type, &data);

    let mut chunk = Vec::with_capacity(12 + data.len());
    chunk.extend_from_slice(&length.to_be_bytes());
    chunk.extend_from_slice(chunk_type);
    chunk.extend_from_slice(&data);
    chunk.extend_from_slice(&crc.to_be_bytes());
    chunk
}

// ── 画像メタデータ読み込み ─────────────────────────────────────────────────
//
// JPEG: APP1 セグメントから TIFF/EXIF を自前パース
// PNG : eXIf チャンク（TIFF）+ iTXt チャンク（テキスト）を自前パース
// SVG : XMP の <dc:*> タグを自前パース
//
// 書き込みは既存の embed_metadata_jpeg / embed_metadata_png / embed_metadata_svg を流用。

/// 画像ファイルのメタデータを読み込む。
/// JPEG / PNG / SVG に対応。
/// 戻り値は [(pdf_key, value)] のリスト。
pub fn read_image_metadata(path: &str) -> Vec<(String, String)> {
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[image_meta] read failed: {e}");
            return vec![];
        }
    };

    match ext.as_str() {
        "jpg" | "jpeg" => read_jpeg_metadata(&bytes),
        "png" => read_png_metadata(&bytes),
        "svg" => read_svg_metadata(&bytes),
        other => {
            eprintln!("[image_meta] unsupported format: {other}");
            vec![]
        }
    }
}

/// 画像ファイルのメタデータを上書き保存する。
/// JPEG / PNG / SVG に対応。一時ファイル経由でアトミックに保存。
pub fn write_image_metadata(
    path: &str,
    metadata: &[(String, String)],
) -> std::result::Result<(), String> {
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    let original = std::fs::read(path).map_err(|e| format!("read failed: {e}"))?;

    let updated = match ext.as_str() {
        "jpg" | "jpeg" => embed_metadata_jpeg(original, metadata),
        "png" => embed_metadata_png(original, metadata),
        "svg" => {
            let s =
                String::from_utf8(original).map_err(|e| format!("SVG is not valid UTF-8: {e}"))?;
            embed_metadata_svg(s, metadata).into_bytes()
        }
        other => return Err(format!("unsupported image format: {other}")),
    };

    let tmp = format!("{path}.kozou_tmp");
    std::fs::write(&tmp, &updated).map_err(|e| format!("write tmp failed: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename failed: {e}")
    })?;
    Ok(())
}

// ── JPEG 読み込み ─────────────────────────────────────────────────────────

fn read_jpeg_metadata(data: &[u8]) -> Vec<(String, String)> {
    // SOI マーカー確認 (FF D8)
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return vec![];
    }

    // APP1(EXIF) セグメント (FF E1) を探す
    // JPEG セグメント構造: FF <marker> <len_hi> <len_lo> <data...>
    // len はデータ長 + 2（len フィールド自身を含む）
    let mut pos = 2;
    while pos + 1 < data.len() {
        // FF バイトを探す（パディングバイト FF FF はスキップ）
        if data[pos] != 0xFF {
            break;
        }
        // パディングバイト（FF FF）をスキップ
        let mut marker_pos = pos + 1;
        while marker_pos < data.len() && data[marker_pos] == 0xFF {
            marker_pos += 1;
        }
        if marker_pos >= data.len() {
            break;
        }
        let marker = data[marker_pos];

        // 長さフィールドのないマーカー: SOI/EOI/RST* → 2バイトで終わり
        if marker == 0xD8 || marker == 0xD9 || (0xD0..=0xD7).contains(&marker) {
            pos = marker_pos + 1;
            continue;
        }

        // 長さフィールドあり
        let len_pos = marker_pos + 1;
        if len_pos + 2 > data.len() {
            break;
        }
        let seg_len = ((data[len_pos] as usize) << 8) | (data[len_pos + 1] as usize);
        if seg_len < 2 {
            break;
        }
        let data_start = len_pos + 2;
        let data_end = len_pos + seg_len; // seg_len には len フィールド自身の 2 バイトを含む
        if data_end > data.len() {
            break;
        }

        if marker == 0xE1 {
            // APP1: EXIF または XMP
            let payload = &data[data_start..data_end];
            if payload.len() >= 6 && &payload[..6] == b"Exif\0\0" {
                return parse_tiff_exif(&payload[6..]);
            }
            // XMP は今回未対応（必要なら追加）
        }

        // SOS (FF DA) 以降はデータ領域なのでスキャン終了
        if marker == 0xDA {
            break;
        }

        pos = data_end;
    }
    vec![]
}

// ── PNG 読み込み ──────────────────────────────────────────────────────────

fn read_png_metadata(data: &[u8]) -> Vec<(String, String)> {
    // PNG シグネチャ確認
    if data.len() < 8 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return vec![];
    }

    let mut result: Vec<(String, String)> = Vec::new();
    let mut pos = 8;

    while pos + 12 <= data.len() {
        let length =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        if pos + 8 + length + 4 > data.len() {
            break;
        }
        let chunk_type = &data[pos + 4..pos + 8];
        let chunk_data = &data[pos + 8..pos + 8 + length];

        match chunk_type {
            b"eXIf" => {
                // eXIf チャンクは "Exif\0\0" プレフィックスなしの TIFF 直接
                let mut tiff_result = parse_tiff_exif(chunk_data);
                result.append(&mut tiff_result);
            }
            b"iTXt" => {
                let mut itxt_result = parse_png_itxt(chunk_data);
                result.append(&mut itxt_result);
            }
            b"tEXt" => {
                let mut text_result = parse_png_text(chunk_data);
                result.append(&mut text_result);
            }
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + length;
    }

    // 重複を除去（後の値を優先）
    dedup_metadata(result)
}

// ── SVG 読み込み ──────────────────────────────────────────────────────────

fn read_svg_metadata(data: &[u8]) -> Vec<(String, String)> {
    let text = match std::str::from_utf8(data) {
        Ok(s) => s,
        Err(_) => return vec![],
    };

    let mut result = Vec::new();

    // <dc:title>, <dc:creator>, <dc:description>, <dc:subject> 等を抽出
    let dc_map: &[(&str, &str)] = &[
        ("dc:title", "Title"),
        ("dc:creator", "Author"),
        ("dc:description", "Subject"),
        ("dc:subject", "Keywords"),
        ("dc:source", "Creator"), // pdf_key_to_dc の逆
        ("dc:publisher", "Producer"),
        ("dc:date", "CreationDate"),
    ];
    for (tag, pdf_key) in dc_map {
        if let Some(val) = extract_xml_text(text, tag)
            && !val.is_empty()
        {
            result.push((pdf_key.to_string(), val));
        }
    }

    // <xmp:CreateDate>, <xmp:ModifyDate>
    let date_map: &[(&str, &str)] = &[
        ("xmp:CreateDate", "CreationDate"),
        ("xmp:ModifyDate", "ModDate"),
        ("xmp:CreatorTool", "Creator"),
    ];
    for (tag, pdf_key) in date_map {
        if let Some(val) = extract_xml_text(text, tag)
            && !val.is_empty()
        {
            result.push((pdf_key.to_string(), val));
        }
    }

    dedup_metadata(result)
}

/// XML テキストノードを単純抽出（属性なし・ネストなし）
fn extract_xml_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    // タグの終わり '>' を探す
    let content_start = xml[start..].find('>')? + start + 1;
    let end = xml[content_start..].find(&close)? + content_start;
    let val = xml[content_start..end].trim().to_string();
    // <rdf:Alt><rdf:li> などのネストがある場合は内部テキストを取る
    let raw = if val.starts_with('<') {
        let inner_start = val.find('>')? + 1;
        let inner_end = val[inner_start..].find('<')? + inner_start;
        val[inner_start..inner_end].trim().to_string()
    } else {
        val
    };
    // XML エンティティをデコードして返す
    Some(xml_unescape(&raw))
}

/// XML エンティティを文字にデコードする
fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\x22")
        .replace("&apos;", "\x27")
}

// ── TIFF/EXIF パーサー ────────────────────────────────────────────────────

fn parse_tiff_exif(tiff: &[u8]) -> Vec<(String, String)> {
    if tiff.len() < 8 {
        return vec![];
    }

    // バイトオーダー確認
    let le = match &tiff[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return vec![],
    };
    let read_u16 = |pos: usize| -> Option<u16> {
        if pos + 2 > tiff.len() {
            return None;
        }
        Some(if le {
            u16::from_le_bytes([tiff[pos], tiff[pos + 1]])
        } else {
            u16::from_be_bytes([tiff[pos], tiff[pos + 1]])
        })
    };
    let read_u32 = |pos: usize| -> Option<u32> {
        if pos + 4 > tiff.len() {
            return None;
        }
        Some(if le {
            u32::from_le_bytes([tiff[pos], tiff[pos + 1], tiff[pos + 2], tiff[pos + 3]])
        } else {
            u32::from_be_bytes([tiff[pos], tiff[pos + 1], tiff[pos + 2], tiff[pos + 3]])
        })
    };

    // TIFF マジック確認
    if read_u16(2) != Some(0x002A) {
        let _ = read_u16(2) != Some(0x002A);
    }
    let ifd0_offset = match read_u32(4) {
        Some(v) => v as usize,
        None => return vec![],
    };

    let mut result = Vec::new();
    parse_ifd(tiff, ifd0_offset, le, &read_u16, &read_u32, &mut result);
    dedup_metadata(result)
}

fn parse_ifd(
    tiff: &[u8],
    offset: usize,
    _le: bool,
    read_u16: &impl Fn(usize) -> Option<u16>,
    read_u32: &impl Fn(usize) -> Option<u32>,
    result: &mut Vec<(String, String)>,
) {
    if offset + 2 > tiff.len() {
        return;
    }
    let count = match read_u16(offset) {
        Some(v) => v as usize,
        None => return,
    };

    for i in 0..count {
        let entry_pos = offset + 2 + i * 12;
        if entry_pos + 12 > tiff.len() {
            break;
        }

        let tag = match read_u16(entry_pos) {
            Some(v) => v,
            None => continue,
        };
        let typ = match read_u16(entry_pos + 2) {
            Some(v) => v,
            None => continue,
        };
        let count = match read_u32(entry_pos + 4) {
            Some(v) => v as usize,
            None => continue,
        };
        let value_or_offset = entry_pos + 8;

        // タグ値のバイト列を取得
        let byte_len: usize = match typ {
            1 | 7 => count,     // BYTE / UNDEFINED
            2 => count,         // ASCII
            3 => count * 2,     // SHORT
            4 | 9 => count * 4, // LONG / SLONG
            _ => count,
        };

        let data: &[u8] = if byte_len <= 4 {
            &tiff[value_or_offset..std::cmp::min(value_or_offset + byte_len, tiff.len())]
        } else {
            let off = match read_u32(value_or_offset) {
                Some(v) => v as usize,
                None => continue,
            };
            if off + byte_len > tiff.len() {
                continue;
            }
            &tiff[off..off + byte_len]
        };

        match tag {
            // IFD0 標準タグ
            0x010E => {
                // ImageDescription → Title (ASCII)
                if let Some(s) = ascii_to_string(data) {
                    result.push(("Title".into(), s));
                }
            }
            0x013B => {
                // Artist → Author (ASCII)
                if let Some(s) = ascii_to_string(data) {
                    result.push(("Author".into(), s));
                }
            }
            0x0131 => {
                // Software → Creator (ASCII)
                if let Some(s) = ascii_to_string(data) {
                    result.push(("Creator".into(), s));
                }
            }
            0x8298 => {
                // Copyright → Subject (ASCII)
                if let Some(s) = ascii_to_string(data) {
                    result.push(("Subject".into(), s));
                }
            }
            0x0132 => {
                // DateTime → ModDate
                if let Some(s) = ascii_to_string(data) {
                    result.push(("ModDate".into(), s));
                }
            }
            // Windows XP 拡張タグ（UTF-16LE）優先
            0x9C9B => {
                // XPTitle → Title
                if let Some(s) = utf16le_to_string(data) {
                    // XP タグは標準タグより後で処理 → dedup で上書き
                    result.push(("Title".into(), s));
                }
            }
            0x9C9D => {
                // XPAuthor → Author
                if let Some(s) = utf16le_to_string(data) {
                    result.push(("Author".into(), s));
                }
            }
            0x9C9C => {
                // XPComment → Subject
                if let Some(s) = utf16le_to_string(data) {
                    result.push(("Subject".into(), s));
                }
            }
            0x9C9E => {
                // XPKeywords → Keywords
                if let Some(s) = utf16le_to_string(data) {
                    result.push(("Keywords".into(), s));
                }
            }
            0x9C9F => {
                // XPSubject → Subject (XPComment より優先)
                if let Some(s) = utf16le_to_string(data) {
                    result.push(("Subject".into(), s));
                }
            }
            // ExifSubIFD ポインタ
            0x8769 => {
                let sub_offset = match read_u32(value_or_offset) {
                    Some(v) => v as usize,
                    None => continue,
                };
                parse_ifd(tiff, sub_offset, _le, read_u16, read_u32, result);
            }
            // ExifSubIFD 内タグ
            0x9003 => {
                // DateTimeOriginal → CreationDate
                if let Some(s) = ascii_to_string(data) {
                    result.push(("CreationDate".into(), s));
                }
            }
            0x9286 => {
                // UserComment → Keywords（Subject と合わせる）
                if let Some(s) = parse_user_comment(data) {
                    result.push(("Keywords".into(), s));
                }
            }
            _ => {}
        }
    }
}

/// ASCII タグ（NUL終端）を String に変換
fn ascii_to_string(data: &[u8]) -> Option<String> {
    let s = data
        .iter()
        .take_while(|&&b| b != 0)
        .copied()
        .collect::<Vec<u8>>();
    if s.is_empty() {
        return None;
    }
    // UTF-8 として試みる（書き出し時に UTF-8 を ASCII 型に入れているため）
    String::from_utf8(s.clone())
        .ok()
        .or_else(|| String::from_utf8_lossy(&s).into_owned().into())
        .filter(|s| !s.is_empty())
}

/// UTF-16LE（NUL終端ペア）を String に変換
fn utf16le_to_string(data: &[u8]) -> Option<String> {
    if data.len() < 2 {
        return None;
    }
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    if units.is_empty() {
        return None;
    }
    String::from_utf16(&units).ok().filter(|s| !s.is_empty())
}

/// UserComment バイト列をデコード
/// 先頭8バイトが文字セット識別子
fn parse_user_comment(data: &[u8]) -> Option<String> {
    if data.len() < 8 {
        return None;
    }
    let charset = &data[..8];
    let content = &data[8..];
    if charset == b"ASCII\0\0\0" {
        ascii_to_string(content)
    } else if charset == b"UNICODE\0" {
        // 書き出し側が UTF-16LE で書いているため LE で読む
        utf16le_to_string(content)
    } else {
        // charset 不明 → UTF-8 として試みる
        let s: String = content
            .iter()
            .take_while(|&&b| b != 0)
            .copied()
            .collect::<Vec<_>>()
            .pipe(|v| String::from_utf8_lossy(&v).trim().to_string());
        if s.is_empty() { None } else { Some(s) }
    }
}

// ── PNG チャンクパーサー ──────────────────────────────────────────────────

/// iTXt チャンクから PDF キーに対応するテキストを取り出す
fn parse_png_itxt(data: &[u8]) -> Vec<(String, String)> {
    parse_png_itxt_inner(data).unwrap_or_default()
}

fn parse_png_itxt_inner(data: &[u8]) -> Option<Vec<(String, String)>> {
    // 構造: keyword\0 compression_flag(1) compression_method(1)
    //       language_tag\0 translated_keyword\0 text(UTF-8)
    let kw_end = data.iter().position(|&b| b == 0)?;
    let keyword = std::str::from_utf8(&data[..kw_end]).ok()?.trim();

    if data.len() < kw_end + 5 {
        return Some(vec![]);
    }
    // compression_flag == 0: 非圧縮のみ対応
    if data[kw_end + 1] != 0 {
        return Some(vec![]);
    }

    // language_tag\0 と translated_keyword\0 をスキップ
    let mut pos = kw_end + 3;
    // language tag
    while pos < data.len() && data[pos] != 0 {
        pos += 1;
    }
    pos += 1;
    // translated keyword
    while pos < data.len() && data[pos] != 0 {
        pos += 1;
    }
    pos += 1;

    if pos > data.len() {
        return Some(vec![]);
    }
    let text = std::str::from_utf8(&data[pos..]).ok()?.trim().to_string();
    if text.is_empty() {
        return Some(vec![]);
    }

    // キーワードを PDF キーにマッピング
    let pdf_key = match keyword {
        "Title" => "Title",
        "Author" => "Author",
        "Subject" => "Subject",
        "Keywords" => "Keywords",
        "Software" => "Creator",
        "Creation Time" => "CreationDate",
        "Modification Time" => "ModDate",
        _ => return Some(vec![]),
    };
    Some(vec![(pdf_key.to_string(), text)])
}

/// tEXt チャンク（Latin-1 キー + テキスト）
fn parse_png_text(data: &[u8]) -> Vec<(String, String)> {
    parse_png_text_inner(data).unwrap_or_default()
}

fn parse_png_text_inner(data: &[u8]) -> Option<Vec<(String, String)>> {
    let sep = data.iter().position(|&b| b == 0)?;
    let keyword = std::str::from_utf8(&data[..sep]).ok()?.trim();
    let text = std::str::from_utf8(&data[sep + 1..])
        .ok()?
        .trim()
        .to_string();
    if text.is_empty() {
        return Some(vec![]);
    }

    let pdf_key = match keyword {
        "Title" => "Title",
        "Author" => "Author",
        "Subject" => "Subject",
        "Keywords" => "Keywords",
        "Software" => "Creator",
        _ => return Some(vec![]),
    };
    Some(vec![(pdf_key.to_string(), text)])
}

// ── ユーティリティ ────────────────────────────────────────────────────────

/// 重複キーを除去（後の値を優先）
fn dedup_metadata(pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut seen: Vec<String> = Vec::new();
    let mut result: Vec<(String, String)> = Vec::new();
    // 後ろから処理して先頭に詰める（後の値を優先）
    for (k, v) in pairs.into_iter().rev() {
        if !seen.contains(&k) {
            seen.push(k.clone());
            result.push((k, v));
        }
    }
    result.reverse();
    result
}

// pipe ヘルパー（Rust 1.76+以前の互換）
trait Pipe: Sized {
    fn pipe<F, R>(self, f: F) -> R
    where
        F: FnOnce(Self) -> R,
    {
        f(self)
    }
}
impl<T> Pipe for T {}

/// 出力 PDF 内の JPEG 画像を可逆最適化する後処理 (feature "jpeg-optimize" が無ければ何もしない)。
/// 失敗しても出力自体は有効なので、ログだけ出して続行する。
pub(crate) fn optimize_output_pdf_jpegs(path: &str) {
    #[cfg(feature = "jpeg-optimize")]
    if let Err(e) = crate::jpeg_optimize::optimize_pdf_images(path) {
        eprintln!("[jpeg] skipped optimizing images in output PDF: {e}");
    }
    #[cfg(not(feature = "jpeg-optimize"))]
    let _ = path;
}

/// hayro に未対応の出力 (SVG など) を MuPDF で処理するとき、エンジンが hayro / auto なら
/// その旨を stderr と GUI (engine-fallback) へ通知する。mupdf 指定は明示的な選択なので通知しない。
/// `page` は 0 始まり。GUI 側が (ファイル, op, 理由) で 1 件にまとめるので、1 ページずつ
/// 呼ばれる処理 (面付け解除のセル出力など) でも通知は 1 件になる。
pub(crate) fn report_mupdf_only(
    op: &'static str,
    file: Option<&str>,
    page: Option<i32>,
    what: &str,
) {
    if Engine::resolve_default() != Engine::MuPdf {
        crate::engine_notice::report_fallback(op, file, page, &format!("{what} is MuPDF-only"));
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;

    #[test]
    fn engine_parse_and_default_override() {
        assert_eq!(Engine::parse(" Auto "), Some(Engine::Auto));
        assert_eq!(Engine::parse("HAYRO"), Some(Engine::Hayro));
        assert_eq!(Engine::parse("mupdf"), Some(Engine::MuPdf));
        assert_eq!(Engine::parse("x"), None);

        // プロセス全体の既定は他テストと競合しうるため、このテスト内で完結させる
        assert!(set_default_engine("bogus").is_err());
        set_default_engine("hayro").unwrap();
        assert_eq!(default_engine_name(), "hayro");
        // リクエストの指定が最優先
        let mut req = RenderRequest {
            path: String::new(),
            page_index: 0,
            dpi: 72,
            format: None,
            quality: None,
            output: None,
            layout_w: None,
            layout_h: None,
            layout_em: None,
            supersample_max: None,
            engine: Some("mupdf".into()),
            preview: None,
        };
        assert_eq!(Engine::resolve(&req), Engine::MuPdf);
        req.engine = None;
        assert_eq!(Engine::resolve(&req), Engine::Hayro);
        set_default_engine("default").unwrap();
    }
}
