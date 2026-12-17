// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/stext.rs
//
// MuPDF stext (structured text) を使ったテキスト抽出・検索・リンク取得。
// ViewerPage のテキスト選択・検索機能のバックエンド。

use crate::error::{CoreError, Result};
extern crate mupdf_sys;
use serde::{Deserialize, Serialize};

// ── リクエスト/レスポンス型 ───────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct PageTextRequest {
    pub path: String,
    /// 0始まりページ番号
    pub page: i32,
    /// スケール係数（レンダリング DPI / 72.0）。座標をピクセル単位に変換するために使用
    #[serde(default = "default_scale")]
    pub scale: f32,
}

fn default_scale() -> f32 {
    1.0
}

#[derive(Debug, Serialize)]
pub struct PageTextResponse {
    pub ok: bool,
    pub page: i32,
    pub width_pt: f32,
    pub height_pt: f32,
    pub blocks: Vec<TextBlock>,
}

#[derive(Debug, Serialize)]
pub struct TextBlock {
    pub r#type: String, // "text" | "image"
    pub bbox: BBox,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<TextLine>,
}

#[derive(Debug, Serialize)]
pub struct TextLine {
    pub bbox: BBox,
    pub wmode: u8, // 0=水平, 1=垂直
    pub chars: Vec<TextChar>,
}

#[derive(Debug, Serialize)]
pub struct TextChar {
    pub c: String,        // Unicode 文字
    pub quad: [f32; 8],   // [ul.x, ul.y, ur.x, ur.y, ll.x, ll.y, lr.x, lr.y]
    pub size: f32,        // フォントサイズ (pt)
    pub origin: [f32; 2], // [x, y]
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct BBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

// ── 検索リクエスト/レスポンス ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct SearchRequest {
    pub path: String,
    pub page: i32,
    pub needle: String,
    #[serde(default = "default_scale")]
    pub scale: f32,
}

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub ok: bool,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub page: i32,
    pub quad: [f32; 8], // [ul.x, ul.y, ur.x, ur.y, ll.x, ll.y, lr.x, lr.y]
}

// ── リンクリクエスト/レスポンス ────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct PageLinksRequest {
    pub path: String,
    pub page: i32,
    #[serde(default = "default_scale")]
    pub scale: f32,
}

#[derive(Debug, Serialize)]
pub struct PageLinksResponse {
    pub ok: bool,
    pub links: Vec<PageLink>,
}

#[derive(Debug, Serialize)]
pub struct PageLink {
    pub bbox: BBox,
    pub uri: String,
    /// 内部リンクの場合の 0始まりページ番号
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dest_page: Option<i32>,
}

// ── 実装 ──────────────────────────────────────────────────────────────────────

/// ページの構造化テキストを取得する
///
/// stext の座標は PDF ポイント単位。scale を掛けてピクセル単位に変換する。
pub fn get_page_text(req: &PageTextRequest) -> Result<PageTextResponse> {
    use mupdf::{Document, TextPageFlags};

    let doc = Document::open(&req.path).map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let page = doc
        .load_page(req.page)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let bounds = page.bounds().map_err(|e| CoreError::MuPdf(e.to_string()))?;

    // PRESERVE_WHITESPACE: スペースを保持
    // ACCURATE_BBOXES: より正確な文字バウンディングボックス
    let flags = TextPageFlags::PRESERVE_WHITESPACE | TextPageFlags::ACCURATE_BBOXES;
    let text_page = page
        .to_text_page(flags)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let s = req.scale;
    let mut blocks = Vec::new();

    for block in text_page.blocks() {
        use mupdf::text_page::TextBlockType;
        let block_bbox = block.bounds();
        let bbox = BBox {
            x0: block_bbox.x0 * s,
            y0: block_bbox.y0 * s,
            x1: block_bbox.x1 * s,
            y1: block_bbox.y1 * s,
        };

        match block.r#type() {
            TextBlockType::Text => {
                let mut lines = Vec::new();
                for line in block.lines() {
                    let lb = line.bounds();
                    let wmode = line.wmode() as u8;
                    let mut chars = Vec::new();
                    for ch in line.chars() {
                        if let Some(c) = ch.char() {
                            let q = ch.quad();
                            let o = ch.origin();
                            chars.push(TextChar {
                                c: c.to_string(),
                                quad: [
                                    q.ul.x * s,
                                    q.ul.y * s,
                                    q.ur.x * s,
                                    q.ur.y * s,
                                    q.ll.x * s,
                                    q.ll.y * s,
                                    q.lr.x * s,
                                    q.lr.y * s,
                                ],
                                size: ch.size() * s,
                                origin: [o.x * s, o.y * s],
                            });
                        }
                    }
                    if !chars.is_empty() {
                        lines.push(TextLine {
                            bbox: BBox {
                                x0: lb.x0 * s,
                                y0: lb.y0 * s,
                                x1: lb.x1 * s,
                                y1: lb.y1 * s,
                            },
                            wmode,
                            chars,
                        });
                    }
                }
                blocks.push(TextBlock {
                    r#type: "text".into(),
                    bbox,
                    lines,
                });
            }
            TextBlockType::Image => {
                blocks.push(TextBlock {
                    r#type: "image".into(),
                    bbox,
                    lines: vec![],
                });
            }
            _ => {}
        }
    }

    Ok(PageTextResponse {
        ok: true,
        page: req.page,
        width_pt: (bounds.x1 - bounds.x0) * s,
        height_pt: (bounds.y1 - bounds.y0) * s,
        blocks,
    })
}

/// ページ内を検索してヒット座標を返す
pub fn search_page(req: &SearchRequest) -> Result<SearchResponse> {
    use mupdf::{Document, TextPageFlags};

    let doc = Document::open(&req.path).map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let page = doc
        .load_page(req.page)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let text_page = page
        .to_text_page(TextPageFlags::empty())
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let quads = text_page
        .search(&req.needle)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let s = req.scale;
    let hits = quads
        .iter()
        .map(|q| SearchHit {
            page: req.page,
            quad: [
                q.ul.x * s,
                q.ul.y * s,
                q.ur.x * s,
                q.ur.y * s,
                q.ll.x * s,
                q.ll.y * s,
                q.lr.x * s,
                q.lr.y * s,
            ],
        })
        .collect();

    Ok(SearchResponse { ok: true, hits })
}

/// ページのリンク一覧を取得する
pub fn get_page_links(req: &PageLinksRequest) -> Result<PageLinksResponse> {
    use mupdf::Document;

    let doc = Document::open(&req.path).map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let page = doc
        .load_page(req.page)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let link_iter = page.links().map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let s = req.scale;
    let mut links = Vec::new();

    for link in link_iter {
        let b = link.bounds;
        let dest_page = link.dest.map(|d| d.loc.page_number as i32);
        links.push(PageLink {
            bbox: BBox {
                x0: b.x0 * s,
                y0: b.y0 * s,
                x1: b.x1 * s,
                y1: b.y1 * s,
            },
            uri: link.uri,
            dest_page,
        });
    }

    Ok(PageLinksResponse { ok: true, links })
}

// ── 隠しテキスト検出 ─────────────────────────────────────────────────────────

/// 透明テキスト検出の1文字分の結果
#[derive(Debug, Serialize)]
pub struct TransparentChar {
    /// Unicode 文字
    pub char: String,
    /// アルファ値 0-255（0=完全透明）
    pub alpha: u8,
    /// RGB 色 [R, G, B] 各 0-255
    pub color_rgb: [u8; 3],
    /// fz_stext_char.flags (FZ_STEXT_FILLED=16, FZ_STEXT_STROKED=32)
    /// flags=0 → Tr=3/7 invisible, flags=16 → 通常描画でalpha=0
    pub flags: i32,
    /// 検出理由:
    ///   "invisible_mode" → Tr=3 (完全不可視、描画なし)
    ///   "clip_only_mode" → Tr=7 (クリップパスのみ、塗りなし)
    ///   "transparent"    → ExtGState fill alpha=0 による透明
    pub reason: String,
    /// 文字の原点座標 [x, y] pt 単位
    pub origin: [f32; 2],
    /// 文字の四隅座標 [ul.x,ul.y, ur.x,ur.y, ll.x,ll.y, lr.x,lr.y]
    pub quad: [f32; 8],
    /// フォントサイズ pt
    pub size: f32,
    /// Type3 フォント（無害化困難）
    #[serde(default)]
    pub is_type3: bool,
    #[serde(default)]
    pub xobj_xref: i32,
    /// xobj_xref が指す XObject 自身の content stream 内で、この文字に
    /// 対応する Tj/TJ コマンドが何番目(0起点)に出現するかの通し番号。
    /// -1(既定)=未確定。sanitize_hidden_text にそのまま渡すことで、
    /// 座標・サイズが偶然近いだけの別出現との取り違いを防げる。
    #[serde(default = "default_minus_one")]
    pub xobj_tj_seq: i32,
    #[serde(default)]
    pub internal_origin: [f32; 2],
}

#[derive(Debug, Serialize)]
pub struct DetectTransparentResponse {
    pub ok: bool,
    pub page: i32,
    pub hits: Vec<TransparentChar>,
}

#[derive(Debug, Deserialize)]
pub struct DetectTransparentRequest {
    pub path: String,
    /// 0始まりページ番号
    pub page: i32,
    /// この値以下の alpha を透明と見なす（0-255）。デフォルト 0 = 完全透明のみ。
    #[serde(default)]
    pub alpha_threshold: Option<u8>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
}

/// ページ内の透明テキストを検出する
pub fn detect_transparent_text(
    req: &DetectTransparentRequest,
) -> Result<DetectTransparentResponse> {
    crate::hidden_scan_lopdf::detect_transparent(&req.path, req.page, req.alpha_threshold.unwrap_or(0))
        .map_err(|e| CoreError::Unsupported(format!("hidden-transparent: {e}")))
}

// ── ③ 見えにくい色検出 ───────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct LowContrastChar {
    /// Unicode 文字
    pub char: String,
    /// 文字色 [R, G, B] 各 0-255
    pub color_rgb: [u8; 3],
    /// 背景色 [R, G, B] 各 0-255
    pub bg_color_rgb: [u8; 3],
    /// WCAG コントラスト比 (1.0=同色, 21.0=白黒)
    pub contrast: f32,
    /// 知覚色差 ΔE76 (0=同色, 大きいほど見える)。第2レイヤー/確信度表示用
    #[serde(default)]
    pub delta_e: f32,
    /// "low_contrast" | "sanitized" | "whitespace_only"
    pub reason: String,
    /// 文字の原点座標 [x, y] pt
    pub origin: [f32; 2],
    /// 四隅座標
    pub quad: [f32; 8],
    /// フォントサイズ pt
    pub size: f32,
    /// Type3 フォント（無害化困難）
    #[serde(default)]
    pub is_type3: bool,
    #[serde(default)]
    pub xobj_xref: i32,
    /// xobj_xref が指す XObject 自身の content stream 内での、この文字に
    /// 対応する Tj/TJ コマンドの通し番号(0起点)。-1(既定)=未確定。
    /// コントラスト判定は計算コストが高く無害化時の再現が非現実的な
    /// ため、座標近さ+identityのみに頼った場合の取り違いリスクが他
    /// カテゴリより高い。これを渡すことで座標的な近さに依存しない
    /// 一意な照合が可能になる。
    #[serde(default = "default_minus_one")]
    pub xobj_tj_seq: i32,
    #[serde(default)]
    pub internal_origin: [f32; 2],
}

#[derive(Debug, Serialize)]
pub struct DetectLowContrastResponse {
    pub ok: bool,
    pub page: i32,
    pub hits: Vec<LowContrastChar>,
}

#[derive(Debug, Deserialize)]
pub struct DetectLowContrastRequest {
    pub path: String,
    pub page: i32,
    /// コントラスト比の閾値 (1.0〜21.0)。デフォルト 1.5。
    #[serde(default)]
    pub contrast_threshold: Option<f32>,
    /// 外周リング(32点)のうち低コントラスト点が占める割合の閾値
    /// (0.0〜1.0)。デフォルト 0.75。小さいほど部分的な同化も拾いやすく
    /// なる(見逃し減/誤検出増のトレードオフ)、大きいほど全周が同化して
    /// いる場合のみ検出する(誤検出減/見逃し増)。
    #[serde(default)]
    pub ratio_threshold: Option<f32>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
}

pub fn detect_low_contrast_text(
    req: &DetectLowContrastRequest,
) -> Result<DetectLowContrastResponse> {
    crate::hidden_scan_lopdf::detect_low_contrast(&req.path, req.page, req.contrast_threshold)
        .map_err(|e| CoreError::Unsupported(format!("hidden-low-contrast: {e}")))
}

// ── ④ 極小フォント検出 ───────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct TinyChar {
    pub char: String,
    /// フォントサイズ pt
    pub size: f32,
    /// 文字色 [R, G, B] 各 0-255
    pub color_rgb: [u8; 3],
    /// "tiny_font" | "sanitized" | "whitespace_only"
    pub reason: String,
    pub origin: [f32; 2],
    pub quad: [f32; 8],
    /// Type3 フォント（無害化困難）
    #[serde(default)]
    pub is_type3: bool,
    #[serde(default)]
    pub xobj_xref: i32,
    /// xobj_xref が指す XObject 自身の content stream 内での、この文字に
    /// 対応する Tj/TJ コマンドの通し番号(0起点)。-1(既定)=未確定。
    #[serde(default = "default_minus_one")]
    pub xobj_tj_seq: i32,
    #[serde(default)]
    pub internal_origin: [f32; 2],
}

#[derive(Debug, Serialize)]
pub struct DetectTinyResponse {
    pub ok: bool,
    pub page: i32,
    pub hits: Vec<TinyChar>,
}

#[derive(Debug, Deserialize)]
pub struct DetectTinyRequest {
    pub path: String,
    pub page: i32,
    /// サイズ閾値 pt (デフォルト 2.0)。この値以下のフォントサイズを検出。
    #[serde(default)]
    pub size_threshold: Option<f32>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
}

pub fn detect_tiny_text(req: &DetectTinyRequest) -> Result<DetectTinyResponse> {
    crate::hidden_scan_lopdf::detect_tiny(&req.path, req.page, req.size_threshold.unwrap_or(0.0))
        .map_err(|e| CoreError::Unsupported(format!("hidden-tiny: {e}")))
}

// ── ⑤ 埋没テキスト検出 ───────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct BuriedChar {
    pub char: String,
    pub color_rgb: [u8; 3],
    pub size: f32,
    /// "buried" | "sanitized" | "whitespace_only"
    pub reason: String,
    pub origin: [f32; 2],
    pub quad: [f32; 8],
    /// Type3 フォント（無害化困難）
    #[serde(default)]
    pub is_type3: bool,
    /// 所属 XObject の xref (0=トップレベル)
    #[serde(default)]
    pub xobj_xref: i32,
    /// xobj_xref が指す XObject 自身の content stream 内で、この文字に
    /// 対応する Tj/TJ コマンドが何番目(0起点)に出現するかの通し番号。
    /// -1(既定)=未確定。検出時に一意に確定できた場合のみ設定される
    /// (複数xrefが候補になった等、一意に決められない場合は -1 のまま)。
    /// これを sanitize_hidden_text にそのまま渡すことで、無害化時に
    /// 座標・サイズが偶然近いだけの、検出されなかった別の出現(同一
    /// XObject内の袋文字の他レイヤー、編集残骸の可視コピー等)を、座標の
    /// 近さに頼らず構造的に取り違えないようにできる。
    #[serde(default = "default_minus_one")]
    pub xobj_tj_seq: i32,
    /// XObject 内部座標
    #[serde(default)]
    pub internal_origin: [f32; 2],
}

#[derive(Debug, Serialize)]
pub struct DetectBuriedResponse {
    pub ok: bool,
    pub page: i32,
    pub hits: Vec<BuriedChar>,
}

#[derive(Debug, Deserialize)]
pub struct DetectBuriedRequest {
    pub path: String,
    pub page: i32,
    /// 覆われ率の閾値 0.0〜1.0 (デフォルト 0.8)
    #[serde(default)]
    pub cover_ratio: Option<f32>,
    /// SMask/Mask付き画像カバーの平均アルファしきい値 0.0〜1.0 (デフォルト 0.5)。
    /// カバー領域(グリフと重なる部分)の平均アルファがこの値未満なら
    /// 「実質透明」とみなし、覆いから除外する。
    #[serde(default)]
    pub image_alpha_threshold: Option<f32>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
}

pub fn detect_buried_text(req: &DetectBuriedRequest) -> Result<DetectBuriedResponse> {
    crate::hidden_scan_lopdf::detect_buried(&req.path, req.page, req.cover_ratio)
        .map_err(|e| CoreError::Unsupported(format!("hidden-buried: {e}")))
}

// ── 隠しテキスト置き換え（試験的） ──────────────────────────────────────────

fn default_minus_one() -> i32 {
    -1
}

/// 置き換え対象の文字原点座標
#[derive(Debug, Deserialize)]
pub struct SanitizeOrigin {
    pub x: f32,
    pub y: f32,
    /// 0-indexed page number for per-page filtering
    #[serde(default = "default_minus_one")]
    pub page: i32,
    /// 所属 XObject の xref (0=ページトップレベル, 現状常に0)
    #[serde(default)]
    pub xobj_xref: i32,
    /// XObject 内部座標 (Tm座標)
    #[serde(default)]
    pub internal_x: f32,
    #[serde(default)]
    pub internal_y: f32,
    /// デバイス座標 (MuPDF Y下向き, XObject特定に使用)
    #[serde(default)]
    pub ox: f32,
    #[serde(default)]
    pub oy: f32,
    /// buried 検出フラグ (1=XObject書き換えが必要)
    #[serde(default)]
    pub is_buried: i32,
    /// 描画モード (取り違え防止): 1=不可視(Tr=3/7)として検出, 0=可視として検出,
    /// -1=不明(座標のみで照合, 従来動作)。同一座標に重なる別グリフの誤無害化を防ぐ。
    #[serde(default = "default_minus_one")]
    pub render_invisible: i32,
    /// 文字 identity (取り違え防止の本命): 検出グリフの Unicode コードポイント。
    /// -1=不明(従来動作: 座標のみで照合)。無害化時、対象 Tj が実際に描く文字を
    /// stext で照合し、座標が近いだけの隣接/重なりグリフを巻き込まないために使う。
    #[serde(default = "default_minus_one")]
    pub codepoint: i32,
    /// 検出グリフのサイズ pt (stext 空間, 0=不明)。codepoint と併せて identity 照合。
    #[serde(default)]
    pub size: f32,
    /// detect_transparent_text の reason=="transparent" (ExtGState ca=0) 由来かどうか。
    /// 1 の場合、無害化の書き換え時に「いま処理している出現の実際の ca」も
    /// alpha_threshold 以下であることを確認してからでないとマッチさせない。
    /// Canva書き出しPDF等で同一文字列が影(ca=0.4)/完全透明(ca=0)/本体(ca=1.0)の
    /// ように複数レイヤーで同一位置に重ねて描画される場合、座標+文字種+Trモード
    /// だけでは区別がつかず、検出された1レイヤー(ca=0)以外の可視レイヤーまで
    /// 巻き添えで消去してしまうのを防ぐ。0(既定): low_contrast/tiny/buried や
    /// invisible_mode/clip_only_mode など、ca を見る必要がない/見てはいけない対象。
    /// 0 or 1 (他の取り違え防止フラグ render_invisible/is_buried と同じ数値慣習)。
    #[serde(default)]
    pub alpha_gate: i32,
    /// Type3(装飾輪郭フォント等)かどうかによる取り違え防止。
    /// 1=Type3フォントのグリフとして検出、0=Type3以外として検出、
    /// -1(既定)=フォント種別では絞り込まない(従来動作)。
    /// Canva書き出しPDF等で「装飾用Type3輪郭フォント」と「実際の本文
    /// フォント」が同一座標に重ねて描画されるケースがあり、低コントラスト
    /// 等の検出がType3側のみを拾った場合でも、座標+文字種+Trモードだけ
    /// では両者を区別できず本文フォント側まで巻き添えで消してしまうのを防ぐ。
    #[serde(default = "default_minus_one")]
    pub font_class: i32,
    /// 所属 XObject 自身の content stream 内での、このターゲットに対応する
    /// Tj/TJ コマンドの通し番号(0起点)。-1(既定)=未確定。detect_buried_text
    /// の BuriedChar.xobj_tj_seq をそのまま渡すことを想定。値が確定して
    /// いる場合、無害化時は座標・サイズがどれだけ近い別候補があっても、
    /// この番号が完全一致するTj/TJコマンドだけを対象にする。
    #[serde(default = "default_minus_one")]
    pub xobj_tj_seq: i32,
}

#[derive(Debug, Serialize)]
pub struct SanitizeResponse {
    pub ok: bool,
    /// 実際に置き換えた文字数（0 の場合は対象が見つからなかった）
    pub replaced: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

// ── Type3 フォント無害化 ─────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct SanitizeType3Response {
    pub ok: bool,
    /// 削除した BT ブロック数
    pub removed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SanitizeType3Request {
    pub input: String,
    pub output: String,
}

pub fn sanitize_type3_text(req: &SanitizeType3Request) -> Result<SanitizeType3Response> {
    let removed = crate::type3_sanitize::sanitize_type3_blocks(&req.input, &req.output)
        .map_err(CoreError::MuPdf)?;

    // メタデータを引き継ぐ
    let metadata = crate::compress::collect_metadata(&req.input);
    if !metadata.is_empty() {
        crate::compress::copy_metadata_after_write(&req.output, &metadata);
    }

    Ok(SanitizeType3Response {
        ok: true,
        removed,
        warning: if removed == 0 {
            Some("Type3 フォントを使う BT ブロックが見つかりませんでした。".into())
        } else {
            None
        },
    })
}

#[derive(Debug, Deserialize)]
pub struct SanitizeRequest {
    pub input: String,
    pub output: String,
    /// 置き換え対象の origin 座標リスト（detect_* の hits から収集）
    pub targets: Vec<SanitizeOrigin>,
    /// 座標照合の許容距離 pt (省略時 1.0)
    #[serde(default)]
    pub tolerance: Option<f32>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
    /// 0-255: ca 照合のしきい値。detect_transparent_text に渡した alpha_threshold と
    /// 同じ値を指定すること。省略/null 時 13 (detect側の既定値と合わせる)。
    #[serde(default)]
    pub alpha_threshold: Option<i32>,
}

/// 隠しテキストの文字コードをスペースに置き換える（試験的）。
///
/// ⚠ この機能は試験的です。全ての隠しテキスト手法を網羅できる保証はなく、
///   本機能の使用による損害について開発者は責任を負いません。
pub fn sanitize_hidden_text(req: &SanitizeRequest) -> Result<SanitizeResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);
    if req.targets.is_empty() {
        return Ok(SanitizeResponse {
            ok: true,
            replaced: 0,
            warning: Some("no targets specified".into()),
        });
    }

    crate::hidden_scan_lopdf::sanitize(req)
        .map_err(|e| CoreError::Unsupported(format!("hidden-sanitize: {e}")))
}

// ── 特殊制御文字検出 ─────────────────────────────────────────────────────────

/// 制御文字検出の1文字分の結果
#[derive(Debug, Serialize)]
pub struct ControlChar {
    /// コードポイント表記 (例: "U+200B")
    pub char: String,
    /// コードポイント十進数
    pub codepoint: u32,
    /// 分類: "zero_width" | "bidi_control" | "line_separator" | "bom_zwnbsp" | "tag_char"
    pub category: String,
    /// "control_char" | "sanitized"
    pub reason: String,
    pub origin: [f32; 2],
    pub quad: [f32; 8],
    pub size: f32,
    /// 所属 XObject の xref (0=トップレベル)
    #[serde(default)]
    pub xobj_xref: i32,
    /// XObject 内部座標 (Tm座標)
    #[serde(default)]
    pub internal_origin: [f32; 2],
}

#[derive(Debug, Serialize)]
pub struct DetectControlCharsResponse {
    pub ok: bool,
    pub page: i32,
    pub hits: Vec<ControlChar>,
}

#[derive(Debug, Deserialize)]
pub struct DetectControlCharsRequest {
    pub path: String,
    pub page: i32,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
}

pub fn detect_control_chars(req: &DetectControlCharsRequest) -> Result<DetectControlCharsResponse> {
    crate::hidden_scan_lopdf::detect_control_chars(&req.path, req.page)
        .map_err(|e| CoreError::Unsupported(format!("hidden-control: {e}")))
}

// ── N-up / 製本 面付けレンダリング ──────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct RenderImpositionRequest {
    pub path: String,
    /// cols * rows 個の配置ページ番号 (1始まり、0=空白セル)
    pub page_nums: Vec<i32>,
    pub cols: i32,
    pub rows: i32,
    pub dpi: f32,
    /// "jpeg" | "png"
    #[serde(default)]
    pub format: Option<String>,
    /// JPEG品質 1-100
    #[serde(default)]
    pub quality: Option<i32>,
    /// セル間ギャップ px（出力解像度基準）
    #[serde(default)]
    pub gap_px: Option<i32>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。1以下/省略=無効
    /// (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化される。
    #[serde(default)]
    pub supersample_max: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct RenderImpositionResponse {
    pub ok: bool,
    /// base64エンコードされた画像データ
    pub image_b64: String,
    pub format: String,
}

/// N-up / 製本 面付けレンダリング。
/// 複数ページを1枚のpixmapに直接レンダリングして返す。
/// JPEG/PNG圧縮は1回のみ → 画質劣化最小。
pub fn render_imposition(req: &RenderImpositionRequest) -> Result<RenderImpositionResponse> {

    let png = req.format.as_deref() == Some("png");
    let bytes = crate::render_hayro::render_sheet_encoded(
        &req.path,
        &req.page_nums,
        req.cols,
        req.rows,
        req.dpi,
        req.gap_px.unwrap_or(0),
        png,
        req.quality.unwrap_or(85).clamp(1, 100) as u8,
        req.supersample_max.unwrap_or(1),
    )
    .map_err(|e| CoreError::Internal(format!("hayro imposition: {e}")))?;
    // 画像ファイルとして保存される JPEG は、jpegtran 方式で可逆最適化する
    let bytes = if png {
        bytes
    } else {
        crate::jpeg_optimize::optimize_or_keep(bytes)
    };
    use base64::Engine as _;
    Ok(RenderImpositionResponse {
        ok: true,
        image_b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
        format: req.format.clone().unwrap_or_else(|| "jpeg".into()),
    })
}

// ── 面付け画像PDF出力 ────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct RasterizeImpositionRequest {
    pub input: String,
    pub output: String,
    /// 全シートのページ番号を連結した配列 (1始まり、0=空白)。
    /// 長さ = n_sheets * (cols*rows)。
    pub sheet_pages: Vec<i32>,
    pub n_sheets: i32,
    pub cols: i32,
    pub rows: i32,
    pub dpi: f32,
    #[serde(default)]
    pub quality: Option<i32>,
    /// true=PNG埋め込み（可逆）, false/省略=JPEG埋め込み
    #[serde(default)]
    pub use_png: Option<bool>,
    #[serde(default)]
    pub gap_px: Option<i32>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。1以下/省略=無効
    /// (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化される。
    #[serde(default)]
    pub supersample_max: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct RasterizeImpositionResponse {
    pub ok: bool,
    pub output_bytes: u64,
}

/// 面付け画像PDFを出力する。
/// 各シート（cols*rows ページ）を1枚に合成し、1つのPDFページとして埋め込む。
/// 例: A4×4ページを booklet 面付けして A3×2ページの見開き製本PDFを作る。
pub fn rasterize_imposition(
    req: &RasterizeImpositionRequest,
) -> Result<RasterizeImpositionResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);

    let cells_per_sheet = (req.cols * req.rows).max(1);
    let expected = (req.n_sheets * cells_per_sheet) as usize;
    if req.sheet_pages.len() != expected {
        return Err(CoreError::InvalidArg(format!(
            "sheet_pages length {} != n_sheets*cells_per_sheet {}",
            req.sheet_pages.len(),
            expected
        )));
    }

    // 出力先ディレクトリを作成
    if let Some(parent) = std::path::Path::new(&req.output).parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    crate::render_hayro::rasterize_imposition_pdf(
        &req.input,
        &req.output,
        &req.sheet_pages,
        cells_per_sheet as usize,
        req.cols,
        req.rows,
        req.dpi,
        req.gap_px.unwrap_or(0),
        req.use_png.unwrap_or(false),
        req.quality.unwrap_or(85).clamp(1, 100) as u8,
        req.supersample_max.unwrap_or(1),
    )
    .map_err(|e| CoreError::Internal(format!("hayro rasterize_imposition: {e}")))?;
    let metadata = crate::compress::collect_metadata(&req.input);
    if !metadata.is_empty() {
        crate::compress::copy_metadata_after_write(&req.output, &metadata);
    }
    let ob = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(RasterizeImpositionResponse {
        ok: true,
        output_bytes: ob,
    })
}

// ── 面付け解除（split / de-imposition）────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct SplitImpositionPdfRequest {
    pub input: String,
    pub output: String,
    /// 出力順に並んだセル指定。各要素は [page(1始まり), row(0始まり), col(0始まり)]。
    pub cells: Vec<[i32; 3]>,
    pub cols: i32,
    pub rows: i32,
    pub dpi: f32,
    #[serde(default)]
    pub quality: Option<i32>,
    #[serde(default)]
    pub use_png: Option<bool>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。1以下/省略=無効 (hayro のときだけ有効)。
    #[serde(default)]
    pub supersample_max: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct SplitImpositionPdfResponse {
    pub ok: bool,
    pub output_bytes: u64,
}

/// 面付け解除して画像PDFを出力する。
/// 各セルを1ページ（A4相当）として、cells で指定された順に並べた画像PDFを作る。
/// 例: A3×2(booklet)を A4×4(読み順)に戻す。
pub fn split_imposition_pdf(req: &SplitImpositionPdfRequest) -> Result<SplitImpositionPdfResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);

    if let Some(parent) = std::path::Path::new(&req.output).parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    crate::render_hayro::split_cells_pdf(
        &req.input,
        &req.output,
        &req.cells,
        req.cols,
        req.rows,
        req.dpi,
        req.use_png.unwrap_or(false),
        req.quality.unwrap_or(85).clamp(1, 100) as u8,
        req.supersample_max.unwrap_or(1),
    )
    .map_err(|e| CoreError::Internal(format!("hayro split_imposition: {e}")))?;
    let metadata = crate::compress::collect_metadata(&req.input);
    if !metadata.is_empty() {
        crate::compress::copy_metadata_after_write(&req.output, &metadata);
    }
    let ob = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(SplitImpositionPdfResponse {
        ok: true,
        output_bytes: ob,
    })
}

#[derive(Debug, Deserialize)]
pub struct ComposeImpositionPdfKeepTextRequest {
    pub input: String,
    pub output: String,
    /// 背景ラスタの解像度dpi。省略時150。
    #[serde(default)]
    pub dpi: Option<f32>,
    /// JPEG品質1-100。省略時85。use_png時は無視。
    #[serde(default)]
    pub quality: Option<i32>,
    #[serde(default)]
    pub use_png: Option<bool>,
    /// 出力シートサイズ(pt)。
    pub target_w: f32,
    pub target_h: f32,
    pub cols: i32,
    pub rows: i32,
    /// 出力順のセル配列。n_sheets*(cols*rows) 個（1始まりページ番号, 0=空白セル）。
    pub sheet_pages: Vec<i32>,
    pub n_sheets: i32,
    #[serde(default)]
    pub gutter: Option<f32>,
    #[serde(default)]
    pub margin: Option<f32>,
    /// 1/true: 向き自動。セルごとに収まりの良い向きへ +90° 回転を許可する。
    #[serde(default)]
    pub auto_orient: Option<bool>,
    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。1以下/省略=無効
    /// (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化される。
    #[serde(default)]
    pub supersample_max: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct ComposeImpositionPdfKeepTextResponse {
    pub ok: bool,
    pub output_bytes: u64,
}

/// kozou_compose_imposition_pdf のキープテキスト版。
/// 非テキスト要素はシート単位で1枚の背景ラスタに焼き込み、テキストは
/// 「テキストのみ」のForm XObjectとして保持する。
pub fn compose_imposition_pdf_keep_text(
    req: &ComposeImpositionPdfKeepTextRequest,
) -> Result<ComposeImpositionPdfKeepTextResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);

    let per = (req.cols * req.rows).max(1);
    let expected = (req.n_sheets * per) as usize;
    if req.sheet_pages.len() != expected {
        return Err(CoreError::InvalidArg(format!(
            "sheet_pages length {} != n_sheets*(cols*rows) {}",
            req.sheet_pages.len(),
            expected
        )));
    }
    // target_w/target_h <= 0: C側(kozou_compose_imposition_pdf_keep_text)の
    // 自動サイズ算出モードを使う合図。ここでは負数だけを拒否する
    // (0はkozou_rasterize_imposition等と同じ「画像出力側」の使い方に
    // 合わせた既定値のため許可する)。
    if req.target_w < 0.0 || req.target_h < 0.0 {
        return Err(CoreError::InvalidArg("invalid target page size".into()));
    }

    if let Some(parent) = std::path::Path::new(&req.output).parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    crate::compress::compose_imposition_keep_text_hayro(req)
        .map_err(|e| CoreError::Internal(format!("hayro keep-text imposition: {e}")))?;
    let ob = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(ComposeImpositionPdfKeepTextResponse {
        ok: true,
        output_bytes: ob,
    })
}

#[derive(Debug, Deserialize)]
pub struct ComposeImpositionPdfRequest {
    pub input: String,
    pub output: String,
    /// 出力シートサイズ(pt)。
    pub target_w: f32,
    pub target_h: f32,
    pub cols: i32,
    pub rows: i32,
    /// 出力順のセル配列。n_sheets*(cols*rows) 個（1始まりページ番号, 0=空白セル）。
    pub sheet_pages: Vec<i32>,
    pub n_sheets: i32,
    #[serde(default)]
    pub gutter: Option<f32>,
    #[serde(default)]
    pub margin: Option<f32>,
    /// 1/true: 向き自動。セルごとに収まりの良い向きへ +90° 回転を許可する。
    #[serde(default)]
    pub auto_orient: Option<bool>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
}

#[derive(Debug, Serialize)]
pub struct ComposeImpositionPdfResponse {
    pub ok: bool,
    pub output_bytes: u64,
}

/// ベクター保持の面付け結合（n-up / 見開き製本 / ページサイズ変更）。
/// 各元ページを出力ページ上に再生するためテキスト/ベクターが保持される。
pub fn compose_imposition_pdf(
    req: &ComposeImpositionPdfRequest,
) -> Result<ComposeImpositionPdfResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);

    let per = (req.cols * req.rows).max(1);
    let expected = (req.n_sheets * per) as usize;
    if req.sheet_pages.len() != expected {
        return Err(CoreError::InvalidArg(format!(
            "sheet_pages length {} != n_sheets*(cols*rows) {}",
            req.sheet_pages.len(),
            expected
        )));
    }
    if req.target_w <= 1.0 || req.target_h <= 1.0 {
        return Err(CoreError::InvalidArg("invalid target page size".into()));
    }

    if let Some(parent) = std::path::Path::new(&req.output).parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    crate::imposition::compose_with_lopdf(req)?;
    let ob = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(ComposeImpositionPdfResponse {
        ok: true,
        output_bytes: ob,
    })
}

#[derive(Debug, Deserialize)]
pub struct SplitCellRenderRequest {
    pub input: String,
    pub page: i32, // 1始まり
    pub cols: i32,
    pub rows: i32,
    pub cell_row: i32,
    pub cell_col: i32,
    pub dpi: f32,
    /// "jpeg" | "png" | "svg"
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub quality: Option<i32>,
    #[serde(default)]
    pub layout_w: Option<f32>,
    #[serde(default)]
    pub layout_h: Option<f32>,
    #[serde(default)]
    pub layout_em: Option<f32>,
    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。1以下/省略=無効 (hayro のときだけ有効)。
    #[serde(default)]
    pub supersample_max: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct SplitCellRenderResponse {
    pub ok: bool,
    /// base64エンコードされた画像データ（JPEG/PNG）または SVG テキストのbase64
    pub data_b64: String,
    pub format: String,
}

/// 面付け解除した1セルを画像（JPEG/PNG/SVG）としてレンダリングし base64 で返す。
/// 個別画像ファイル出力用。呼び出し側が出力順にループして保存する。
pub fn split_cell_render(req: &SplitCellRenderRequest) -> Result<SplitCellRenderResponse> {

    let fmt_str = req.format.as_deref().unwrap_or("jpeg");
    let fmt_int: i32 = match fmt_str {
        "png" => 1,
        "svg" => 2,
        _ => 0,
    };
    let quality = req.quality.unwrap_or(85);

    let result = if fmt_int == 2 {
        crate::render_hayro::render_split_cell_svg(
            &req.input,
            req.page,
            req.cols,
            req.rows,
            req.cell_row,
            req.cell_col,
        )
        .map(|svg| {
            let metadata = crate::compress::collect_metadata(&req.input);
            if metadata.is_empty() {
                svg.into_bytes()
            } else {
                crate::render::embed_metadata_svg(svg, &metadata).into_bytes()
            }
        })
    } else {
        crate::render_hayro::render_split_cell_encoded(
            &req.input,
            req.page,
            req.cols,
            req.rows,
            req.cell_row,
            req.cell_col,
            req.dpi,
            fmt_int == 1,
            quality.clamp(1, 100) as u8,
            req.supersample_max.unwrap_or(1),
        )
    };
    let bytes = result.map_err(|e| CoreError::Internal(format!("hayro split_cell: {e}")))?;
    use base64::Engine as _;
    Ok(SplitCellRenderResponse {
        ok: true,
        data_b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
        format: fmt_str.to_string(),
    })
}
