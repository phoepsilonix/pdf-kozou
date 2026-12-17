// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/merge.rs
use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct MergeRequest {
    pub inputs: Vec<String>,
    pub output: String,
    /// 取り込むページとその並び順。None なら、全入力の全ページを入力順に並べる。
    /// Some のときは、ここに挙げたページだけを挙げた順に並べる（挙げなかったページは
    /// 除外される）。ファイルをまたいだ並べ替え・ページの除外に使う。
    #[serde(default)]
    pub pages: Option<Vec<PageRef>>,
}

/// 結合に取り込むページ1枚の指定
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageRef {
    /// `inputs` 内の位置 (0始まり)
    pub input: usize,
    /// ページ番号 (1始まり)
    pub page: i32,
}

/// `pages` を検証し、(入力の位置, ページの位置) の 0始まりの組の列にする。
/// 空・範囲外・重複はいずれも InvalidArg。`counts` は各入力のページ数。
pub(crate) fn resolve_pages(refs: &[PageRef], counts: &[usize]) -> Result<Vec<(usize, usize)>> {
    if refs.is_empty() {
        return Err(CoreError::InvalidArg("pages is empty".into()));
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(refs.len());
    for r in refs {
        let Some(&count) = counts.get(r.input) else {
            return Err(CoreError::InvalidArg(format!(
                "input {} is out of range (0..{})",
                r.input,
                counts.len()
            )));
        };
        if r.page < 1 || r.page as usize > count {
            return Err(CoreError::InvalidArg(format!(
                "page {} of input {} is out of range (1..={count})",
                r.page, r.input
            )));
        }
        let key = (r.input, (r.page - 1) as usize);
        if !seen.insert(key) {
            return Err(CoreError::InvalidArg(format!(
                "page {} of input {} appears more than once",
                r.page, r.input
            )));
        }
        out.push(key);
    }
    Ok(out)
}

#[derive(Serialize)]
pub struct MergeResponse {
    pub ok: bool,
    pub page_count: i32,
    pub output_bytes: u64,
}

/// 結合のエントリポイント。
///
/// まず lopdf 実装を試し、読み込み不能・暗号化など lopdf が扱えない入力のときだけ
/// 従来の MuPDF 実装へフォールバックする（移行期間中の安全策）。
pub fn merge(req: &MergeRequest) -> Result<MergeResponse> {
    for input in &req.inputs {
        crate::engine_notice::notify_if_decrypted(input);
    }
    if req.inputs.is_empty() {
        return Err(CoreError::InvalidArg("inputs is empty".into()));
    }
    if crate::backend::try_lopdf("merge") {
        match merge_with_lopdf(req) {
            Ok(res) => return Ok(res),
            Err(e @ CoreError::InvalidArg(_)) => return Err(e),
            Err(e) => {
                if crate::backend::abort_on_lopdf_failure("merge", &e) {
                    return Err(e);
                }
            }
        }
    }
    merge_with_mupdf(req)
}

/// ページツリーの親をたどって継承属性 (Resources / MediaBox / CropBox / Rotate) を探す。
pub(crate) fn inherited_attr(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
    key: &[u8],
) -> Option<lopdf::Object> {
    let mut cur = page_id;
    // 循環参照対策で深さを制限する
    for _ in 0..64 {
        let dict = doc.get_dictionary(cur).ok()?;
        if let Ok(v) = dict.get(key) {
            return Some(v.clone());
        }
        cur = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

/// 継承属性 (Resources / MediaBox / CropBox / Rotate) を各ページ自身の辞書へ展開する。
/// ページを別ドキュメントへ移す前に呼ぶ（親 Pages ノードを持ち越さないため）。
pub(crate) fn flatten_inherited_attrs(doc: &mut lopdf::Document, page_ids: &[lopdf::ObjectId]) {
    use lopdf::Object;
    for &pid in page_ids {
        for key in [&b"Resources"[..], b"MediaBox", b"CropBox", b"Rotate"] {
            let has = doc.get_dictionary(pid).map(|d| d.has(key)).unwrap_or(false);
            if !has
                && let Some(v) = inherited_attr(doc, pid, key)
                && let Ok(Object::Dictionary(d)) = doc.get_object_mut(pid)
            {
                d.set(key.to_vec(), v);
            }
        }
    }
}

/// オブジェクト内の間接参照の番号を一律にずらす（結合時の番号衝突回避）。
fn shift_refs(obj: &mut lopdf::Object, off: u32) {
    use lopdf::Object;
    match obj {
        Object::Reference(id) => id.0 += off,
        Object::Array(a) => a.iter_mut().for_each(|o| shift_refs(o, off)),
        Object::Dictionary(d) => d.iter_mut().for_each(|(_, v)| shift_refs(v, off)),
        Object::Stream(s) => s.dict.iter_mut().for_each(|(_, v)| shift_refs(v, off)),
        _ => {}
    }
}

/// lopdf による結合。
///
/// - 各入力の全オブジェクトを番号をずらして取り込み、ページツリーだけ作り直す。
///   （フォント等のリソースは入力内の共有関係のまま保たれ、ページ数分に複製されない）
/// - 親 Pages ノードから継承される属性は、取り込む前に各ページへ展開する。
/// - 旧カタログ・旧ページツリー・しおり等は到達不能になるので prune で落とす。
///   （しおりは従来から未対応）
/// - メタデータは先頭ファイルの /Info を読み込み済みの文書から取り、保存前に新しい文書へ設定する。
fn merge_with_lopdf(req: &MergeRequest) -> Result<MergeResponse> {
    use lopdf::{Dictionary, Document, Object};

    let mut metadata: Vec<(String, String)> = Vec::new();

    let mut dst = Document::with_version("1.5");
    let pages_id = dst.new_object_id();
    // 入力ごとの、dst 内でのページ ID（元のページ順）
    let mut per_input: Vec<Vec<lopdf::ObjectId>> = Vec::new();

    for (input_index, input_path) in req.inputs.iter().enumerate() {
        let (mut src, _) = crate::safe_load::load_checked(input_path)?;
        if src.is_encrypted() {
            return Err(CoreError::Parse(format!("{input_path}: encrypted PDF")));
        }
        if input_index == 0 {
            // 先頭ファイルのメタデータを引き継ぐ（読み込み済みの文書から取る）
            metadata = crate::compress::metadata_from_doc(&src);
        }
        if src.version.as_str() > dst.version.as_str() {
            dst.version = src.version.clone();
        }

        // 継承属性を各ページへ展開（番号をずらす前の src 上で行う）
        let page_ids: Vec<_> = src.get_pages().into_values().collect();
        if page_ids.is_empty() {
            return Err(CoreError::Parse(format!("{input_path}: no pages")));
        }
        flatten_inherited_attrs(&mut src, &page_ids);

        // 番号をずらして dst へ取り込む
        let off = dst.max_id;
        for (id, mut obj) in std::mem::take(&mut src.objects) {
            shift_refs(&mut obj, off);
            dst.objects.insert((id.0 + off, id.1), obj);
        }
        dst.max_id = off + src.max_id;

        let mut ids = Vec::with_capacity(page_ids.len());
        for pid in page_ids {
            let new_id = (pid.0 + off, pid.1);
            if let Ok(Object::Dictionary(d)) = dst.get_object_mut(new_id) {
                d.set("Parent", Object::Reference(pages_id));
            }
            ids.push(new_id);
        }
        per_input.push(ids);
    }

    // 取り込むページと順序を決める。pages 指定があれば、指定外のページの辞書は落とす
    // （残すと、リンク先として到達できる場合にページの中身が出力に残ってしまう。
    //   参照だけが宙に浮くが、ビューアは無いオブジェクトを null として扱う）。
    let order: Vec<(usize, usize)> = match &req.pages {
        None => per_input
            .iter()
            .enumerate()
            .flat_map(|(i, ids)| (0..ids.len()).map(move |p| (i, p)))
            .collect(),
        Some(refs) => {
            let counts: Vec<usize> = per_input.iter().map(|v| v.len()).collect();
            let order = resolve_pages(refs, &counts)?;
            let keep: std::collections::HashSet<(usize, usize)> = order.iter().copied().collect();
            for (i, ids) in per_input.iter().enumerate() {
                for (p, id) in ids.iter().enumerate() {
                    if !keep.contains(&(i, p)) {
                        dst.objects.remove(id);
                    }
                }
            }
            order
        }
    };
    let kids: Vec<Object> = order
        .iter()
        .map(|&(i, p)| Object::Reference(per_input[i][p]))
        .collect();

    let total_pages = kids.len() as i32;
    let mut pages = Dictionary::new();
    pages.set("Type", "Pages");
    pages.set("Count", kids.len() as i64);
    pages.set("Kids", Object::Array(kids));
    dst.objects.insert(pages_id, Object::Dictionary(pages));

    let mut catalog = Dictionary::new();
    catalog.set("Type", "Catalog");
    catalog.set("Pages", Object::Reference(pages_id));
    let catalog_id = dst.add_object(Object::Dictionary(catalog));
    dst.trailer.set("Root", Object::Reference(catalog_id));

    crate::compress::set_info_on_doc(&mut dst, &metadata);
    dst.prune_objects();
    dst.compress();
    dst.save(&req.output)
        .map_err(|e| CoreError::Parse(format!("{}: {e}", req.output)))?;

    let output_bytes = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(MergeResponse {
        ok: true,
        page_count: total_pages,
        output_bytes,
    })
}

/// 従来の MuPDF 実装（lopdf 実装が失敗したときのフォールバック）。
fn merge_with_mupdf(req: &MergeRequest) -> Result<MergeResponse> {
    use mupdf::pdf::PdfDocument;

    if req.inputs.is_empty() {
        return Err(CoreError::InvalidArg("inputs is empty".into()));
    }

    // 最初の入力ファイルのメタデータを出力に引き継ぐ（主ファイル優先）
    let metadata = crate::compress::collect_metadata(&req.inputs[0]);

    let mut dst = PdfDocument::new();

    // 全入力を開き、取り込むページを (入力の位置, ページの位置) の列にする
    let mut srcs = Vec::with_capacity(req.inputs.len());
    for input_path in &req.inputs {
        let src = PdfDocument::open(input_path)
            .map_err(|e| CoreError::MuPdf(format!("{}: {}", input_path, e)))?;
        srcs.push(src);
    }
    let mut counts = Vec::with_capacity(srcs.len());
    for src in &srcs {
        let n = src
            .page_count()
            .map_err(|e| CoreError::MuPdf(e.to_string()))?;
        counts.push(n.max(0) as usize);
    }
    let order: Vec<(usize, usize)> = match &req.pages {
        None => counts
            .iter()
            .enumerate()
            .flat_map(|(i, &n)| (0..n).map(move |p| (i, p)))
            .collect(),
        Some(refs) => resolve_pages(refs, &counts)?,
    };
    let total_pages = order.len() as i32;

    // 同じ入力が続く範囲ごとに GraftMap でリソースを dst にコピーしながらページを移植する
    let mut k = 0;
    while k < order.len() {
        let input = order[k].0;
        let mut graft = dst
            .new_graft_map()
            .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
        while k < order.len() && order[k].0 == input {
            let src_page = srcs[input]
                .find_page(order[k].1 as i32)
                .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
            // ページオブジェクトを graft して dst に追加
            let dst_page = graft
                .graft_object(&src_page)
                .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
            // mupdf 0.6: -1 は無効。現在のページ数 = 末尾に追加
            let at = dst
                .page_count()
                .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
            dst.insert_page(at, &dst_page)
                .map_err(|e: mupdf::Error| CoreError::MuPdf(e.to_string()))?;
            k += 1;
        }
    }

    let mut opts = mupdf::pdf::PdfWriteOptions::default();
    // gc=1: 未参照オブジェクト除去のみ。サイズ削減は連携圧縮機能で。
    opts.set_compress(true).set_garbage_level(1);
    dst.save_with_options(&req.output, opts)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    // 最初の入力ファイルのメタデータを出力に引き継ぐ
    crate::compress::copy_metadata_after_write(&req.output, &metadata);

    let output_bytes = std::fs::metadata(&req.output).map(|m| m.len()).unwrap_or(0);
    Ok(MergeResponse {
        ok: true,
        page_count: total_pages,
        output_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(input: usize, page: i32) -> PageRef {
        PageRef { input, page }
    }

    #[test]
    fn resolve_pages_keeps_order_across_inputs() {
        let got = resolve_pages(&[r(1, 2), r(0, 1), r(1, 1)], &[3, 2]).unwrap();
        assert_eq!(got, vec![(1, 1), (0, 0), (1, 0)]);
    }

    #[test]
    fn resolve_pages_allows_exclusion() {
        // 挙げなかったページ（input 0 の 2,3 ページ目）は除外される
        let got = resolve_pages(&[r(0, 1)], &[3]).unwrap();
        assert_eq!(got, vec![(0, 0)]);
    }

    #[test]
    fn resolve_pages_rejects_bad_input() {
        assert!(resolve_pages(&[], &[3]).is_err());
        assert!(resolve_pages(&[r(2, 1)], &[3, 2]).is_err());
        assert!(resolve_pages(&[r(0, 0)], &[3]).is_err());
        assert!(resolve_pages(&[r(0, 4)], &[3]).is_err());
        assert!(resolve_pages(&[r(0, 1), r(0, 1)], &[3]).is_err());
    }

    fn make_pdf(path: &std::path::Path, widths: &[i64]) {
        use lopdf::{Dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        for w in widths {
            let content = doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
            let mut page = Dictionary::new();
            page.set("Type", "Page");
            page.set("Parent", Object::Reference(pages_id));
            page.set(
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), (*w).into(), 200.into()]),
            );
            page.set("Contents", Object::Reference(content));
            kids.push(Object::Reference(doc.add_object(Object::Dictionary(page))));
        }
        let mut pages = Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Count", widths.len() as i64);
        pages.set("Kids", Object::Array(kids));
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let mut cat = Dictionary::new();
        cat.set("Type", "Catalog");
        cat.set("Pages", Object::Reference(pages_id));
        let cid = doc.add_object(Object::Dictionary(cat));
        doc.trailer.set("Root", Object::Reference(cid));
        doc.save(path).unwrap();
    }

    fn widths_of(path: &str) -> Vec<i64> {
        let d = lopdf::Document::load(path).unwrap();
        d.get_pages()
            .into_values()
            .map(|p| {
                d.get_dictionary(p)
                    .unwrap()
                    .get(b"MediaBox")
                    .unwrap()
                    .as_array()
                    .unwrap()[2]
                    .as_i64()
                    .unwrap()
            })
            .collect()
    }

    #[test]
    fn merge_with_pages_interleaves_and_excludes() {
        let dir = std::env::temp_dir().join(format!("kozou_merge_t_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, out) = (dir.join("a.pdf"), dir.join("b.pdf"), dir.join("o.pdf"));
        make_pdf(&a, &[101, 102, 103]);
        make_pdf(&b, &[201, 202]);
        let mk = |pages: Option<Vec<PageRef>>| MergeRequest {
            inputs: vec![a.to_string_lossy().into(), b.to_string_lossy().into()],
            output: out.to_string_lossy().into(),
            pages,
        };
        // 既定: 全ページを入力順
        let r = merge(&mk(None)).unwrap();
        assert_eq!(r.page_count, 5);
        assert_eq!(widths_of(&r_out(&out)), vec![101, 102, 103, 201, 202]);
        // ファイルをまたいだ並べ替え + 除外 (a の 2 ページ目を除外)
        let r = merge(&mk(Some(vec![
            PageRef { input: 1, page: 2 },
            PageRef { input: 0, page: 3 },
            PageRef { input: 1, page: 1 },
            PageRef { input: 0, page: 1 },
        ])))
        .unwrap();
        assert_eq!(r.page_count, 4);
        assert_eq!(widths_of(&r_out(&out)), vec![202, 103, 201, 101]);
        // 不正な指定は InvalidArg
        assert!(matches!(
            merge(&mk(Some(vec![PageRef { input: 0, page: 9 }]))),
            Err(CoreError::InvalidArg(_))
        ));
    }

    fn r_out(p: &std::path::Path) -> String {
        p.to_string_lossy().into()
    }
}
