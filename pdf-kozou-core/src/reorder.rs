// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/reorder.rs
//
// ページの並べ替え。
//
// 設計方針:
//   - 指定は「出力順に並べた元ページ番号(1始まり)」の列 (`order`)。全ページを
//     ちょうど1回ずつ含む順列に限る（指定漏れでページが黙って消えるのを防ぐ）。
//   - lopdf 実装はページ辞書を動かさず、ページツリー (/Pages) の /Kids の順序だけを
//     組み替える。ページ辞書・リソース・しおり・注釈・フォーム・/Info はそのまま残る
//     （しおりやリンクはページオブジェクトを参照しているので、並べ替え後も正しい
//     ページを指す）。
//   - ページ番号(0始まりの位置)をキーにする /PageLabels だけは、並べ替えると
//     意味がずれるため取り除く。
//   - 順序が元のままなら、入力をそのままコピーする。

use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct ReorderRequest {
    pub input: String,
    pub output: String,
    /// 出力順に並べた元ページ番号 (1始まり)。全ページを1回ずつ含むこと。
    pub order: Vec<i32>,
}

#[derive(Serialize)]
pub struct ReorderResponse {
    pub ok: bool,
    pub page_count: i32,
    pub output_bytes: u64,
}

/// 並べ替えのエントリポイント。
///
/// まず lopdf 実装を試し、読み込み不能・暗号化など lopdf が扱えない入力のときだけ
/// 従来の MuPDF 実装へフォールバックする（rotate / split / merge と同じ方針）。
pub fn reorder(req: &ReorderRequest) -> Result<ReorderResponse> {
    if crate::backend::try_lopdf("reorder") {
        crate::engine_notice::notify_if_decrypted(&req.input);
        match reorder_with_lopdf(req) {
            Ok(res) => return Ok(res),
            Err(e @ CoreError::InvalidArg(_)) => return Err(e),
            Err(e) => {
                if crate::backend::abort_on_lopdf_failure("reorder", &e) {
                    return Err(e);
                }
            }
        }
    }
    reorder_with_mupdf(req)
}

/// `order` (1始まり) を検証して 0始まりの位置の列にする。
/// 全ページをちょうど1回ずつ含む順列でなければ InvalidArg。
pub(crate) fn validate_order(order: &[i32], page_count: i32) -> Result<Vec<i32>> {
    if order.len() as i64 != page_count as i64 {
        return Err(CoreError::InvalidArg(format!(
            "order must list every page exactly once (expected {page_count} entries, got {})",
            order.len()
        )));
    }
    let mut seen = vec![false; page_count.max(0) as usize];
    let mut indices = Vec::with_capacity(order.len());
    for &p in order {
        if p < 1 || p > page_count {
            return Err(CoreError::InvalidArg(format!(
                "page {p} is out of range (1..={page_count})"
            )));
        }
        let idx = (p - 1) as usize;
        if seen[idx] {
            return Err(CoreError::InvalidArg(format!(
                "page {p} appears more than once in order"
            )));
        }
        seen[idx] = true;
        indices.push(p - 1);
    }
    Ok(indices)
}

/// 0始まりの位置の列が、元の順序のままか。
fn is_identity(indices: &[i32]) -> bool {
    indices.iter().enumerate().all(|(i, &p)| p as usize == i)
}

/// 文書のページツリーを作り直し、`indices` (0始まり) の順にページを並べる。
///
/// - 継承属性 (Resources / MediaBox / CropBox / Rotate) は、親 Pages ノードを
///   捨てる前に各ページへ展開する。
/// - 旧ページツリーは到達不能になるので、呼び出し側の `prune_objects` で落ちる。
pub(crate) fn apply_order(
    doc: &mut lopdf::Document,
    page_ids: &[lopdf::ObjectId],
    indices: &[i32],
) -> Result<()> {
    use lopdf::{Dictionary, Object};

    crate::merge::flatten_inherited_attrs(doc, page_ids);

    let pages_id = doc.new_object_id();
    let ordered: Vec<lopdf::ObjectId> = indices.iter().map(|&i| page_ids[i as usize]).collect();
    for &pid in &ordered {
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(pid) {
            d.set("Parent", Object::Reference(pages_id));
        }
    }

    let mut pages = Dictionary::new();
    pages.set("Type", "Pages");
    pages.set("Count", ordered.len() as i64);
    pages.set(
        "Kids",
        Object::Array(ordered.iter().map(|&p| Object::Reference(p)).collect()),
    );
    doc.objects.insert(pages_id, Object::Dictionary(pages));

    let root_id = doc
        .trailer
        .get(b"Root")
        .and_then(|o| o.as_reference())
        .map_err(|e| CoreError::Parse(format!("catalog: {e}")))?;
    match doc.get_object_mut(root_id) {
        Ok(Object::Dictionary(catalog)) => {
            catalog.set("Pages", Object::Reference(pages_id));
            // ページ位置をキーにするページラベルは、並べ替えると意味がずれる
            catalog.remove(b"PageLabels");
        }
        _ => return Err(CoreError::Parse("catalog is not a dictionary".into())),
    }
    Ok(())
}

/// lopdf による並べ替え。
fn reorder_with_lopdf(req: &ReorderRequest) -> Result<ReorderResponse> {
    let (mut doc, _) = crate::safe_load::load_checked(&req.input)?;
    if doc.is_encrypted() {
        return Err(CoreError::Parse(format!("{}: encrypted PDF", req.input)));
    }
    let page_ids: Vec<lopdf::ObjectId> = doc.get_pages().into_values().collect();
    if page_ids.is_empty() {
        return Err(CoreError::Parse(format!("{}: no pages", req.input)));
    }
    let page_count = page_ids.len() as i32;
    let indices = validate_order(&req.order, page_count)?;

    if is_identity(&indices) {
        // 変更なし: そのままコピー（再保存で中身を変えない）
        std::fs::copy(&req.input, &req.output)?;
    } else {
        apply_order(&mut doc, &page_ids, &indices)?;
        doc.prune_objects();
        doc.compress();
        doc.save(&req.output)
            .map_err(|e| CoreError::Parse(format!("{}: {e}", req.output)))?;
    }

    let output_bytes = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(ReorderResponse {
        ok: true,
        page_count,
        output_bytes,
    })
}

/// 従来の MuPDF 実装（lopdf 実装が失敗したときのフォールバック）。
/// GraftMap で新しい文書へ、指定の順にページを移植する（しおり等は引き継がない）。
fn reorder_with_mupdf(req: &ReorderRequest) -> Result<ReorderResponse> {
    use mupdf::pdf::PdfDocument;

    let src = PdfDocument::open(&req.input).map_err(|e| CoreError::MuPdf(e.to_string()))?;
    let page_count = src
        .page_count()
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;
    let indices = validate_order(&req.order, page_count)?;

    // 入力ファイルのメタデータを出力に引き継ぐ
    let metadata = crate::compress::collect_metadata(&req.input);

    let mut dst = PdfDocument::new();
    let mut graft = dst
        .new_graft_map()
        .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;

    for &i in &indices {
        let src_page = src
            .find_page(i)
            .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
        let dst_page = graft
            .graft_object(&src_page)
            .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
        // mupdf 0.6: -1 は無効。現在のページ数 = 末尾に追加
        let at = dst
            .page_count()
            .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
        dst.insert_page(at, &dst_page)
            .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
    }

    let mut opts = mupdf::pdf::PdfWriteOptions::default();
    // gc=1: 未参照オブジェクト除去のみ。サイズ削減は連携圧縮機能で。
    opts.set_compress(true).set_garbage_level(1);
    dst.save_with_options(&req.output, opts)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    crate::compress::copy_metadata_after_write(&req.output, &metadata);

    let output_bytes = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(ReorderResponse {
        ok: true,
        page_count,
        output_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Dictionary, Document, Object, Stream};

    /// n ページの PDF を作る。ページ i (0始まり) の MediaBox 幅を 100+i にして、
    /// 並べ替え後にどのページがどこへ来たか判別できるようにする。
    fn make_doc(n: usize) -> Document {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for i in 0..n {
            let content = doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
            let mut page = Dictionary::new();
            page.set("Type", "Page");
            page.set("Parent", Object::Reference(pages_id));
            page.set(
                "MediaBox",
                Object::Array(vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(100 + i as i64),
                    Object::Integer(200),
                ]),
            );
            page.set("Contents", Object::Reference(content));
            let pid = doc.add_object(Object::Dictionary(page));
            kids.push(Object::Reference(pid));
        }
        let mut pages = Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Count", n as i64);
        pages.set("Kids", Object::Array(kids));
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let mut catalog = Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", Object::Reference(pages_id));
        catalog.set("PageLabels", Object::Dictionary(Dictionary::new()));
        let cid = doc.add_object(Object::Dictionary(catalog));
        doc.trailer.set("Root", Object::Reference(cid));
        doc
    }

    fn widths(doc: &Document) -> Vec<i64> {
        doc.get_pages()
            .into_values()
            .map(|pid| {
                let d = doc.get_dictionary(pid).unwrap();
                let mb = d.get(b"MediaBox").unwrap().as_array().unwrap();
                mb[2].as_i64().unwrap()
            })
            .collect()
    }

    #[test]
    fn validate_accepts_permutation() {
        assert_eq!(validate_order(&[3, 1, 2], 3).unwrap(), vec![2, 0, 1]);
    }

    #[test]
    fn validate_rejects_bad_orders() {
        // 数が違う（ページが消える／増える）
        assert!(validate_order(&[1, 2], 3).is_err());
        assert!(validate_order(&[1, 2, 3, 3], 3).is_err());
        // 重複
        assert!(validate_order(&[1, 1, 2], 3).is_err());
        // 範囲外
        assert!(validate_order(&[0, 1, 2], 3).is_err());
        assert!(validate_order(&[1, 2, 4], 3).is_err());
    }

    #[test]
    fn identity_is_detected() {
        assert!(is_identity(&[0, 1, 2]));
        assert!(!is_identity(&[1, 0, 2]));
    }

    #[test]
    fn apply_order_reorders_pages() {
        let mut doc = make_doc(4);
        assert_eq!(widths(&doc), vec![100, 101, 102, 103]);
        let page_ids: Vec<_> = doc.get_pages().into_values().collect();
        let indices = validate_order(&[4, 2, 1, 3], 4).unwrap();
        apply_order(&mut doc, &page_ids, &indices).unwrap();
        doc.prune_objects();
        assert_eq!(widths(&doc), vec![103, 101, 100, 102]);
    }

    #[test]
    fn apply_order_survives_save_and_reload() {
        let mut doc = make_doc(3);
        let page_ids: Vec<_> = doc.get_pages().into_values().collect();
        let indices = validate_order(&[3, 1, 2], 3).unwrap();
        apply_order(&mut doc, &page_ids, &indices).unwrap();
        doc.prune_objects();
        let mut buf = Vec::new();
        doc.save_to(&mut buf).unwrap();
        let re = Document::load_mem(&buf).unwrap();
        assert_eq!(widths(&re), vec![102, 100, 101]);
    }

    #[test]
    fn apply_order_drops_page_labels() {
        let mut doc = make_doc(2);
        let page_ids: Vec<_> = doc.get_pages().into_values().collect();
        apply_order(&mut doc, &page_ids, &[1, 0]).unwrap();
        let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let catalog = doc.get_dictionary(root).unwrap();
        assert!(catalog.get(b"PageLabels").is_err());
    }

    #[test]
    fn apply_order_flattens_inherited_attrs() {
        // MediaBox を親 Pages ノードにだけ持たせても、並べ替え後に失われない
        let mut doc = make_doc(2);
        let page_ids: Vec<_> = doc.get_pages().into_values().collect();
        let parent = doc
            .get_dictionary(page_ids[0])
            .unwrap()
            .get(b"Parent")
            .unwrap()
            .as_reference()
            .unwrap();
        let shared = Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(777),
            Object::Integer(10),
        ]);
        for &pid in &page_ids {
            if let Ok(Object::Dictionary(d)) = doc.get_object_mut(pid) {
                d.remove(b"MediaBox");
            }
        }
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(parent) {
            d.set("MediaBox", shared);
        }
        apply_order(&mut doc, &page_ids, &[1, 0]).unwrap();
        doc.prune_objects();
        assert_eq!(widths(&doc), vec![777, 777]);
    }
}
