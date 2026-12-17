// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/trim.rs
// CropBox によるトリミング

use crate::error::{CoreError, Result};
use serde::Deserializer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Margins {
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
    pub top: f32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PageSelection {
    All,
    Even,
    Odd,
    Range { pages: Vec<i32> },
    None,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TrimRequest {
    pub input: String,
    pub output: String,
    pub margins: Margins,
    /// 余白の単位: "mm" (デフォルト) | "pt" | "cm" | "in"
    #[serde(default = "default_unit")]
    pub unit: String,
    /// どのページにトリミングを適用する対象ページ (None=全ページ)
    #[serde(deserialize_with = "deserialize_pages")]
    pub pages: Option<PageSelection>,
    /// 除外するページを指定 (1始まり, None=対象全ページ適用)
    #[serde(deserialize_with = "deserialize_pages")]
    pub exclude: Option<PageSelection>,
    /// 出力に残すページを指定 (1始まり, None=全ページ保持)
    #[serde(deserialize_with = "deserialize_pages")]
    pub extract: Option<PageSelection>,
    /// CropBox 外の XObject を削除してファイルサイズを削減する（試験的）
    #[serde(default)]
    pub crop_cleanup: bool,
}

fn default_unit() -> String {
    "mm".to_string()
}

fn deserialize_pages<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<PageSelection>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Value::deserialize(deserializer)?;

    match v {
        Value::Null => Ok(Some(PageSelection::All)),
        Value::String(s) => {
            let s = s.trim().to_lowercase();
            if s.is_empty() || s.is_empty() || s.to_lowercase() == "none" {
                Ok(Some(PageSelection::None))
            } else if s.to_lowercase() == "all" {
                Ok(Some(PageSelection::All))
            } else if s.to_lowercase() == "even" {
                Ok(Some(PageSelection::Even))
            } else if s.to_lowercase() == "odd" {
                Ok(Some(PageSelection::Odd))
            } else {
                // "1,3,5-10" のような文字列を Range に変換
                let mut pages = Vec::new();
                for part in s.split(',') {
                    let part = part.trim();
                    if let Some((a, b)) = part.split_once('-') {
                        let start: i32 = a.trim().parse().map_err(serde::de::Error::custom)?;
                        let end: i32 = b.trim().parse().map_err(serde::de::Error::custom)?;
                        for p in start..=end {
                            pages.push(p);
                        }
                    } else {
                        let p: i32 = part.parse().map_err(serde::de::Error::custom)?;
                        pages.push(p);
                    }
                }
                Ok(Some(PageSelection::Range { pages }))
            }
        }
        Value::Object(obj) => {
            // すでに enum形式の場合（{ "type": "Ranges", "ranges": [[1,3]] }）
            if let Some(ty) = obj.get("type") {
                match ty.as_str() {
                    Some("All") => Ok(Some(PageSelection::All)),
                    Some("Even") => Ok(Some(PageSelection::Even)),
                    Some("Odd") => Ok(Some(PageSelection::Odd)),
                    Some("None") => Ok(Some(PageSelection::None)),
                    Some("Range") => {
                        if let Some(Value::Array(ranges)) = obj.get("ranges") {
                            let mut pages = Vec::new();
                            for r in ranges {
                                if let Value::Array(arr) = r
                                    && arr.len() == 2
                                    && let (Some(Value::Number(s)), Some(Value::Number(e))) =
                                        (arr.first(), arr.get(1))
                                    && let (Some(start), Some(end)) = (s.as_i64(), e.as_i64())
                                {
                                    for p in start..=end {
                                        pages.push((p - 1) as i32); // 1-based → 0-based
                                    }
                                }
                            }
                            Ok(Some(PageSelection::Range { pages }))
                        } else {
                            Err(serde::de::Error::custom("missing or invalid ranges"))
                        }
                    }
                    _ => Err(serde::de::Error::custom("unknown type")),
                }
            } else {
                Err(serde::de::Error::custom("missing type field"))
            }
        }
        _ => Err(serde::de::Error::custom("invalid pages format")),
    }
}

#[derive(Serialize)]
pub struct TrimResponse {
    pub ok: bool,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub crop_boxes: Vec<CropBoxInfo>,
}

#[derive(Serialize)]
pub struct CropBoxInfo {
    pub page: i32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub width: f32,
    pub height: f32,
}

/// 回転を考慮してトリミング余白をPDF座標系に変換する
///
/// GUI では「視覚上の上/下/左/右」をユーザーが指定する。
/// PDF の CropBox は Rotate 適用前の座標系で指定するため、
/// Rotate 値に応じて余白の方向をマッピングする必要がある。
///
/// Rotate=0  (通常縦): 視覚 top=pdf top, left=pdf left  (変換不要)
/// Rotate=90 (右90°回転=視覚上部がPDF左):
///   視覚 top  → PDF left  (+left_pt)
///   視覚 bottom → PDF right (-right_pt)
///   視覚 left → PDF bottom (+bottom_pt)
///   視覚 right → PDF top  (-top_pt)
/// Rotate=180: left↔right, top↔bottom
/// Rotate=270 (左90°回転=視覚上部がPDF右):
///   視覚 top  → PDF right (-right_pt)
///   視覚 bottom → PDF left (+left_pt)
///   視覚 left → PDF top   (-top_pt)
///   視覚 right → PDF bottom (+bottom_pt)
fn calc_cropbox(
    mb_x0: f32,
    mb_y0: f32,
    mb_x1: f32,
    mb_y1: f32,
    margins: &Margins,
    rotate: i32,
) -> (f32, f32, f32, f32) {
    let l = margins.left;
    let r = margins.right;
    let t = margins.top;
    let b = margins.bottom;

    match rotate {
        90 => {
            // Rotate=90 (時計回り90度で表示): CTM=[0,-1,1,0,0,W]
            // Device-x = PDF-y    → 視覚left/right は PDF-y 方向
            // Device-y = W - PDF-x → 視覚top/bottom は PDF-x 方向(反転)
            //
            // 「視覚左を L削る」= Device-x > L → PDF-y > L → cy0 += L
            // 「視覚右を R削る」= Device-x < H_vis-R → PDF-y < H_vis-R → cy1 -= R
            //   (H_vis = 視覚高 = MB高さ = mb_y1-mb_y0)
            // 「視覚上を T削る」= Device-y < W_vis-T → W-PDF-x < W_vis-T
            //   → PDF-x > T → cx0 += T  (W_vis = 視覚幅 = MB幅 = mb_x1-mb_x0)
            //   Wait: W-PDF-x < W_vis-T → PDF-x > W-W_vis+T = T (mb_x0=0なら)
            //   → cx0 += T は間違い... PDF-x > T → cx0 += T は左端から
            //   実際: 視覚上端 = Device-y=0 = W-PDF-x=0 → PDF-x=W=mb_x1
            //   「視覚上を T削る」= Device-y > T → W-PDF-x > T → PDF-x < W-T → cx1 -= T
            // 「視覚下を B削る」= Device-y < W_vis-B → W-PDF-x < W-B → PDF-x > B → cx0 += B
            let cx0 = mb_x0 + b; // 視覚bottom → cx0 += B
            let cy0 = mb_y0 + l; // 視覚left   → cy0 += L  ← 修正
            let cx1 = mb_x1 - t; // 視覚top    → cx1 -= T
            let cy1 = mb_y1 - r; // 視覚right  → cy1 -= R  ← 修正
            (cx0, cy0, cx1, cy1)
        }
        180 => {
            // Rotate=180: CTM=[-1,0,0,-1,W,H]
            // Device-x = W - PDF-x → 視覚left/right が PDF-x 反転
            // Device-y = H - PDF-y → 視覚top/bottom が PDF-y 反転
            // 「視覚左を L削る」= PDF-x < W-L → cx1 -= L
            // 「視覚右を R削る」= PDF-x > R   → cx0 += R
            // 「視覚上を T削る」= PDF-y < H-T → cy1 -= T
            // 「視覚下を B削る」= PDF-y > B   → cy0 += B
            let cx0 = mb_x0 + r;
            let cy0 = mb_y0 + b; // 視覚bottom → cy0 += B  ← 修正
            let cx1 = mb_x1 - l;
            let cy1 = mb_y1 - t; // 視覚top    → cy1 -= T  ← 修正
            (cx0, cy0, cx1, cy1)
        }
        270 => {
            // Rotate=270 (反時計回り90度): CTM=[0,1,-1,0,H,0]
            // Device-x = H - PDF-y → 視覚left/right が PDF-y 反転
            // Device-y = PDF-x
            // 「視覚左を L削る」= H-PDF-y > L → PDF-y < H-L → cy1 -= L
            // 「視覚右を R削る」= H-PDF-y < H-R → PDF-y > R → cy0 += R
            // 「視覚上を T削る」= PDF-x < T... Wait: Device-y=PDF-x
            //   Device-y > T → PDF-x > T → cx0 += T
            // 「視覚下を B削る」= Device-y < H_vis-B → PDF-x < H_vis-B → cx1 -= B
            let cx0 = mb_x0 + t; // 視覚top    → cx0 += T  (Device-y=PDF-x増方向)
            let cy0 = mb_y0 + r; // 視覚right  → cy0 += R  ← 修正
            let cx1 = mb_x1 - b; // 視覚bottom → cx1 -= B
            let cy1 = mb_y1 - l; // 視覚left   → cy1 -= L  ← 修正
            (cx0, cy0, cx1, cy1)
        }
        _ => {
            // Rotate=0 (デフォルト): 変換不要
            let cx0 = mb_x0 + l;
            let cy0 = mb_y0 + b;
            let cx1 = mb_x1 - r;
            let cy1 = mb_y1 - t;
            (cx0, cy0, cx1, cy1)
        }
    }
}

/// ページ選択を 0始まりインデックスの Vec に変換するヘルパー
fn resolve_selection(sel: &PageSelection, page_count: i32) -> Vec<i32> {
    match sel {
        PageSelection::All => (0..page_count).collect(),
        PageSelection::Even => (0..page_count).filter(|&i| (i + 1) % 2 == 0).collect(),
        PageSelection::Odd => (0..page_count).filter(|&i| (i + 1) % 2 == 1).collect(),
        PageSelection::Range { pages } => pages.iter().map(|&p| p - 1).collect(),
        PageSelection::None => vec![],
    }
}

/// トリミングのエントリポイント。
///
/// まず lopdf 実装を試し、読み込み不能・パスワード付き暗号化など lopdf が扱えない入力
/// のときだけ従来の MuPDF 実装へフォールバックする（移行期間中の安全策）。
pub fn trim(req: &TrimRequest) -> Result<TrimResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);
    trim_with_lopdf(req)
}

// ── lopdf 実装 ─────────────────────────────────────────────────────────────

type Rect4 = (f32, f32, f32, f32);

/// ページの箱（MediaBox / CropBox）。親 Pages ノードからの継承を見る。
/// 4 要素すべてが数値の配列だけを受け付け、(小,小,大,大) に正規化して返す。
pub(crate) fn lp_box(doc: &lopdf::Document, page_id: lopdf::ObjectId, key: &[u8]) -> Option<Rect4> {
    use lopdf::Object;
    let obj = crate::merge::inherited_attr(doc, page_id, key)?;
    let Object::Array(a) = crate::info::lp_resolve(doc, &obj)? else {
        return None;
    };
    if a.len() < 4 {
        return None;
    }
    let mut v = [0.0_f32; 4];
    for (i, slot) in v.iter_mut().enumerate() {
        *slot = crate::info::lp_num(doc, &a[i])? as f32;
    }
    Some((
        v[0].min(v[2]),
        v[1].min(v[3]),
        v[0].max(v[2]),
        v[1].max(v[3]),
    ))
}

/// ページの Rotate（継承あり。0〜359 に正規化するだけで、90 の倍数への丸めはしない）。
fn lp_rotate(doc: &lopdf::Document, page_id: lopdf::ObjectId) -> i32 {
    use lopdf::Object;
    let Some(obj) = crate::merge::inherited_attr(doc, page_id, b"Rotate") else {
        return 0;
    };
    match crate::info::lp_resolve(doc, &obj) {
        Some(Object::Integer(n)) => (*n as i32).rem_euclid(360),
        Some(Object::Real(f)) => (f.round() as i32).rem_euclid(360),
        _ => 0,
    }
}

fn rect_obj(r: Rect4) -> lopdf::Object {
    use lopdf::Object;
    Object::Array(vec![
        Object::Real(r.0),
        Object::Real(r.1),
        Object::Real(r.2),
        Object::Real(r.3),
    ])
}

/// ページ辞書の箱を書き換える。ArtBox / BleedBox / TrimBox はページ自身が持つ場合だけ
/// `follow` の値に揃える。
fn set_page_boxes(d: &mut lopdf::Dictionary, boxes: &[(&str, Rect4)], follow: Rect4) {
    for (key, r) in boxes {
        d.set(*key, rect_obj(*r));
    }
    for key in ["ArtBox", "BleedBox", "TrimBox"] {
        if d.has(key.as_bytes()) {
            d.set(key, rect_obj(follow));
        }
    }
}

fn trim_with_lopdf(req: &TrimRequest) -> Result<TrimResponse> {
    use lopdf::{Document, IncrementalDocument, Object, ObjectId};
    use std::collections::HashSet;

    // ── 単位 → pt 変換 ───────────────────────────────────────────────────
    let to_pt: f32 = match req.unit.to_lowercase().as_str() {
        "pt" => 1.0,
        "cm" => 28.3465,
        "in" | "inch" => 72.0,
        _ => 2.83465, // mm
    };
    let margins_pt = Margins {
        left: req.margins.left * to_pt,
        right: req.margins.right * to_pt,
        bottom: req.margins.bottom * to_pt,
        top: req.margins.top * to_pt,
    };

    let bytes = std::fs::read(&req.input).map_err(CoreError::Io)?;
    let mut doc =
        Document::load_mem(&bytes).map_err(|e| CoreError::Parse(format!("{}: {e}", req.input)))?;
    if doc.is_encrypted() {
        return Err(CoreError::Parse(format!("{}: encrypted PDF", req.input)));
    }
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    if page_ids.is_empty() {
        return Err(CoreError::Parse(format!("{}: no pages", req.input)));
    }
    let page_count = page_ids.len() as i32;

    // ── trim 対象ページ / 残すページ ────────────────────────────────────────
    let mut trim_target: Vec<i32> = resolve_selection(
        req.pages.as_ref().unwrap_or(&PageSelection::All),
        page_count,
    );
    if let Some(exclude) = req.exclude.as_ref() {
        let excl = resolve_selection(exclude, page_count);
        trim_target.retain(|p| !excl.contains(p));
    }
    let keep_pages: Vec<i32> = if let Some(extract) = req.extract.as_ref() {
        let mut kp = resolve_selection(extract, page_count);
        kp.sort_unstable();
        kp.dedup();
        kp
    } else {
        (0..page_count).collect()
    };
    if let Some(&bad) = keep_pages.iter().find(|&&p| p < 0 || p >= page_count) {
        return Err(CoreError::InvalidArg(format!(
            "page {} is out of range (1..={page_count})",
            bad + 1
        )));
    }

    // ── CropBox を計算する ────────────────────────────────────────────────
    let mut edits: Vec<(ObjectId, Rect4, Rect4)> = Vec::new(); // (ページ, MediaBox, CropBox)
    let mut crop_boxes: Vec<CropBoxInfo> = Vec::new();
    for &idx in &trim_target {
        if idx < 0 || idx >= page_count || !keep_pages.contains(&idx) {
            continue; // 範囲外、または extract で除外されるページ
        }
        let pid = page_ids[idx as usize];
        let rotate = lp_rotate(&doc, pid);
        let (mb_x0, mb_y0, mb_x1, mb_y1) =
            lp_box(&doc, pid, b"MediaBox").unwrap_or((0.0, 0.0, 595.0, 842.0));
        let (cx0, cy0, cx1, cy1) = calc_cropbox(mb_x0, mb_y0, mb_x1, mb_y1, &margins_pt, rotate);
        if cx1 <= cx0 || cy1 <= cy0 {
            return Err(CoreError::InvalidArg(format!(
                "page {}: margins too large — CropBox [{:.2} {:.2} {:.2} {:.2}] invalid \
                 (MediaBox [{:.2} {:.2} {:.2} {:.2}], Rotate={})",
                idx + 1,
                cx0,
                cy0,
                cx1,
                cy1,
                mb_x0,
                mb_y0,
                mb_x1,
                mb_y1,
                rotate,
            )));
        }
        edits.push((pid, (mb_x0, mb_y0, mb_x1, mb_y1), (cx0, cy0, cx1, cy1)));
        crop_boxes.push(CropBoxInfo {
            page: idx + 1,
            x0: cx0,
            y0: cy0,
            x1: cx1,
            y1: cy1,
            width: cx1 - cx0,
            height: cy1 - cy0,
        });
    }

    let has_extract = keep_pages.len() < page_count as usize;
    if has_extract {
        // ストリームを書き直すので、lopdf が内容を落としていないか確かめる
        // （増分保存の経路は元のバイト列を残すので不要）
        crate::safe_load::check_no_lost_objects(&doc, &bytes, &req.input)?;
        // 「残すページだけ」の新しい文書を作る。出力ごとに到達できるオブジェクトだけを
        // 複製するので、不要ページだけが使っていた画像等は残らない。
        crate::merge::flatten_inherited_attrs(&mut doc, &page_ids);
        for (pid, media, crop) in &edits {
            if let Some(Object::Dictionary(d)) = doc.objects.get_mut(pid) {
                set_page_boxes(d, &[("CropBox", *crop), ("MediaBox", *media)], *crop);
            }
        }
        let metadata = crate::compress::metadata_from_doc(&doc);
        let all_pages: HashSet<ObjectId> = page_ids.iter().copied().collect();
        let selected: Vec<ObjectId> = keep_pages.iter().map(|&i| page_ids[i as usize]).collect();
        let mut dst = crate::split::extract_pages(&doc, &all_pages, &selected);
        crate::compress::set_info_on_doc(&mut dst, &metadata);
        dst.prune_objects();
        dst.compress();
        dst.save(&req.output)
            .map_err(|e| CoreError::Parse(format!("{}: {e}", req.output)))?;
    } else if edits.is_empty() {
        std::fs::copy(&req.input, &req.output).map_err(CoreError::Io)?;
    } else {
        // 暗号化 (空パスワード) を解除して読んだ文書は、平文を追記すると壊れるので全体を保存する
        if doc.was_encrypted() {
            let mut doc = doc;
            for (pid, media, crop) in &edits {
                if let Ok(Object::Dictionary(d)) = doc.get_object_mut(*pid) {
                    set_page_boxes(d, &[("CropBox", *crop), ("MediaBox", *media)], *crop);
                }
            }
            doc.save(&req.output)
                .map_err(|e| CoreError::Parse(format!("{}: {e}", req.output)))?;
        } else {
            // ページ数が変わらない: 増分保存で、変更したページ辞書だけを追記する
            // （/Info・しおり・注釈などは元のバイト列のまま残る）
            let mut inc = IncrementalDocument::create_from(bytes, doc);
            for (pid, media, crop) in &edits {
                inc.opt_clone_object_to_new_document(*pid)
                    .map_err(|e| CoreError::Parse(e.to_string()))?;
                if let Ok(Object::Dictionary(d)) = inc.new_document.get_object_mut(*pid) {
                    set_page_boxes(d, &[("CropBox", *crop), ("MediaBox", *media)], *crop);
                }
            }
            inc.save(&req.output)
                .map_err(|e| CoreError::Parse(format!("{}: {e}", req.output)))?;
        }
    }

    // CropBox 外リソース削除（試験的・オプション）
    if req.crop_cleanup {
        match crate::crop_cleanup::remove_out_of_crop_resources(
            &req.output,
            &req.output,
            0.0,
            0.0,
            0.0, // PDF は reflowable でないので layout 不要
        ) {
            Ok(s) => eprintln!(
                "[trim] crop_cleanup: {} Do ops removed, {} objects GCed",
                s.do_ops_removed, s.objects_gc,
            ),
            Err(e) => eprintln!("[trim] crop_cleanup warning (skipped): {e}"),
        }
        // GC 後にメタデータを再引き継ぎ
        let meta = crate::compress::collect_metadata(&req.input);
        if !meta.is_empty() {
            crate::compress::copy_metadata_after_write(&req.output, &meta);
        }
    }

    let input_bytes = std::fs::metadata(&req.input).map(|m| m.len()).unwrap_or(0);
    let output_bytes = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(TrimResponse {
        ok: true,
        input_bytes,
        output_bytes,
        crop_boxes,
    })
}

// ── トリミング後のサイズをページサイズにする（MediaBox ← CropBox）─────────────

/// MediaBox と CropBox の一致判定に使う許容誤差 (pt)
const BOX_EPS: f32 = 0.01;

#[derive(Debug, Serialize, Deserialize)]
pub struct CropToPageRequest {
    pub input: String,
    pub output: String,
}

#[derive(Serialize)]
pub struct CropToPageResponse {
    pub ok: bool,
    /// MediaBox を CropBox に揃えた（＝ページサイズが変わった）ページ数
    pub pages_resized: usize,
    pub input_bytes: u64,
    pub output_bytes: u64,
}

/// ページサイズ化のエントリポイント。lopdf 実装を先に試し、失敗したら MuPDF 実装へ
/// フォールバックする（移行期間中の安全策）。
pub fn crop_to_page(req: &CropToPageRequest) -> Result<CropToPageResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);
    crop_to_page_with_lopdf(req)
}

fn crop_to_page_with_lopdf(req: &CropToPageRequest) -> Result<CropToPageResponse> {
    use lopdf::{Document, IncrementalDocument, Object, ObjectId};

    let bytes = std::fs::read(&req.input).map_err(CoreError::Io)?;
    let doc =
        Document::load_mem(&bytes).map_err(|e| CoreError::Parse(format!("{}: {e}", req.input)))?;
    if doc.is_encrypted() {
        return Err(CoreError::Parse(format!("{}: encrypted PDF", req.input)));
    }
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    if page_ids.is_empty() {
        return Err(CoreError::Parse(format!("{}: no pages", req.input)));
    }

    let mut edits: Vec<(ObjectId, Rect4)> = Vec::new();
    for &pid in &page_ids {
        let Some((cx0, cy0, cx1, cy1)) = lp_box(&doc, pid, b"CropBox") else {
            continue;
        };
        let (mx0, my0, mx1, my1) =
            lp_box(&doc, pid, b"MediaBox").unwrap_or((0.0, 0.0, 595.0, 842.0));
        // CropBox は仕様上 MediaBox との交差で解釈される。範囲外にはみ出した
        // CropBox でページが広がらないよう、交差を新しいページ枠にする。
        let (nx0, ny0, nx1, ny1) = (cx0.max(mx0), cy0.max(my0), cx1.min(mx1), cy1.min(my1));
        if nx1 <= nx0 || ny1 <= ny0 {
            continue; // 不正な CropBox
        }
        let same = (nx0 - mx0).abs() < BOX_EPS
            && (ny0 - my0).abs() < BOX_EPS
            && (nx1 - mx1).abs() < BOX_EPS
            && (ny1 - my1).abs() < BOX_EPS;
        if same {
            continue; // トリミングされていないページ
        }
        edits.push((pid, (nx0, ny0, nx1, ny1)));
    }
    let pages_resized = edits.len();

    if edits.is_empty() {
        std::fs::copy(&req.input, &req.output).map_err(CoreError::Io)?;
    } else {
        // 暗号化 (空パスワード) を解除して読んだ文書は、平文を追記すると壊れるので全体を保存する
        if doc.was_encrypted() {
            let mut doc = doc;
            for (pid, r) in &edits {
                if let Ok(Object::Dictionary(d)) = doc.get_object_mut(*pid) {
                    set_page_boxes(d, &[("MediaBox", *r), ("CropBox", *r)], *r);
                }
            }
            doc.save(&req.output)
                .map_err(|e| CoreError::Parse(format!("{}: {e}", req.output)))?;
        } else {
            // 増分保存（/Info 等のメタデータ・PDF バージョン・オブジェクトストリームを保持）
            let mut inc = IncrementalDocument::create_from(bytes, doc);
            for (pid, r) in &edits {
                inc.opt_clone_object_to_new_document(*pid)
                    .map_err(|e| CoreError::Parse(e.to_string()))?;
                if let Ok(Object::Dictionary(d)) = inc.new_document.get_object_mut(*pid) {
                    set_page_boxes(d, &[("MediaBox", *r), ("CropBox", *r)], *r);
                }
            }
            inc.save(&req.output)
                .map_err(|e| CoreError::Parse(format!("{}: {e}", req.output)))?;
        }
    }

    let input_bytes = std::fs::metadata(&req.input).map(|m| m.len()).unwrap_or(0);
    let output_bytes = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(CropToPageResponse {
        ok: true,
        pages_resized,
        input_bytes,
        output_bytes,
    })
}
