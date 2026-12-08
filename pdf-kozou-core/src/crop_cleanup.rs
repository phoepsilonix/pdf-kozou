// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// pdf-kozou-core/src/crop_cleanup.rs
//
// トリミング後に CropBox と全く重ならない XObject の Do 命令を削除し、
// 未参照になったオブジェクトを GC で除去することでファイルサイズを削減する。
//
// 2段階方式:
//   Phase 1: MuPDF C層で全 Form XObject（ネスト含む）のページ座標上 bbox を再帰収集。
//            container_xref（Do 命令を含む XObject の xref）と
//            xobj_name（/Name）のペアも返す。
//   Phase 2: lopdf でコンテナ XObject のストリームを編集して
//            CropBox 外の Do 命令を削除 + GC。

use lopdf::{Document, Object, ObjectId};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

/// クリーンアップの統計情報
#[derive(Debug, Default)]
pub struct CleanupStats {
    pub pages_processed: usize,
    pub do_ops_removed: usize,
    pub objects_gc: usize,
}

/// MuPDF から取得した 1 エントリ
#[derive(Debug, Deserialize)]
struct XObjEntry {
    container_xref: i32, // 0 = ページのコンテンツストリーム
    xobj_name: String,
    xobj_xref: i32,
    bbox: [f32; 4], // MuPDF デバイス座標 [x0,y0,x1,y1]
}

/// MuPDF からの JSON レスポンス
#[derive(Debug, Deserialize)]
struct XObjBboxResponse {
    ok: bool,
    #[allow(dead_code)]
    page_h: f32,
    cropbox: [f32; 4],
    entries: Vec<XObjEntry>,
}

/// 矩形の交差判定（完全に外側 → false で「削除可能」）
fn intersects(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[2] > b[0] && a[0] < b[2] && a[3] > b[1] && a[1] < b[3]
}

/// トリミング後の PDF から CropBox 外の XObject Do 命令を削除する
pub fn remove_out_of_crop_resources(
    input: &str,
    output: &str,
    layout_w: f32,
    layout_h: f32,
    layout_em: f32,
) -> Result<CleanupStats, String> {
    use crate::ffi::{
        FfiResult, kozou_buffer_get_data, kozou_collect_xobj_bboxes, kozou_drop_buffer,
        kozou_new_context,
    };
    use std::ffi::CString;

    let mut stats = CleanupStats::default();

    let c_path = CString::new(input).map_err(|_| "invalid path".to_string())?;

    let page_count = {
        let doc = lopdf::Document::load(input).map_err(|e| format!("lopdf load: {e}"))?;
        doc.get_pages().len()
    };

    // container_xref → 削除すべき xobj_name のセット
    // (0 = ページのコンテンツストリーム)
    // ページごとに収集
    let mut page_remove_maps: Vec<HashMap<i32, HashSet<String>>> = vec![HashMap::new(); page_count];

    for (page_idx, remove_map) in page_remove_maps.iter_mut().enumerate() {
        let json_str = unsafe {
            let ctx = kozou_new_context();
            if ctx.is_null() {
                return Err("kozou_new_context failed".into());
            }
            let buf = mupdf_sys::fz_new_buffer(ctx, 4096);
            if buf.is_null() {
                mupdf_sys::fz_drop_context(ctx);
                continue;
            }
            let out = mupdf_sys::fz_new_output_with_buffer(ctx, buf);
            if out.is_null() {
                mupdf_sys::fz_drop_buffer(ctx, buf);
                mupdf_sys::fz_drop_context(ctx);
                continue;
            }
            let mut res = FfiResult::default();

            kozou_collect_xobj_bboxes(
                ctx,
                c_path.as_ptr(),
                page_idx as i32,
                layout_w,
                layout_h,
                layout_em,
                out,
                &mut res,
            );

            mupdf_sys::fz_close_output(ctx, out);
            mupdf_sys::fz_drop_output(ctx, out);

            let mut data_ptr: *const u8 = std::ptr::null();
            let len = kozou_buffer_get_data(ctx, buf, &mut data_ptr);
            let s = if len > 0 && !data_ptr.is_null() {
                String::from_utf8_lossy(std::slice::from_raw_parts(data_ptr, len)).into_owned()
            } else {
                String::new()
            };
            kozou_drop_buffer(ctx, buf);
            mupdf_sys::fz_drop_context(ctx);

            if res.ok == 0 {
                eprintln!("[crop_cleanup] page {page_idx}: MuPDF error, skipping");
                continue;
            }
            s
        };

        if json_str.is_empty() {
            continue;
        }

        let resp: XObjBboxResponse = match serde_json::from_str(&json_str) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[crop_cleanup] page {page_idx}: JSON parse: {e}");
                continue;
            }
        };

        if !resp.ok {
            continue;
        }

        let crop = &resp.cropbox;

        for entry in &resp.entries {
            if !intersects(&entry.bbox, crop) {
                // CropBox と全く重ならない → 削除対象
                remove_map
                    .entry(entry.container_xref)
                    .or_default()
                    .insert(entry.xobj_name.clone());
                eprintln!(
                    "[crop_cleanup] page {page_idx}: remove /{} (xref={}) \
                     in container={} bbox=[{:.0},{:.0},{:.0},{:.0}]",
                    entry.xobj_name,
                    entry.xobj_xref,
                    entry.container_xref,
                    entry.bbox[0],
                    entry.bbox[1],
                    entry.bbox[2],
                    entry.bbox[3],
                );
            }
        }
    }

    // 全ページで削除対象がなければコピーして終了
    let has_any = page_remove_maps.iter().any(|m| !m.is_empty());
    if !has_any {
        if input != output {
            std::fs::copy(input, output).map_err(|e| format!("copy: {e}"))?;
        }
        return Ok(stats);
    }

    // Phase 2: lopdf で Do 命令を削除
    let mut doc = Document::load(input).map_err(|e| format!("lopdf load: {e}"))?;

    let page_ids: Vec<ObjectId> = doc.page_iter().collect();

    for (page_idx, page_id) in page_ids.iter().enumerate() {
        let remove_map = &page_remove_maps[page_idx];
        if remove_map.is_empty() {
            stats.pages_processed += 1;
            continue;
        }

        // container_xref=0 → ページのコンテンツストリームを編集
        if let Some(names) = remove_map.get(&0) {
            let removed = edit_page_content(&mut doc, *page_id, names).unwrap_or_else(|e| {
                eprintln!("[crop_cleanup] page {page_idx} content: {e}");
                0
            });
            stats.do_ops_removed += removed;
        }

        // container_xref != 0 → 対応する XObject ストリームを編集
        for (container_xref, names) in remove_map.iter() {
            if *container_xref == 0 {
                continue;
            }
            let xref = *container_xref as u32;
            let removed = edit_xobj_stream(&mut doc, xref, names).unwrap_or_else(|e| {
                eprintln!("[crop_cleanup] xref={container_xref}: {e}");
                0
            });
            stats.do_ops_removed += removed;
        }

        stats.pages_processed += 1;
    }

    // GC
    let before = doc.objects.len();
    doc.delete_zero_length_streams();
    doc.prune_objects();
    let after = doc.objects.len();
    stats.objects_gc = before.saturating_sub(after);

    doc.save(output).map_err(|e| format!("lopdf save: {e}"))?;

    Ok(stats)
}

/// ページのコンテンツストリームから指定名の Do 命令を削除
fn edit_page_content(
    doc: &mut Document,
    page_id: ObjectId,
    remove_names: &HashSet<String>,
) -> Result<usize, String> {
    let contents_ref = {
        let page_dict = doc
            .get_object(page_id)
            .map_err(|e| format!("get page: {e}"))?
            .as_dict()
            .map_err(|e| format!("page dict: {e}"))?
            .clone();
        match page_dict.get(b"Contents").ok().cloned() {
            Some(r) => r,
            None => return Ok(0),
        }
    };

    let mut all_bytes = Vec::new();
    collect_content_bytes(doc, &contents_ref, &mut all_bytes)?;
    if all_bytes.is_empty() {
        return Ok(0);
    }

    let content_str = String::from_utf8_lossy(&all_bytes).into_owned();
    let (new_content, removed) = remove_do_ops(&content_str, remove_names);
    if removed == 0 {
        return Ok(0);
    }

    update_page_contents(doc, page_id, &contents_ref, new_content.into_bytes())?;
    Ok(removed)
}

/// XObject のストリームから指定名の Do 命令を削除
fn edit_xobj_stream(
    doc: &mut Document,
    xref: u32,
    remove_names: &HashSet<String>,
) -> Result<usize, String> {
    let xobj_id: ObjectId = (xref, 0);

    // ストリームデータを取得
    let bytes = {
        let obj = doc
            .get_object(xobj_id)
            .map_err(|e| format!("get xobj {xref}: {e}"))?;
        let stream = obj
            .as_stream()
            .map_err(|e| format!("xobj {xref} as_stream: {e}"))?;
        // 壊れた・途中で切れた Flate (lopdf は Err にせず、欠けた内容を返す) は Err。
        // 欠けたまま書き戻すと、残りの描画が失われる
        crate::image_recompress::content_stream_bytes(stream)
            .map_err(|e| format!("xobj {xref} decompress: {e}"))?
    };

    let content_str = String::from_utf8_lossy(&bytes).into_owned();
    let (new_content, removed) = remove_do_ops(&content_str, remove_names);
    if removed == 0 {
        return Ok(0);
    }

    // 更新
    let obj = doc
        .get_object_mut(xobj_id)
        .map_err(|e| format!("get xobj mut {xref}: {e}"))?;
    let stream = obj
        .as_stream_mut()
        .map_err(|e| format!("xobj {xref} as_stream_mut: {e}"))?;
    stream.set_plain_content(new_content.into_bytes());
    stream
        .compress()
        .map_err(|e| format!("compress {xref}: {e}"))?;

    Ok(removed)
}

/// ページの内容 (stream または stream の配列) を連結して `out` に集める。
/// 読めないストリーム (未対応のフィルタ、壊れた・途中で切れた Flate) があれば Err。
/// 読めたものだけで内容を書き換えると、読めなかったストリームの描画が失われるため。
fn collect_content_bytes(doc: &Document, obj: &Object, out: &mut Vec<u8>) -> Result<(), String> {
    match obj {
        Object::Reference(id) => {
            if let Ok(resolved) = doc.get_object(*id) {
                collect_content_bytes(doc, resolved, out)?;
            }
        }
        Object::Array(arr) => {
            for item in arr {
                collect_content_bytes(doc, item, out)?;
                if !out.ends_with(b"\n") {
                    out.push(b'\n');
                }
            }
        }
        Object::Stream(stream) => {
            let data = crate::image_recompress::content_stream_bytes(stream)
                .map_err(|e| format!("page content decompress: {e}"))?;
            out.extend_from_slice(&data);
            if !out.ends_with(b"\n") {
                out.push(b'\n');
            }
        }
        _ => {}
    }
    Ok(())
}

fn update_page_contents(
    doc: &mut Document,
    page_id: ObjectId,
    old_contents: &Object,
    new_bytes: Vec<u8>,
) -> Result<(), String> {
    use lopdf::{Stream, dictionary};

    match old_contents {
        Object::Reference(stream_id) => {
            let obj = doc
                .get_object_mut(*stream_id)
                .map_err(|e| format!("get stream mut: {e}"))?;
            let stream = obj
                .as_stream_mut()
                .map_err(|e| format!("as stream mut: {e}"))?;
            stream.set_plain_content(new_bytes);
            stream.compress().map_err(|e| format!("compress: {e}"))?;
        }
        _ => {
            let mut new_stream = Stream::new(dictionary! {}, new_bytes);
            new_stream
                .compress()
                .map_err(|e| format!("compress new: {e}"))?;
            let new_id = doc.add_object(Object::Stream(new_stream));
            let page_dict = doc
                .get_object_mut(page_id)
                .map_err(|e| format!("get page mut: {e}"))?
                .as_dict_mut()
                .map_err(|e| format!("page dict mut: {e}"))?;
            page_dict.set(b"Contents", Object::Reference(new_id));
        }
    }
    Ok(())
}

/// コンテンツストリームから指定 XObject 名の Do 命令を削除する
fn remove_do_ops(content: &str, remove_names: &HashSet<String>) -> (String, usize) {
    let mut result = String::with_capacity(content.len());
    let mut removed = 0;
    let lines: Vec<&str> = content.lines().collect();
    let n = lines.len();
    let mut i = 0;

    while i < n {
        let line = lines[i].trim();

        if line == "Do" {
            let prev_idx = find_prev_nonempty(&lines, i);
            let should_remove = if let Some(pi) = prev_idx {
                let prev = lines[pi].trim();
                if let Some(stripped) = prev.strip_prefix('/') {
                    remove_names.contains(stripped)
                } else {
                    false
                }
            } else {
                false
            };

            if should_remove {
                remove_last_nonempty_line(&mut result);
                removed += 1;
                i += 1;
                continue;
            }
        }

        result.push_str(lines[i]);
        result.push('\n');
        i += 1;
    }

    (result, removed)
}

fn find_prev_nonempty(lines: &[&str], i: usize) -> Option<usize> {
    if i == 0 {
        return None;
    }
    let mut j = i - 1;
    loop {
        if !lines[j].trim().is_empty() {
            return Some(j);
        }
        if j == 0 {
            return None;
        }
        j -= 1;
    }
}

fn remove_last_nonempty_line(s: &mut String) {
    while s.ends_with('\n') {
        s.pop();
    }
    if let Some(last_nl) = s.rfind('\n') {
        s.truncate(last_nl + 1);
    } else {
        s.clear();
    }
}

// ── redact_outside_cropbox(): CropBox 外を apply_redactions で物理消去 ──────
//
// crop_cleanup::remove_out_of_crop_resources() は「CropBox と全く重ならない
// XObject」単位でしか削除できず、CropBox の境界をまたぐ（一部だけ外に
// はみ出す）テキスト・画像・パスは残ってしまう。
//
// こちらは MuPDF の redaction 機構（pdf_add_redact_annot + pdf_redact_page）
// を使い、CropBox の外側を上下左右 4 本の帯として塗りつぶし領域に登録し、
// apply_redactions() でピクセル単位・パスの部分クリップまで含めて完全に
// 消去する。境界をまたぐオブジェクトも CropBox の境界で物理的に切り取られる。

/// 1ページ分の redaction 結果
#[derive(Debug, Default)]
pub struct RedactStats {
    pub pages_total: usize,
    pub pages_redacted: usize,
}

/// CropBox が MediaBox と実質的に同じとみなす許容誤差 (pt)
pub(crate) const CROPBOX_EPS: f32 = 0.01;

/// CropBox が MediaBox と同じ大きさ (＝実質トリムなし) かどうか。
///
/// mupdf-rs の `crop_box()` は MediaBox の左上を原点にした (Y 下向きの) ページ空間、
/// `media_box()` は生の PDF 座標 (Y 上向き) で返る。両者は原点が異なるため、
/// MediaBox が (0,0) 始まりでないページ (例: Canva 製 PDF の [0 7.83 595.5 850.08]) では、
/// 座標値どうしを比べると一致せず、トリミングされていないページを「トリミング済み」と
/// 誤判定して redaction を掛けてしまう (内容ストリームが MuPDF に書き直され、
/// 文字の位置ずれや画像の欠落が起きる)。
/// 幅・高さの比較は原点の違いに左右されないので、一致判定にはこちらを使う。
pub(crate) fn crop_is_full_media(media_w: f32, media_h: f32, crop_w: f32, crop_h: f32) -> bool {
    (media_w - crop_w).abs() < CROPBOX_EPS && (media_h - crop_h).abs() < CROPBOX_EPS
}

/// CropBox 外側の余白（上下左右、pt 単位）のデフォルト値。
/// ギリギリの部品が消えにくいように余裕を持たせるための値で、
/// ユーザーが `RedactMargins` で上書きできる。
pub const DEFAULT_REDACT_MARGIN_PT: f32 = 20.0;

/// CropBox 外側に持たせる余白を上下左右individuallyに指定するための値。
/// 各帯（上/下/左/右）はそれぞれ「自分の方向」への食い込み量として
/// この値を使う。4隅で帯同士に隙間ができないよう、帯の直交方向への
/// はみ出し量には常に `max()`（4値の最大値）を使う。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RedactMargins {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

impl RedactMargins {
    /// 上下左右すべて同じ値にする（負値は 0 に丸める）
    pub fn uniform(v: f32) -> Self {
        let v = v.max(0.0);
        RedactMargins {
            top: v,
            bottom: v,
            left: v,
            right: v,
        }
    }

    pub(crate) fn clamped(self) -> Self {
        RedactMargins {
            top: self.top.max(0.0),
            bottom: self.bottom.max(0.0),
            left: self.left.max(0.0),
            right: self.right.max(0.0),
        }
    }

    /// 4隅の帯どうしの重なりを保証するための、直交方向はみ出し量
    /// (4値のうち最大のもの。これより小さいと隅に三角形の隙間が残りうる)
    fn corner_reach(&self) -> f32 {
        self.top.max(self.bottom).max(self.left).max(self.right)
    }
}

/// 全ページの CropBox 外側を redaction で物理的に消去する。
///
/// - CropBox が存在しない、または MediaBox と一致する（＝実質トリムなし）
///   ページはスキップする。
/// - 消去対象のページが1つもなければ `input` を `output` にコピーするだけで終える。
/// - `margins`: 上下左右に持たせる余裕 (pt)。`None` の場合は
///   `DEFAULT_REDACT_MARGIN_PT` (20pt) を上下左右均等に使う。
///
/// まず lopdf 実装 (crop_redact_lopdf: CropBox 外に完全に外れたものだけを削除) を試し、
/// 暗号化・lopdf が扱えない入力のときだけ MuPDF 実装へフォールバックする
/// (フォールバックは GUI へ通知する)。backend の設定は backend.rs を参照。
pub fn redact_outside_cropbox(
    input: &str,
    output: &str,
    margins: Option<RedactMargins>,
) -> Result<RedactStats, String> {
    if crate::backend::try_lopdf("redact_crop") {
        match crate::crop_redact_lopdf::redact_with_lopdf(input, output, margins) {
            Ok(stats) => return Ok(stats),
            Err(e) => {
                if crate::backend::abort_or_notify_fallback("redact_crop", input, &e) {
                    return Err(e.to_string());
                }
            }
        }
    }
    redact_outside_cropbox_mupdf(input, output, margins)
}

/// MuPDF の redaction による実装 (境界をまたぐものも境界で切り取る)。
/// lopdf 実装が使えないときのフォールバック。
fn redact_outside_cropbox_mupdf(
    input: &str,
    output: &str,
    margins: Option<RedactMargins>,
) -> Result<RedactStats, String> {
    use mupdf::Rect;
    use mupdf::pdf::{PdfDocument, PdfWriteOptions};

    let doc = PdfDocument::open(input).map_err(|e| format!("open: {e}"))?;
    let page_count = doc.page_count().map_err(|e| format!("page_count: {e}"))?;

    let mut stats = RedactStats {
        pages_total: page_count.max(0) as usize,
        pages_redacted: 0,
    };

    for idx in 0..page_count {
        let mut page = match doc.load_pdf_page(idx) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("[redact_crop] page {idx}: load_pdf_page failed: {e}");
                continue;
            }
        };

        // media_box() / crop_box() はどちらも Rotate 適用前の値で返るため、
        // 視覚上の回転を考慮した変換は不要。ただし座標の原点は異なる
        // (media_box() は生の PDF 座標、crop_box() は MediaBox 左上を原点とする
        // Y 下向きの座標)。CropBox 未指定のページは crop_box() が MediaBox と
        // 同じ大きさを返すので、下の crop_is_full_media() で自動的にスキップされる。
        let media = match page.media_box() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[redact_crop] page {idx}: media_box failed: {e}");
                continue;
            }
        };
        let crop = match page.crop_box() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[redact_crop] page {idx}: crop_box failed: {e}");
                continue;
            }
        };

        let (mx0, my0, mx1, my1) = (media.x0, media.y0, media.x1, media.y1);

        // トリミングされていないページ (CropBox が MediaBox と同じ大きさ) は何もしない。
        // 座標値ではなく大きさで比べる (MediaBox の原点が (0,0) でないページ対策。
        // crop_is_full_media() のコメント参照)。
        if crop_is_full_media(mx1 - mx0, my1 - my0, crop.x1 - crop.x0, crop.y1 - crop.y0) {
            continue;
        }

        // CropBox は必ず MediaBox の内側に収める（不正な CropBox 対策）
        let (cx0, cy0, cx1, cy1) = (
            crop.x0.max(mx0),
            crop.y0.max(my0),
            crop.x1.min(mx1),
            crop.y1.min(my1),
        );

        if cx1 <= cx0 || cy1 <= cy0 {
            continue; // 不正な CropBox → スキップ
        }

        let is_uncropped = (cx0 - mx0).abs() < CROPBOX_EPS
            && (cy0 - my0).abs() < CROPBOX_EPS
            && (cx1 - mx1).abs() < CROPBOX_EPS
            && (cy1 - my1).abs() < CROPBOX_EPS;
        if is_uncropped {
            continue; // CropBox 無し（＝ MediaBox と同一）→ スキップ
        }

        // MediaBox 内で CropBox の外側を囲む上下左右 4 本の帯
        // PDFの座標系とは異なるので注意。apply_redactionsに指定するRectの座標指定はCropboxの座標を基準に指定するようだ。
        // 指定はCropbox自体がページサイズでもあり、かつCropboxの上がy座標の起点で0になり、下にいくほど大きくなる。
        // つまりCropBoxの上部を削除するには、y0にCropBoxの上側座標cy0とページ高さmy1の差にマイナスをつけて指定し、y1には0.0を指定する。
        // 下部は、cy1からmy1まで。
        // 下半分のCropの場合: CropBox [0.0,405.8,595.5,834.4] (MediaBox [0.0,7.8,595.5,850.1])
        // 左の始点もCropboxが起点になる。-cx0。右終点もmx1-cx0
        // [162.0,47.3,394.9,405.4]
        // ギリギリの部品が消えにくいように余裕を持たせる。
        // ユーザー指定値 (margins) があればそれを使う。負値は 0 に丸める。
        // 各帯の「自分の方向」への食い込みはその方向専用の値を、
        // 直交方向のはみ出し（4隅での重なり保証）は corner_reach() を使う。
        let m = margins
            .unwrap_or(RedactMargins::uniform(DEFAULT_REDACT_MARGIN_PT))
            .clamped();
        let reach = m.corner_reach();
        let bands = [
            (
                -cx0 - reach,
                -((my1 - cy0).abs()),
                mx1 - cx0 + reach,
                0.0 - m.top,
            ), //上。念の為、絶対値で必ずマイナスになるように。
            (
                -cx0 - reach,
                cy1 + m.bottom,
                mx1 - cx0 + reach,
                my1 - cy0 + reach,
            ), // 下
            (
                -((cx0 - mx0 - reach).abs()),
                -reach,
                -m.left,
                cy1 - cy0 + reach,
            ), // 左
            (
                cx1 - cx0 + m.right,
                -reach,
                (mx1 - cx0 + reach),
                cy1 - cy0 + reach,
            ), // 右
        ];

        let mut added = 0usize;
        for band in bands {
            let (x0, y0, x1, y1) = band;
            if (x1 - x0).abs() <= CROPBOX_EPS || (y1 - y0).abs() <= CROPBOX_EPS {
                continue; // 帯の面積が実質ゼロ → スキップ
            }
            match page.add_redact_annotation(Rect::new(x0, y0, x1, y1)) {
                Ok(_) => added += 1,
                Err(e) => {
                    eprintln!("[redact_crop] page {idx}: add_redact_annotation failed: {e}")
                }
            }
        }

        if added == 0 {
            continue;
        }

        match page.apply_redactions() {
            Ok(_) => {
                stats.pages_redacted += 1;
                eprintln!(
                    "[redact_crop] page {idx}: redacted {added} band(s) outside CropBox \
                     [{cx0:.1},{cy0:.1},{cx1:.1},{cy1:.1}] (MediaBox [{mx0:.1},{my0:.1},{mx1:.1},{my1:.1}])"
                );
            }
            Err(e) => eprintln!("[redact_crop] page {idx}: apply_redactions failed: {e}"),
        }
    }

    if stats.pages_redacted == 0 {
        if input != output {
            std::fs::copy(input, output).map_err(|e| format!("copy: {e}"))?;
        }
        return Ok(stats);
    }

    let mut opts = PdfWriteOptions::default();
    opts.set_incremental(false)
        .set_compress(true)
        .set_garbage_level(1)
        .set_clean(false);

    doc.save_with_options(output, opts)
        .map_err(|e| format!("save: {e}"))?;

    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Do を含む内容のストリームを持つ文書。`stream` はそのまま追加する
    fn doc_with_stream(stream: lopdf::Stream) -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.5");
        let id = doc.add_object(stream);
        (doc, id)
    }

    fn names(list: &[&str]) -> HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    const DO_CONTENT: &[u8] = b"/X11\nDo\n/X14\nDo\n";

    /// 正しく圧縮された内容と、zlib のチェックサムだけが合わない内容 (欠けていない) は処理できる
    #[test]
    fn edit_xobj_stream_handles_valid_and_checksum_only_damaged_flate() {
        for damage_checksum in [false, true] {
            // 圧縮が効く (Flate になる) 長さにするため、繰り返す
            let mut s = lopdf::Stream::new(lopdf::dictionary! {}, DO_CONTENT.repeat(30));
            s.compress().unwrap();
            assert!(s.dict.has(b"Filter"), "the content must really be Flate");
            if damage_checksum {
                *s.content.last_mut().unwrap() ^= 0xff;
            }
            let (mut doc, id) = doc_with_stream(s);
            assert_eq!(edit_xobj_stream(&mut doc, id.0, &names(&["X11"])), Ok(30));
            let text = doc
                .get_object(id)
                .unwrap()
                .as_stream()
                .unwrap()
                .decompressed_content()
                .unwrap();
            let text = String::from_utf8(text).unwrap();
            assert!(!text.contains("X11") && text.contains("X14"), "{text}");
        }
    }

    /// 壊れた・途中で切れた Flate や未対応フィルタの XObject は、欠けたまま書き戻さず Err
    #[test]
    fn edit_xobj_stream_rejects_content_that_cannot_be_read_completely() {
        for (kind, broken) in crate::image_recompress::broken_content_streams() {
            let (mut doc, id) = doc_with_stream(broken);
            let before = doc.get_object(id).unwrap().clone();
            assert!(
                edit_xobj_stream(&mut doc, id.0, &names(&["X11"])).is_err(),
                "{kind}"
            );
            assert_eq!(doc.get_object(id).unwrap(), &before, "{kind}");
        }
    }

    /// ページの内容が 2 本あって 1 本が読めないとき、読めた方だけで書き換えると、読めなかった方の
    /// 描画が失われる。Err にして、ページは変えない。
    #[test]
    fn edit_page_content_rejects_a_page_with_an_unreadable_stream() {
        use lopdf::dictionary;
        for (kind, broken) in crate::image_recompress::broken_content_streams() {
            let mut doc = Document::with_version("1.5");
            let ok = doc.add_object(lopdf::Stream::new(
                lopdf::dictionary! {},
                DO_CONTENT.to_vec(),
            ));
            let bad = doc.add_object(broken);
            let contents = Object::Array(vec![ok.into(), bad.into()]);
            let page = doc.add_object(dictionary! {"Type"=>"Page","Contents"=>contents.clone()});
            assert!(
                edit_page_content(&mut doc, page, &names(&["X11"])).is_err(),
                "{kind}"
            );
            let p = doc.get_object(page).unwrap().as_dict().unwrap();
            assert_eq!(p.get(b"Contents").unwrap(), &contents, "{kind}");
            // 読めたストリームも書き換わっていない
            let s = doc.get_object(ok).unwrap().as_stream().unwrap();
            assert_eq!(s.content, DO_CONTENT, "{kind}");
        }
        // すべて読めるなら、これまでどおり処理する
        let mut doc = Document::with_version("1.5");
        let a = doc.add_object(lopdf::Stream::new(
            lopdf::dictionary! {},
            DO_CONTENT.to_vec(),
        ));
        let b = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, b"q Q".to_vec()));
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","Contents"=>Object::Array(vec![a.into(), b.into()])},
        );
        assert_eq!(edit_page_content(&mut doc, page, &names(&["X11"])), Ok(1));
    }

    #[test]
    fn test_remove_do_ops() {
        let content = "/X11\nDo\n/X13\nDo\n/X14\nDo\n";
        let mut names = HashSet::new();
        names.insert("X11".to_string());
        names.insert("X13".to_string());

        let (result, removed) = remove_do_ops(content, &names);
        assert_eq!(removed, 2);
        assert!(!result.contains("X11"));
        assert!(!result.contains("X13"));
        assert!(result.contains("/X14"));
        assert!(result.contains("Do"));
    }

    #[test]
    fn test_crop_is_full_media() {
        // MediaBox [0 7.83 595.5 850.08] (Canva 製 PDF) で CropBox 未指定:
        // crop_box() は原点が違うだけで大きさは MediaBox と同じ → トリムなし
        // (引き算の丸め誤差程度のわずかな差は同じ大きさとみなす。f32 で表せる 842.25 の
        // 少し下の値を使う。842.249_97 は f32 では 842.25 と同じ値になってしまう)
        assert!(crop_is_full_media(595.5, 842.25, 595.5, 842.2499));
        // 原点が (0,0) の通常のページ
        assert!(crop_is_full_media(595.0, 842.0, 595.0, 842.0));
        // 下半分だけにトリミングされている
        assert!(!crop_is_full_media(595.5, 842.25, 595.5, 428.6));
        // 左右がトリミングされている
        assert!(!crop_is_full_media(595.5, 842.25, 400.0, 842.25));
    }

    #[test]
    fn test_intersects() {
        // 完全に外側（CropBoxの上）
        assert!(!intersects(
            &[0.0, 0.0, 595.0, 400.0],
            &[0.0, 421.0, 595.0, 842.0]
        ));
        // 重なる
        assert!(intersects(
            &[0.0, 0.0, 595.0, 500.0],
            &[0.0, 421.0, 595.0, 842.0]
        ));
        // 完全に内側
        assert!(intersects(
            &[100.0, 500.0, 200.0, 600.0],
            &[0.0, 421.0, 595.0, 842.0]
        ));
    }
}
