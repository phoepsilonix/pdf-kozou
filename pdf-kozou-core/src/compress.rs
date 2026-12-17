// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/compress.rs
// MuPDF による PDF 圧縮・最適化
//
// フォント保護ポリシー:
//   PDFの最大の利点である埋め込みフォント（アウトラインデータ）を最優先で保護する。
//   - テキスト選択・コピー・検索は必ず維持する
//   - 拡大縮小に強いベクターアウトラインを保持する
//   - ビットマップ化は絶対しない（最終手段として UI にのみ存在）
//   - 使われていないフォントグリフだけを pdf_subset_fonts() で除去する
//
// 圧縮戦略 (compress() 関数のプリセット別):
//   Light      : gc=1 + compress のみ。未参照オブジェクトを除去しない安全運転
//   Standard   : gc=2 + 画像圧縮 + フォントサブセット化。最もバランスが良い
//   Aggressive : gc=2 + フォントサブセット化 + clean。レイアウト崩れリスク低
//   Maximum    : gc=3 + フォントサブセット化 + sanitize。CJKフォントに注意

use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};

use crate::ffi::enable_objstms;
use crate::ffi::kozou_new_context;
use crate::ffi::merge_duplicate_fonts;

// ── 一時ファイル配置ユーティリティ ────────────────────────────────────────────
/// PDF小僧専用の一時ディレクトリ (`<system_temp>/pdf-kozou/`) を返す。
/// 存在しなければ作成する (失敗しても best-effort で続行)。
/// Tauri 側 (`src-tauri/src/tempdir.rs`) の `kozou_temp_dir()` と同じ場所を指す。
fn kozou_tmp_dir() -> std::path::PathBuf {
    let base = std::env::temp_dir().join("pdf-kozou");
    let _ = std::fs::create_dir_all(&base);
    base
}

/// `kozou_tmp_dir()` 内に `{prefix}_{uuid}.{ext}` 形式のユニークな一時ファイル
/// パスを生成する。以前は `format!("{}.xxx.tmp.pdf", req.output)` のように
/// 出力先ファイルと同じディレクトリ (例: ユーザーの Documents フォルダ) に
/// 固定名で作成していたため、処理が異常終了した場合にユーザーの目に見える
/// 場所へゴミファイルが残ってしまっていた。また固定名だと、同じ出力先を
/// 対象に処理を多重実行した場合に書き込み中のファイルが衝突する恐れもある。
/// 圧縮パイプラインの中間一時ファイルは基本すべてこちらを使う。
fn kozou_tmp_unique_path(prefix: &str, ext: &str) -> std::path::PathBuf {
    kozou_tmp_dir().join(format!("{prefix}_{}.{ext}", uuid::Uuid::new_v4()))
}

// ── メタデータ保持ユーティリティ ──────────────────────────────────────────────
/// 入力PDFの /Info 辞書からメタデータを収集する
///
/// `mupdf::Document::metadata(MetadataName)` を使用。
/// MuPDF が内部で fz_lookup_metadata を呼び、
/// PDFDocEncoding / UTF-16 BE を UTF-8 に変換して返す。
/// 空文字列が返った場合はそのキーが存在しないことを意味する。
pub fn collect_metadata(input: &str) -> Vec<(String, String)> {
    use crate::convert::is_pdf;

    // PDF はまず lopdf で読み、読めない入力(破損・パスワード付き暗号化等)だけ
    // 従来の MuPDF 実装へフォールバックする（移行期間中の安全策）。
    if is_pdf(input) && crate::backend::try_lopdf("metadata") {
        match collect_metadata_lopdf(input) {
            Ok(result) => {
                eprintln!("[metadata] collected {} keys from {input}", result.len());
                return result;
            }
            Err(e) => {
                if crate::backend::abort_on_lopdf_failure("metadata", &e) {
                    return Vec::new();
                }
            }
        }
    }
    collect_metadata_mupdf(input)
}

const INFO_KEYS: [&str; 8] = [
    "Title",
    "Author",
    "Subject",
    "Keywords",
    "Creator",
    "Producer",
    "CreationDate",
    "ModDate",
];

/// PDF のテキスト文字列(バイト列)を UTF-8 にする。
///
/// BOM で判別する: UTF-16BE (FE FF) / UTF-16LE (FF FE, 非標準だが存在する) /
/// UTF-8 (EF BB BF, PDF 2.0)。BOM が無ければ、正しい UTF-8 ならそのまま、そうでなければ PDFDocEncoding。
/// 壊れたバイト列でも失敗させず、置換文字を使って読めるところまで読む。
fn decode_pdf_text(bytes: &[u8]) -> String {
    let utf16 = |body: &[u8], be: bool| -> String {
        let units: Vec<u16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if be {
                    u16::from_be_bytes([c[0], c[1]])
                } else {
                    u16::from_le_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(body) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(body, true)
    } else if let Some(body) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(body, false)
    } else if let Some(body) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(body).into_owned()
    } else if !bytes.is_ascii() && std::str::from_utf8(bytes).is_ok() {
        // BOM の無い UTF-8（非標準だが日本語 PDF で見かける）。MuPDF と同様に UTF-8 として読む
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        let obj = lopdf::Object::String(bytes.to_vec(), lopdf::StringFormat::Literal);
        lopdf::decode_text_string(&obj)
            // PDFDocEncoding で未定義のバイトがあれば Latin-1 として読む
            .unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect())
    }
}

/// Info 辞書の値（文字列または名前。間接参照は最大 8 段まで解決）を文字列にする。
fn info_value_to_string(doc: &lopdf::Document, obj: &lopdf::Object) -> Option<String> {
    use lopdf::Object;
    let mut cur = obj.clone();
    for _ in 0..8 {
        match cur {
            Object::Reference(id) => cur = doc.get_object(id).ok()?.clone(),
            Object::String(ref bytes, _) => return Some(decode_pdf_text(bytes)),
            Object::Name(ref n) => return Some(String::from_utf8_lossy(n).into_owned()),
            _ => return None,
        }
    }
    None
}

/// 読み込み済みの lopdf 文書の /Info 辞書からメタデータを収集する。
/// /Info が無い（または辞書でない）場合は空。
pub fn metadata_from_doc(doc: &lopdf::Document) -> Vec<(String, String)> {
    use lopdf::Object;
    let info = match doc.trailer.get(b"Info") {
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok(),
        Ok(Object::Dictionary(d)) => Some(d),
        _ => None,
    };
    let Some(info) = info else {
        return vec![];
    };
    let mut result = Vec::new();
    for key in INFO_KEYS {
        if let Ok(v) = info.get(key.as_bytes())
            && let Some(s) = info_value_to_string(doc, v)
        {
            let s = s.trim().to_string();
            if !s.is_empty() {
                eprintln!("[metadata] {key} = {s}");
                result.push((key.to_string(), s));
            }
        }
    }
    result
}

/// lopdf による /Info の読み出し。読めない入力は Err（呼び出し側でフォールバック）。
fn collect_metadata_lopdf(input: &str) -> std::result::Result<Vec<(String, String)>, String> {
    let doc = lopdf::Document::load(input).map_err(|e| e.to_string())?;
    if doc.is_encrypted() {
        return Err("encrypted PDF".into());
    }
    Ok(metadata_from_doc(&doc))
}

/// 新規に作った lopdf 文書へ /Info を設定する（結合・分割など、保存前に使う）。
pub fn set_info_on_doc(doc: &mut lopdf::Document, metadata: &[(String, String)]) {
    use lopdf::{Dictionary, Object};
    if metadata.is_empty() {
        return;
    }
    let mut info = Dictionary::new();
    for (key, value) in metadata {
        info.set(key.as_str(), lopdf::text_string(value));
    }
    let id = doc.add_object(Object::Dictionary(info));
    doc.trailer.set("Info", Object::Reference(id));
}

/// 暗号化 (空パスワード) された PDF の /Info を書き換える。暗号化は外して全体を保存する。
fn rewrite_info_decrypted(
    path: &str,
    updates: &[(String, Option<String>)],
) -> std::result::Result<(), String> {
    use lopdf::{Dictionary, Object};
    let mut doc = lopdf::Document::load(path).map_err(|e| e.to_string())?;
    let mut info = match doc.trailer.get(b"Info") {
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok().cloned(),
        Ok(Object::Dictionary(d)) => Some(d.clone()),
        _ => None,
    }
    .unwrap_or_else(Dictionary::new);
    for (key, value) in updates {
        match value {
            Some(v) => info.set(key.as_str(), lopdf::text_string(v)),
            None => {
                info.remove(key.as_bytes());
            }
        }
    }
    let id = doc.add_object(Object::Dictionary(info));
    doc.trailer.set("Info", Object::Reference(id));
    doc.save(path).map_err(|e| e.to_string())?;
    Ok(())
}

/// 既存 PDF の /Info を増分更新で書き換える（lopdf 実装）。
///
/// updates: (キー, Some(値)=設定 / None=削除)。/Info が無く、設定する値があれば新規作成する。
/// 変更が無ければファイルには触らない。元のバイト列は残し、末尾に追記するだけなので、
/// しおり・フォーム・注釈などには影響しない。
/// 開くのにパスワードが必要な文書は Err。
fn write_info_lopdf(
    path: &str,
    updates: &[(String, Option<String>)],
) -> std::result::Result<(), String> {
    use lopdf::{Dictionary, IncrementalDocument, Object, ObjectId};

    let mut doc = IncrementalDocument::load(path).map_err(|e| e.to_string())?;
    {
        let prev = doc.get_prev_documents();
        if prev.is_encrypted() || prev.trailer.has(b"Encrypt") {
            return Err("password-protected PDF".into());
        }
        // 空パスワードで解除して読んだ文書に平文を追記すると壊れるので、全体を書き直す
        if prev.was_encrypted() {
            return rewrite_info_decrypted(path, updates);
        }
    }

    // 既存の /Info（参照なら番号を持ち越して上書き、直書きなら新オブジェクトへ移す）
    let existing: Option<(Option<ObjectId>, Dictionary)> = {
        let prev = doc.get_prev_documents();
        match prev.trailer.get(b"Info") {
            Ok(Object::Reference(id)) => prev
                .get_dictionary(*id)
                .ok()
                .map(|d| (Some(*id), d.clone())),
            Ok(Object::Dictionary(d)) => Some((None, d.clone())),
            _ => None,
        }
    };
    let has_set = updates.iter().any(|(_, v)| v.is_some());
    let (info_id, mut dict) = match existing {
        Some(found) => found,
        None if has_set => (None, Dictionary::new()),
        None => return Ok(()),
    };

    for (key, value) in updates {
        match value {
            Some(v) => dict.set(key.as_str(), lopdf::text_string(v)),
            None => {
                dict.remove(key.as_bytes());
            }
        }
    }
    match info_id {
        Some(id) => {
            doc.new_document
                .objects
                .insert(id, Object::Dictionary(dict));
        }
        None => {
            let id = doc.new_document.add_object(Object::Dictionary(dict));
            doc.new_document.trailer.set("Info", Object::Reference(id));
        }
    }

    // 一時ファイルに書いてから置き換える（書き込み途中で壊さない）
    let tmp = format!("{path}.kozou_tmp");
    doc.save(&tmp).map_err(|e| format!("save failed: {e}"))?;
    if std::fs::rename(&tmp, path).is_err() {
        // 置き換えできない環境(他プロセスがロック中など)では上書きコピーに切り替える
        let r = std::fs::copy(&tmp, path)
            .map(|_| ())
            .map_err(|e| format!("replace failed: {e}"));
        let _ = std::fs::remove_file(&tmp);
        r?;
    }
    Ok(())
}

/// 従来の MuPDF 実装（lopdf 実装が失敗したときのフォールバック）。
fn collect_metadata_mupdf(input: &str) -> Vec<(String, String)> {
    use crate::convert::is_pdf;
    use mupdf::pdf::PdfDocument;

    // 非 PDF ファイルは PdfDocument::open でフリーズするため
    // DOCX/XLSX/PPTX (Office Open XML) は ZIP 内の core.xml から取得
    if !is_pdf(input) {
        return collect_metadata_from_ooxml(input);
    }

    let pdf = match PdfDocument::open(input) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("[metadata] collect: open failed for {input}: {e}");
            return vec![];
        }
    };

    let trailer = match pdf.trailer() {
        Ok(t) => t,
        Err(_) => return vec![],
    };
    let info_ref = match trailer.get_dict("Info").ok().flatten() {
        Some(r) => r,
        None => return vec![],
    };
    let info_obj = match info_ref.resolve().ok().flatten() {
        Some(o) => o,
        None => return vec![],
    };

    let keys = &[
        "Title",
        "Author",
        "Subject",
        "Keywords",
        "Creator",
        "Producer",
        "CreationDate",
        "ModDate",
    ];

    let mut result = Vec::new();
    for &key in keys {
        let val = info_obj
            .get_dict(key)
            .ok()
            .flatten()
            .and_then(|o| o.resolve().ok().flatten().or(Some(o)));
        if let Some(v) = val {
            let s = if let Ok(s) = v.as_string() {
                s.trim().to_string()
            } else if let Ok(b) = v.as_name() {
                String::from_utf8_lossy(&b).trim().to_string()
            } else {
                continue;
            };
            if !s.is_empty() {
                eprintln!("[metadata] {key} = {s}");
                result.push((key.to_string(), s));
            }
        }
    }
    eprintln!("[metadata] collected {} keys from {input}", result.len());
    result
}

/// Office Open XML (DOCX/XLSX/PPTX) の ZIP 内 docProps/core.xml から
/// Dublin Core メタデータを取得する。
/// 外部 XML パーサー不要 — タグ名の単純文字列検索で十分。
fn collect_metadata_from_ooxml(input: &str) -> Vec<(String, String)> {
    let ext = std::path::Path::new(input)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    // 画像ファイル（JPEG/PNG/SVG）は EXIF/XMP から取得
    if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "svg") {
        return crate::render::read_image_metadata(input);
    }

    // DOCX/XLSX/PPTX のみ対応（ZIP ベースの Office Open XML 形式）
    if !matches!(ext.as_str(), "docx" | "xlsx" | "pptx") {
        return vec![];
    }

    let file = match std::fs::File::open(input) {
        Ok(f) => f,
        Err(_) => return vec![],
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(a) => a,
        Err(_) => return vec![],
    };
    let mut xml = match archive.by_name("docProps/core.xml") {
        Ok(f) => f,
        Err(_) => return vec![],
    };

    use std::io::Read;
    let mut content = String::new();
    if xml.read_to_string(&mut content).is_err() {
        return vec![];
    }

    // タグ内テキストを抽出するシンプルなヘルパー
    // <dc:title>テキスト</dc:title> → "テキスト"
    let extract = |tag: &str, xml: &str| -> Option<String> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let start = xml.find(&open)? + open.len();
        let end = xml[start..].find(&close)? + start;
        let text = xml[start..end].trim().to_string();
        if text.is_empty() { None } else { Some(text) }
    };

    // PDF /Info キーと core.xml タグのマッピング
    // Author:   dc:creator（作成者）、なければ cp:lastModifiedBy（最終編集者）
    // Creator:  作成アプリ名（DOCX には直接対応なし、dc:creator で代替）
    // Producer: PDF 生成ツール（変換ツール名なので DOCX からは取得しない）
    let mappings: &[(&str, &[&str])] = &[
        ("Title", &["dc:title"]),
        ("Author", &["dc:creator", "cp:lastModifiedBy"]),
        ("Subject", &["dc:subject"]),
        ("Keywords", &["cp:keywords"]),
        ("Creator", &["dc:creator"]),
        ("CreationDate", &["dcterms:created"]),
        ("ModDate", &["dcterms:modified"]),
    ];

    let mut result = Vec::new();
    for (pdf_key, tags) in mappings {
        for &tag in *tags {
            if let Some(val) = extract(tag, &content) {
                eprintln!("[metadata] OOXML {tag} → {pdf_key} = {val}");
                result.push((pdf_key.to_string(), val));
                break; // 最初にマッチしたタグを使う
            }
        }
    }
    eprintln!(
        "[metadata] OOXML collected {} keys from {input}",
        result.len()
    );
    result
}

/// 出力 PDF ファイルの /Info 辞書にメタデータを書き戻す
///
/// Rust の `PdfDocument` API を使って直接 `/Info` 辞書を操作する。
/// - `/Info` が既存 → インクリメンタル保存で差分追記（高速・安全）
/// - `/Info` がない（新規 PDF）→ 新規辞書を作成して通常保存
///
/// `save_with_options()` で書き出した **後** に呼ぶ。
pub fn copy_metadata_after_write(output: &str, metadata: &[(String, String)]) {
    if metadata.is_empty() {
        return;
    }
    // まず lopdf（増分保存）で書き、書けない入力だけ従来の MuPDF 実装へフォールバックする
    // （移行期間中の安全策）。
    let updates: Vec<(String, Option<String>)> = metadata
        .iter()
        .map(|(k, v)| (k.clone(), Some(v.clone())))
        .collect();
    if crate::backend::try_lopdf("metadata") {
        match write_info_lopdf(output, &updates) {
            Ok(()) => {
                eprintln!("[metadata] wrote {} keys to {output}", metadata.len());
                return;
            }
            Err(e) => {
                if crate::backend::abort_on_lopdf_failure("metadata", &e) {
                    return;
                }
            }
        }
    }
    copy_metadata_after_write_mupdf(output, metadata);
}

/// 従来の MuPDF 実装（lopdf 実装が失敗したときのフォールバック）。
fn copy_metadata_after_write_mupdf(output: &str, metadata: &[(String, String)]) {
    // まず /Info が存在するか確認
    let has_info = {
        use mupdf::pdf::PdfDocument;
        PdfDocument::open(output)
            .ok()
            .and_then(|doc| doc.trailer().ok())
            .and_then(|trailer| trailer.get_dict("Info").ok())
            .map(|opt| opt.is_some())
            .unwrap_or(false)
    };

    let result = if has_info {
        write_pdf_info(output, metadata)
    } else {
        write_pdf_info_new(output, metadata)
    };

    if let Err(e) = result {
        eprintln!("[metadata] write_pdf_info failed for {output}: {e}");
    }
}

/// PDF の /Info 辞書にメタデータを書き込んで保存する（Rust 実装）
///
/// incremental=true で差分追記するため、Windows でもファイルハンドル競合しない。
fn write_pdf_info(path: &str, metadata: &[(String, String)]) -> std::result::Result<(), String> {
    use mupdf::pdf::{PdfDocument, PdfObject, PdfWriteOptions};

    let doc = PdfDocument::open(path).map_err(|e| format!("open failed: {e}"))?;

    let trailer = doc.trailer().map_err(|e| format!("trailer failed: {e}"))?;

    let info_obj = trailer
        .get_dict("Info")
        .map_err(|e| format!("get Info failed: {e}"))?;

    let mut info = match info_obj {
        Some(obj) => obj
            .resolve()
            .map_err(|e| format!("resolve Info failed: {e}"))?
            .unwrap_or(obj),
        None => {
            eprintln!("[metadata] /Info dict not found in {path}, skipping");
            return Ok(());
        }
    };

    for (key, value) in metadata {
        let val_obj =
            PdfObject::new_string(value).map_err(|e| format!("new_string({key}) failed: {e}"))?;
        info.dict_put(key.as_str(), val_obj)
            .map_err(|e| format!("dict_put({key}) failed: {e}"))?;
    }

    // incremental=true: 差分追記なので既存ファイルを削除しない
    // → Windows でも PdfDocument がハンドルを保持したまま保存できる
    let mut opts = PdfWriteOptions::default();
    opts.set_incremental(true)
        .set_compress(true)
        .set_garbage_level(0)
        .set_clean(false);

    doc.save_with_options(path, opts)
        .map_err(|e| format!("save failed: {e}"))?;

    eprintln!("[metadata] wrote {} keys to {path}", metadata.len());
    Ok(())
}

/// /Info がない新規 PDF にメタデータを書き込む
///
/// 新規 /Info は incremental 保存で追加できないため通常保存を使う。
/// Windows でのファイルハンドル競合を避けるため、一時ファイルに保存後リネームする。
fn write_pdf_info_new(
    path: &str,
    metadata: &[(String, String)],
) -> std::result::Result<(), String> {
    use mupdf::pdf::{PdfDocument, PdfObject, PdfWriteOptions};

    // 一時ファイルのパスを決定（同ディレクトリに作成）
    let tmp_path = format!("{path}.kozou_tmp");

    let mut doc = PdfDocument::open(path).map_err(|e| format!("open failed: {e}"))?;

    let new_dict = doc
        .new_dict()
        .map_err(|e| format!("new_dict failed: {e}"))?;
    let info_ref = doc
        .add_object(&new_dict)
        .map_err(|e| format!("add_object failed: {e}"))?;

    {
        let mut trailer = doc.trailer().map_err(|e| format!("trailer failed: {e}"))?;
        trailer
            .dict_put("Info", info_ref.clone())
            .map_err(|e| format!("dict_put Info to trailer failed: {e}"))?;
    }

    let mut info = info_ref
        .resolve()
        .map_err(|e| format!("resolve failed: {e}"))?
        .ok_or_else(|| "resolved Info is null".to_string())?;

    for (key, value) in metadata {
        let val_obj =
            PdfObject::new_string(value).map_err(|e| format!("new_string({key}) failed: {e}"))?;
        info.dict_put(key.as_str(), val_obj)
            .map_err(|e| format!("dict_put({key}) failed: {e}"))?;
    }

    let mut opts = PdfWriteOptions::default();
    opts.set_incremental(false)
        .set_compress(true)
        .set_garbage_level(0)
        .set_clean(false);

    // 一時ファイルに保存（path ではなく tmp_path）
    doc.save_with_options(&tmp_path, opts)
        .map_err(|e| format!("save to tmp failed: {e}"))?;

    // doc を drop してファイルハンドルを解放してからリネーム
    drop(doc);

    // 一時ファイルを元のパスに移動（Windows でも上書き可能）
    std::fs::rename(&tmp_path, path).map_err(|e| {
        // rename が失敗した場合は一時ファイルを削除してエラーを返す
        let _ = std::fs::remove_file(&tmp_path);
        format!("rename tmp to {path} failed: {e}")
    })?;

    eprintln!(
        "[metadata] wrote {} keys to {path} (new Info)",
        metadata.len()
    );
    Ok(())
}

// ── 圧縮プリセット ────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
#[serde(rename_all = "snake_case")]
pub enum CompressPreset {
    /// 軽め: gc=1 — 最安全
    Light,
    /// 標準: gc=2 — デフォルト推奨
    Standard,
    /// 強め: gc=3 + sanitize — Standard より削減
    Aggressive,
    /// 最大: gc=3 + sanitize + clean — CJK等では注意
    Maximum,
}

impl CompressPreset {
    /// (compress_images, gc, clean, sanitize, do_subset, merge_fonts, object_stream)
    fn to_params(&self) -> (bool, i32, bool, bool, bool, bool, bool) {
        // (compress_images, gc, clean, sanitize, do_subset)
        // MuPDF 1.28: pdf_subset_fonts の挙動変化のため、
        //   デフォルトは subset=false で安全運転。
        //   明示的に font_subset=true を指定した場合のみ実行。
        match self {
            Self::Light => (false, 1, false, false, false, false, false),
            Self::Standard => (true, 2, false, false, false, false, false), // subset はデフォルト無効
            Self::Aggressive => (true, 2, false, true, false, false, false), // 同上
            Self::Maximum => (true, 3, true, true, false, false, false),    // 同上.clean
        }
    }
}

// ── リクエスト/レスポンス型 ───────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
pub struct CompressRequest {
    pub input: String,
    pub output: String,

    #[serde(default)]
    pub preset: Option<CompressPreset>,

    /// 画像を再圧縮するか (default: preset に従う)
    #[serde(default)]
    pub compress_images: Option<bool>,
    /// フォントストリームを圧縮するか (default: true)
    #[serde(default)]
    pub compress_fonts: Option<bool>,
    /// ガベージコレクションレベル 0-4 (default: preset に従う)
    #[serde(default)]
    pub garbage_level: Option<i32>,
    /// コンテンツストリームを再構築するか (default: preset に従う)
    #[serde(default)]
    pub clean: Option<bool>,
    /// ストリームを再解釈・再構築するか (default: preset に従う)
    #[serde(default)]
    pub sanitize: Option<bool>,
    /// フォントサブセット化を有効にするか (default: preset に従う)
    /// false にすると pdf_subset_fonts() をスキップする
    #[serde(default)]
    pub font_subset: Option<bool>,

    /// 全く参照されていないフォントオブジェクトを物理的に除去するか
    /// (renderパス相当の解析を行い、Resources辞書からパージする)
    //#[serde(default)]
    //pub purge_fonts: Option<bool>,

    #[serde(default)]
    pub merge_fonts: Option<bool>,

    #[serde(default)]
    pub object_stream: Option<bool>,

    /// CropBox 外を apply_redactions で物理的に削除するか (default: true)
    /// CropBox が無い（＝ MediaBox と同一）ページは自動的にスキップされる。
    /// トリム外領域を保持したい場合は false を指定する。
    #[serde(default)]
    pub redact_outside_crop: Option<bool>,

    /// redact_outside_crop 有効時、CropBox 外側に持たせる余白 (pt、上下左右共通)。
    /// 未指定時は `crop_cleanup::DEFAULT_REDACT_MARGIN_PT` (20pt) を使う。
    /// 下記の redact_margin_top/bottom/left/right が個別に指定されていれば
    /// そちらが優先され、指定の無い方向のみこの値にフォールバックする。
    #[serde(default)]
    pub redact_margin_pt: Option<f32>,

    /// 上方向の余白 (pt) を個別に指定する場合。未指定時は redact_margin_pt を使う。
    #[serde(default)]
    pub redact_margin_top: Option<f32>,
    /// 下方向の余白 (pt) を個別に指定する場合。未指定時は redact_margin_pt を使う。
    #[serde(default)]
    pub redact_margin_bottom: Option<f32>,
    /// 左方向の余白 (pt) を個別に指定する場合。未指定時は redact_margin_pt を使う。
    #[serde(default)]
    pub redact_margin_left: Option<f32>,
    /// 右方向の余白 (pt) を個別に指定する場合。未指定時は redact_margin_pt を使う。
    #[serde(default)]
    pub redact_margin_right: Option<f32>,

    /// 埋め込み画像を再圧縮する際の目標解像度 (DPI)。
    /// `compress_images` が有効な場合のみ適用され、ページ上での実表示サイズから
    /// 逆算した必要ピクセル数を上回る画像のみダウンサンプルする。
    /// 現状 DCTDecode(JPEG) と、8bpc の Gray/RGB/CMYK 生ビットマップ
    /// (FlateDecode/無フィルタ) に対応（Indexed/CCITT/JBIG2/JPX 等はスキップ）。
    /// 生ビットマップは表示サイズによらず常に JPEG 化される (元々ほぼ無圧縮のため)。
    /// 未指定時はダウンサンプルを行わない（従来通りの挙動）。
    #[serde(default)]
    pub image_dpi: Option<f32>,

    /// 埋め込み画像を再圧縮する際の JPEG 品質 (1-100)。
    /// `image_dpi` 指定時のみ意味を持つ。未指定時は 85。
    #[serde(default)]
    pub image_jpeg_quality: Option<u8>,

    /// 埋め込み画像のうち、ページ上で実際に見えている範囲だけを残して
    /// ピクセルデータを切り詰めるかどうか。クリップパスや Form の /BBox に
    /// よって画像の一部しか表示されていない (あるいは全く表示されていない)
    /// 場合に有効。`image_dpi` の指定有無に関わらず単独でも動作する
    /// (この場合 image_dpi によるダウンサンプルは行われない)。
    /// 回転・スキューを伴う配置や矩形以外のクリップ形状は安全側で対象外
    /// とし、元のまま保持する。未指定時は false (従来通りの挙動)。
    #[serde(default)]
    pub crop_to_visible_image_area: Option<bool>,

    /// 埋め込みの JPEG 画像 (DCTDecode) のうち、プログレッシブではないものを、無劣化で
    /// プログレッシブ化する (ハフマン表の最適化を含む。小さい方を採用)。画素は変わらない
    /// (デコードして一致を確かめる)。画像を再圧縮する設定 (image_dpi) の後に行うので、再圧縮で
    /// できた JPEG も対象になる。CMYK など対応しない JPEG は、そのまま残す。未指定時は false。
    #[serde(default)]
    pub jpeg_progressive: Option<bool>,
}

#[derive(Serialize)]
pub struct CompressResponse {
    pub ok: bool,
    pub input_bytes: u64,
    pub output_bytes: u64,
    /// 圧縮率 (0.0-1.0, 小さいほど圧縮効果大)
    pub ratio: f64,
    pub params_used: CompressParamsUsed,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Serialize)]
pub struct CompressParamsUsed {
    pub compress_images: bool,
    pub compress_fonts: bool,
    pub garbage_level: i32,
    pub clean: bool,
    pub sanitize: bool,
    pub merge_fonts: bool,
    pub object_stream: bool,
    /// CropBox 外を apply_redactions で物理的に削除したか
    /// (CropBox が無い/全ページ対象外だった場合は false)
    pub redact_outside_crop: bool,
    /// redact_outside_crop 実行時に使われた余白 (pt、上下左右)
    pub redact_margin_top: f32,
    pub redact_margin_bottom: f32,
    pub redact_margin_left: f32,
    pub redact_margin_right: f32,
    /// 未参照フォントの除去を実行したか
    /// pdf_subset_fonts() を実行したか
    pub font_subset: bool,
    /// Type3 等でサブセット化をスキップ/制限したか
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub subset_skipped: bool,
    /// 画像 DPI/JPEG品質指定によりダウンサンプル再圧縮された画像枚数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images_recompressed: Option<usize>,
}

/// JPEG 画像の無劣化プログレッシブ化 (feature "jpeg-optimize" が無いビルドでは Err)。
/// 戻り値: Some((最適化した枚数, 削減バイト数)) / 対象なしは None
#[cfg(feature = "jpeg-optimize")]
fn jpeg_progressive_pass(
    input: &str,
    output: &str,
) -> std::result::Result<Option<(usize, u64)>, String> {
    crate::jpeg_optimize::progressive_pdf_images(input, output)
        .map(|o| o.map(|s| (s.images, s.saved_bytes)))
}

#[cfg(not(feature = "jpeg-optimize"))]
fn jpeg_progressive_pass(
    input: &str,
    output: &str,
) -> std::result::Result<Option<(usize, u64)>, String> {
    let _ = (input, output);
    Err("this build has no JPEG optimizer (feature \"jpeg-optimize\")".to_string())
}

// ── compress(): メイン圧縮関数 ───────────────────────────────────────────────

/// PDF を圧縮する。
///
/// Standard/Aggressive/Maximum プリセットでは pdf_subset_fonts() を実行し、
/// 使われていないフォントグリフを除去する。テキスト・アウトラインは保持。
pub fn compress(req: &CompressRequest) -> Result<CompressResponse> {
    crate::engine_notice::notify_if_decrypted(&req.input);
    let preset = req.preset.as_ref().unwrap_or(&CompressPreset::Standard);
    let (
        preset_ci,
        preset_gc,
        preset_clean,
        preset_sanitize,
        preset_subset,
        preset_merge_fonts,
        preset_object_stream,
    ) = preset.to_params();

    let compress_images = req.compress_images.unwrap_or(preset_ci);
    let compress_fonts = req.compress_fonts.unwrap_or(true);
    let garbage_level = req.garbage_level.unwrap_or(preset_gc);
    let clean = req.clean.unwrap_or(preset_clean);
    let sanitize = req.sanitize.unwrap_or(preset_sanitize);
    let merge_fonts = req.merge_fonts.unwrap_or(preset_merge_fonts);
    let object_stream = req.object_stream.unwrap_or(preset_object_stream);
    let do_subset = req.font_subset.unwrap_or(preset_subset);
    //let do_purge = req.purge_fonts.unwrap_or(false);

    // object_stream (クロスリファレンスストリーム/オブジェクトストリーム) は
    // MuPDF の書き出し内部で gather_to_objstms() によりオブジェクトを
    // まとめ直すが、その前提となるオブジェクトの再採番 (renumberobjs) は
    // garbage_level >= 2 のときしか行われない (MuPDF pdf-write.c)。
    // garbage_level 0/1 のまま object_stream を有効にすると、再採番されて
    // いない状態のオブジェクトを objstm へ詰め込もうとして内部状態が不整合
    // になり、MuPDF 側でエラー/クラッシュする。ここで先に弾いて分かりやすい
    // エラーメッセージを返す。
    if object_stream && garbage_level < 2 {
        return Err(CoreError::InvalidArg(format!(
            "object_stream を有効にする場合は garbage_level を 2 以上にしてください (現在: {garbage_level})。\
             Light プリセット (garbage_level=1) と object_stream の組み合わせは MuPDF の制約によりサポートされません。"
        )));
    }

    // 処理の対象となる入力を保持する変数
    let mut current_input = req.input.clone();
    // 一時ファイルのパス（パージ用）
    //let temp_purge_path = format!("{}.purge.tmp", req.output);

    // 0. (デフォルト有効) CropBox 外を redaction で物理的に削除
    //    早期 return (?) を含むどの経路でも一時ファイルを掃除できるよう、
    //    Drop で削除する簡易ガードを使う。
    struct TempFileGuard(Option<String>);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            if let Some(p) = self.0.take() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    let redact_margin_uniform = req
        .redact_margin_pt
        .unwrap_or(crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT)
        .max(0.0);
    let redact_margins = crate::crop_cleanup::RedactMargins {
        top: req
            .redact_margin_top
            .unwrap_or(redact_margin_uniform)
            .max(0.0),
        bottom: req
            .redact_margin_bottom
            .unwrap_or(redact_margin_uniform)
            .max(0.0),
        left: req
            .redact_margin_left
            .unwrap_or(redact_margin_uniform)
            .max(0.0),
        right: req
            .redact_margin_right
            .unwrap_or(redact_margin_uniform)
            .max(0.0),
    };

    let mut redact_applied = false;
    let _redact_guard: TempFileGuard = {
        let redact_outside_crop = req.redact_outside_crop.unwrap_or(true);
        if redact_outside_crop {
            let redact_tmp = kozou_tmp_unique_path("redact", "pdf")
                .to_string_lossy()
                .into_owned();
            match crate::crop_cleanup::redact_outside_cropbox(
                &current_input,
                &redact_tmp,
                Some(redact_margins),
            ) {
                Ok(stats) if stats.pages_redacted > 0 => {
                    if stats.pages_unsupported > 0 {
                        eprintln!(
                            "[compress] redact_outside_crop warning: {} page(s) were left unchanged (cannot be processed safely)",
                            stats.pages_unsupported
                        );
                    }
                    eprintln!(
                        "[compress] redact_outside_crop: {}/{} pages redacted (margins top={} bottom={} left={} right={})",
                        stats.pages_redacted,
                        stats.pages_total,
                        redact_margins.top,
                        redact_margins.bottom,
                        redact_margins.left,
                        redact_margins.right
                    );
                    current_input = redact_tmp.clone();
                    redact_applied = true;
                    TempFileGuard(Some(redact_tmp))
                }
                Ok(_) => {
                    // CropBox が無い/全ページ対象外、または CropBox の外に取り除けるものが無かった
                    eprintln!(
                        "[compress] redact_outside_crop: no page changed (no CropBox, or nothing outside CropBox+margin)"
                    );
                    TempFileGuard(None)
                }
                Err(e) => {
                    eprintln!("[compress] redact_outside_crop warning (skipped): {e}");
                    TempFileGuard(None)
                }
            }
        } else {
            TempFileGuard(None)
        }
    };

    // 0.5 (オプション) 画像の DPI/JPEG品質を指定してダウンサンプル再圧縮、
    //     および/または実表示範囲外のピクセルクロップを行う。
    //     image_dpi または crop_to_visible_image_area のどちらかが
    //     指定されていれば実行する。
    //     以前は compress_images (プリセット由来のフラグ、フロントエンドは
    //     明示的に送っていないためプリセットのデフォルト値に落ちる) が
    //     false のプリセット(例: Light)だと、DPIチェックボックスをONに
    //     しても無条件でスキップされてしまう不具合があったため、
    //     image_dpi 自体をユーザーが明示指定した意思として独立させた。
    let mut images_recompressed: usize = 0;
    let crop_to_visible = req.crop_to_visible_image_area.unwrap_or(false);
    let _image_recompress_guard: TempFileGuard = {
        if req.image_dpi.is_some() || crop_to_visible {
            let target_dpi = req.image_dpi.unwrap_or(0.0);
            let quality = req.image_jpeg_quality.unwrap_or(85).clamp(1, 100);
            let recompress_tmp = kozou_tmp_unique_path("imgdpi", "pdf")
                .to_string_lossy()
                .into_owned();
            let recompress_res = crate::image_recompress::recompress_images(
                &current_input,
                &recompress_tmp,
                target_dpi,
                quality,
                crop_to_visible,
            );
            // この処理は lopdf だけで行い、MuPDF の代替実装は無い (バックエンドの指定に関わらず
            // 実行される)。適用できなかったことは、MuPDF へのフォールバックとは別に通知する。
            // 設計上の対象外 (未対応の画像形式など) は通知しない。
            match &recompress_res {
                Ok(stats) => {
                    if let Some(reason) = stats.notice_reason() {
                        crate::engine_notice::report_image_opt(
                            crate::engine_notice::OP_IMAGE_OPT_PARTIAL,
                            Some(req.input.as_str()),
                            &reason,
                        );
                    }
                }
                Err(e) => crate::engine_notice::report_image_opt(
                    crate::engine_notice::OP_IMAGE_OPT_FAILED,
                    Some(req.input.as_str()),
                    e,
                ),
            }
            match recompress_res {
                Ok(stats)
                    if stats.images_recompressed > 0
                        || stats.images_cropped > 0
                        || stats.images_stubbed > 0
                        || stats.xobjects_pruned > 0 =>
                {
                    eprintln!(
                        "[compress] image_dpi/crop: {} downsampled, {} cropped, {} stubbed, {} unused xobject refs dropped (target_dpi={target_dpi}, q{quality})",
                        stats.images_recompressed,
                        stats.images_cropped,
                        stats.images_stubbed,
                        stats.xobjects_pruned
                    );
                    current_input = recompress_tmp.clone();
                    images_recompressed = stats.images_recompressed;
                    TempFileGuard(Some(recompress_tmp))
                }
                Ok(_) => TempFileGuard(None), // 対象画像なし
                Err(e) => {
                    eprintln!("[compress] image_dpi/crop warning (skipped): {e}");
                    TempFileGuard(None)
                }
            }
        } else {
            TempFileGuard(None)
        }
    };

    // 0.6 redact_outside_crop (Pixels 方式) は交差した画像を生ピクセルの
    //     ままページに書き戻す。MuPDF 書き出しの compress/compress_images
    //     オプションは対象ストリームを Flate でラップするだけで、実際に
    //     JPEG 等へ再エンコードするわけではないため、これだけでは元の
    //     DCTDecode 相当のサイズには戻らない（do_compress が真の場合、
    //     compress_images の有無に関わらず既に Flate ラップ自体はされて
    //     しまうため、そこを弄っても効果がない）。
    //
    //     0.5 で image_dpi (target_dpi > 0) が指定されていれば、生ビット
    //     マップは常に JPEG 化される（recompress_images 内のルール）ため
    //     ここでは何もしなくてよい。crop_to_visible だけが指定されていた
    //     場合は 0.5 は「クロップのみ」で早期リターンし、JPEG 化まではしない
    //     ため、ここが唯一の再圧縮チャンスになる。image_dpi・crop_to_visible
    //     ともに未指定なら 0.5 自体がスキップされるので、なおさらここが必要。
    //
    //     したがって「redact_applied かつ 0.5 が既に JPEG 化まで終えている
    //     わけではない場合」だけ実行する。0.5 の後に置くのは、
    //     crop_to_visible が先に画像を必要範囲まで縮めてから JPEG 化した方が、
    //     常にフルネイティブ解像度でエンコードしてから後で捨てるより無駄が
    //     ないため。
    let redact_raw_already_handled_by_0_5 = req.image_dpi.map(|d| d > 0.0).unwrap_or(false);
    let _redact_image_fix_guard: TempFileGuard = {
        if redact_applied && !redact_raw_already_handled_by_0_5 {
            let quality = req.image_jpeg_quality.unwrap_or(85).clamp(1, 100);
            let fix_tmp = kozou_tmp_unique_path("redactimg", "pdf")
                .to_string_lossy()
                .into_owned();
            match crate::image_recompress::recompress_raw_images_native(
                &current_input,
                &fix_tmp,
                quality,
            ) {
                Ok(stats) if stats.images_recompressed > 0 => {
                    eprintln!(
                        "[compress] redact_outside_crop: {} raw image(s) re-encoded to JPEG (q{quality})",
                        stats.images_recompressed
                    );
                    current_input = fix_tmp.clone();
                    TempFileGuard(Some(fix_tmp))
                }
                Ok(_) => TempFileGuard(None), // 生ピクセル画像なし
                Err(e) => {
                    eprintln!(
                        "[compress] redact_outside_crop: raw image re-encode warning (skipped): {e}"
                    );
                    TempFileGuard(None)
                }
            }
        } else {
            TempFileGuard(None)
        }
    };

    // 0.7 (オプション) JPEG 画像の無劣化プログレッシブ化 (jpeg_progressive)。
    //     0.5 / 0.6 の後に置くのは、それらが作った JPEG も対象にするため。
    //     画素は不変なので、後段 (MuPDF の書き出し) は DCTDecode のストリームをそのまま通す。
    let jpeg_progressive = req.jpeg_progressive.unwrap_or(false);
    let _jpeg_progressive_guard: TempFileGuard = {
        if jpeg_progressive {
            let tmp = kozou_tmp_unique_path("jpegprog", "pdf")
                .to_string_lossy()
                .into_owned();
            match jpeg_progressive_pass(&current_input, &tmp) {
                Ok(Some((n, saved))) => {
                    eprintln!(
                        "[compress] jpeg_progressive: {n} image(s) losslessly optimized (-{saved} bytes of image data)"
                    );
                    current_input = tmp.clone();
                    TempFileGuard(Some(tmp))
                }
                Ok(None) => TempFileGuard(None), // 対象の JPEG なし (プログレッシブ済み・対応外)
                Err(e) => {
                    eprintln!("[compress] jpeg_progressive warning (skipped): {e}");
                    TempFileGuard(None)
                }
            }
        } else {
            TempFileGuard(None)
        }
    };

    // 1. (オプション) 未参照リソースのパージ
    //if do_purge {
    //    execute_font_purge_pass(&current_input, &temp_purge_path)?;
    //    current_input = temp_purge_path.clone();
    //}

    // サブセット化は、まず lopdf で試す (TrueType の CID フォントだけの PDF のとき)。
    // 使えないときは、理由を通知して MuPDF 実装へフォールバックする。
    let lopdf_subset = if do_subset {
        let params = crate::compress_lopdf::Params {
            compress_images,
            compress_fonts,
            garbage_level,
            clean,
            sanitize,
            merge_fonts,
            object_stream,
            font_subset: true,
            lenient: crate::backend::no_fallback(),
        };
        try_lopdf_compress("compress_subset", &current_input, &req.output, params)?
    } else {
        None
    };
    let result_res: Result<CompressResponse> = if let Some(mut r) = lopdf_subset {
        r.params_used.redact_outside_crop = redact_applied;
        r.params_used.redact_margin_top = redact_margins.top;
        r.params_used.redact_margin_bottom = redact_margins.bottom;
        r.params_used.redact_margin_left = redact_margins.left;
        r.params_used.redact_margin_right = redact_margins.right;
        r.params_used.images_recompressed = if images_recompressed > 0 {
            Some(images_recompressed)
        } else {
            None
        };
        Ok(r)
    } else if do_subset {
        // フォントサブセット化パス (MuPDF): font_subset::subset_and_write を呼ぶ。
        // lopdf で処理できなかった理由は、上の try_lopdf_compress が通知済み
        let result = crate::font_subset::subset_and_write(
            &current_input,
            &req.output,
            garbage_level,
            clean,
            sanitize,
            compress_images,
            compress_fonts,
        )?;

        let ratio = safe_ratio(result.input_bytes, result.output_bytes);

        let mut warnings: Vec<String> = Vec::new();
        if result.fell_back {
            warnings.push(format!(
                "Type3フォントのため gc={} に制限しました (指定値={garbage_level})。",
                result.effective_gc
            ));
        }
        if !result.subset_applied {
            warnings.push("Type3フォントのためサブセット化をスキップしました。".into());
        }
        // サイズ増加警告は、current_input が redact/image_dpi 前処理の一時
        // ファイルに差し替わっている可能性があり、ここで result.input_bytes を
        // 使うと本来の入力ファイルではなく一時ファイル基準の誤った判定に
        // なりうる。関数末尾で真の req.input サイズを使って一括判定する。

        Ok(CompressResponse {
            ok: true,
            input_bytes: result.input_bytes,
            output_bytes: result.output_bytes,
            ratio,
            params_used: CompressParamsUsed {
                compress_images,
                compress_fonts,
                garbage_level: result.effective_gc,
                clean: result.effective_clean,
                sanitize: result.effective_sanitize,
                font_subset: result.subset_applied,
                merge_fonts,
                object_stream,
                redact_outside_crop: redact_applied,
                redact_margin_top: redact_margins.top,
                redact_margin_bottom: redact_margins.bottom,
                redact_margin_left: redact_margins.left,
                redact_margin_right: redact_margins.right,
                subset_skipped: false,
                //subset_skipped: result.fell_back || !result.subset_applied,
                images_recompressed: if images_recompressed > 0 {
                    Some(images_recompressed)
                } else {
                    None
                },
            },
            warning: if warnings.is_empty() {
                None
            } else {
                Some(warnings.join(" "))
            },
        })
    } else {
        // サブセット化なし: PdfWriteOptions のみで圧縮
        let mut resp = safe_compress_only(
            &current_input,
            &req.output,
            compress_images,
            compress_fonts,
            garbage_level,
            clean,
            sanitize,
            merge_fonts,
            object_stream,
        );
        if let Ok(ref mut r) = resp {
            r.params_used.redact_outside_crop = redact_applied;
            r.params_used.redact_margin_top = redact_margins.top;
            r.params_used.redact_margin_bottom = redact_margins.bottom;
            r.params_used.redact_margin_left = redact_margins.left;
            r.params_used.redact_margin_right = redact_margins.right;
            r.params_used.images_recompressed = if images_recompressed > 0 {
                Some(images_recompressed)
            } else {
                None
            };
        }
        resp
    };

    //if do_purge && std::path::Path::new(&temp_purge_path).exists() {
    // let _ = std::fs::remove_file(&temp_purge_path);
    //}

    // redact_outside_crop / image_dpi の前処理を挟むと current_input が一時
    // ファイルに差し替わり、各圧縮パスが input_bytes をその一時ファイルの
    // サイズで計算してしまう。結果画面に表示する「元のファイルサイズ」・
    // 圧縮率・サイズ増加警告は、常に req.input（本来の入力ファイル）基準に
    // 補正してから決定する。
    result_res.map(|mut r| {
        if let Ok(meta) = std::fs::metadata(&req.input) {
            let true_input_bytes = meta.len();
            if r.input_bytes != true_input_bytes {
                r.input_bytes = true_input_bytes;
                r.ratio = safe_ratio(r.input_bytes, r.output_bytes);
            }
        }
        if let Some(w) = size_increased_warning(r.input_bytes, r.output_bytes) {
            r.warning = Some(match r.warning {
                Some(existing) if !existing.is_empty() => format!("{existing} {w}"),
                _ => w,
            });
        }
        r
    })
}

// compress.rs
/*
fn execute_font_purge_pass(input: &str, output: &str) -> Result<()> {
    unsafe {
        // もし kozou_new_context で落ちるなら、ここで NULL ではなく
        // 適切なアロケータを渡しているか再確認が必要です。
        // 一旦、既存のコンテキスト作成関数を信じますが、
        // 戻り値が NULL でないことを厳格にチェックしてください。
        let ctx = kozou_new_context();
        if ctx.is_null() {
            return Err(CoreError::Internal("MuPDF context creation failed".into()));
        }

        let mut res = FfiResult::default();
        let c_input = CString::new(input).unwrap();
        let c_output = CString::new(output).unwrap();

        // 1. PDFドキュメントを読み込む (重要)
        // 引数: ctx, 入力パスのCポインタ
        let pdf = ffi::pdf_open_document(ctx, c_input.as_ptr());
        if pdf.is_null() {
            ffi::fz_drop_context(ctx);
            return Err(CoreError::Internal("Failed to open PDF for purging".into()));
        }

        purge_unused_fonts(ctx, pdf);

        // 2. 書き出しオプションの設定
        // パージした結果を temp_purge_path (c_output) に書き出す
        // ffi::pdf_write_options::default() が使えないため、
        let mut opts: ffi::pdf_write_options = std::mem::zeroed();
        opts.do_garbage = 2; // これでパージしたフォントを物理削除
        opts.do_compress = 0;
        opts.do_clean = 0; // 重要: 0
        opts.do_sanitize = 0; // 重要: 0

        // ここで物理ファイルが作成されます
        kozou_pdf_save_document(ctx, pdf, c_output.as_ptr(), &opts, &mut res);

        // 3. 後始末
        ffi::pdf_drop_document(ctx, pdf);
        ffi::fz_drop_context(ctx);

        if res.ok == 0 {
            return Err(CoreError::MuPdf(res.to_string()));
        }
    }
    Ok(())
}
*/
/*
fn execute_font_purge_pass(input: &str, output: &str) -> Result<()> {
    unsafe {
        // コンテキストの作成 (これは try/catch の外でOK)
        let ctx = kozou_new_context();
        if ctx.is_null() {
            return Err(CoreError::MuPdf("Failed to create context".into()));
        }

        let mut res = FfiResult::default();
        let c_input = CString::new(input).map_err(|e| CoreError::Internal(e.to_string()))?;
        let c_output = CString::new(output).map_err(|e| CoreError::Internal(e.to_string()))?;

        // C 側の「全部入り」関数を呼ぶ
//        kozou_pdf_purge_and_save(ctx, c_input.as_ptr(), c_output.as_ptr(), &mut res);
        ffi::kozou_pdf_render_scan_and_purge(ctx, pdf, c_output.as_ptr(), &mut res);
        // コンテキストの破棄
        ffi::fz_drop_context(ctx);

        // 結果の判定
        if res.ok == 0 {
            // ここで "cannot open..." というメッセージが返ってくるはず
            return Err(CoreError::MuPdf(res.to_string()));
        }
    }
    Ok(())
}
*/
/*
fn execute_font_purge_pass(input: &str, output: &str) -> Result<()> {
    unsafe {
        // コンテキスト作成時に NULL ではなく空文字を渡してみる（MuPDFのバージョンチェック対策）
        let ctx = kozou_new_context();

        if ctx.is_null() {
            return Err(CoreError::MuPdf("Failed to create context".into()));
        }
        ffi::fz_register_document_handlers(ctx);

        let c_input = CString::new(input).map_err(|e| CoreError::Internal(e.to_string()))?;
        let c_output = CString::new(output).map_err(|e| CoreError::Internal(e.to_string()))?;

        // ゼロ初期化ではなく、Default値を持った構造体を用意する（FfiResultなど）
        let mut res = FfiResult::default();

        let doc = ffi::fz_open_document(ctx, c_input.as_ptr());
        if doc.is_null() {
            ffi::fz_drop_context(ctx);
            return Err(CoreError::MuPdf("Failed to open document".into()));
        }

        let pdf = ffi::pdf_document_from_fz_document(ctx, doc);
        if pdf.is_null() {
            ffi::fz_drop_document(ctx, doc);
            ffi::fz_drop_context(ctx);
            return Err(CoreError::MuPdf("Not a PDF".into()));
        }

        // パージ実行
        kozou_pdf_purge_unused_fonts(ctx, pdf, &mut res);

        // pdf_write_options の初期化をより確実に
        // zeroed() の後に必ず default 設定関数を呼ぶ
        let mut opts: ffi::pdf_write_options = std::mem::zeroed();
        kozou_pdf_default_write_options(&mut opts);

        opts.do_garbage = 2;

        if res.ok != 0 {
             kozou_pdf_save_document(ctx, pdf, c_output.as_ptr(), &opts, &mut res);
        }

        ffi::fz_drop_document(ctx, doc);
        ffi::fz_drop_context(ctx);

        if res.ok == 0 {
            return Err(CoreError::MuPdf(res.to_string()));
        }
    }
    Ok(())
}
*/

/// サブセット化なしの通常圧縮 (Light プリセット or font_subset=false 時)
/// 通常の圧縮 (フォントサブセット化なし)。
/// まず lopdf 実装 (compress_lopdf) を試し、未対応の指定 (merge_fonts)・
/// 暗号化・lopdf が読めない入力のときだけ MuPDF 実装へフォールバックする
/// (フォールバックは GUI へ通知する)。backend の設定は backend.rs を参照。
#[allow(clippy::too_many_arguments)]
fn safe_compress_only(
    input: &str,
    output: &str,
    compress_images: bool,
    compress_fonts: bool,
    gc: i32,
    clean: bool,
    sanitize: bool,
    merge_fonts: bool,
    object_stream: bool,
) -> Result<CompressResponse> {
    let params = crate::compress_lopdf::Params {
        compress_images,
        compress_fonts,
        garbage_level: gc,
        clean,
        sanitize,
        merge_fonts,
        object_stream,
        font_subset: false,
        lenient: crate::backend::no_fallback(),
    };
    if let Some(resp) = try_lopdf_compress("compress", input, output, params)? {
        return Ok(resp);
    }
    safe_compress_only_mupdf(
        input,
        output,
        compress_images,
        compress_fonts,
        gc,
        clean,
        sanitize,
        merge_fonts,
        object_stream,
    )
}

/// lopdf 実装で圧縮する (`params.font_subset` ならサブセット化も行う)。
/// lopdf 実装を使わない指定 (backend=mupdf)、または使えないとき (Unsupported など。通知する) は
/// Ok(None) を返し、呼び出し側が MuPDF 実装へフォールバックする。backend=lopdf で失敗したときは Err。
/// `op` は、通知に使う処理名 (clean / sanitize / サブセット化が原因なら、それに応じた名前になる)。
fn try_lopdf_compress(
    op: &'static str,
    input: &str,
    output: &str,
    params: crate::compress_lopdf::Params,
) -> Result<Option<CompressResponse>> {
    if !crate::backend::try_lopdf(op) {
        return Ok(None);
    }
    match crate::compress_lopdf::compress_with_lopdf(input, output, &params) {
        Ok(stats) => {
            eprintln!(
                "[{op}] lopdf: {} unused object(s) dropped, {} duplicate stream(s) merged, {} stream(s) compressed, {} content stream(s) cleaned, {} resource dict(s) pruned, {} op(s) sanitized, {} font(s) subset ({} byte(s) saved), {} content part(s) and {} font(s) kept as is{}",
                stats.pruned_objects,
                stats.merged_streams,
                stats.compressed_streams,
                stats.cleaned_streams,
                stats.cleaned_resources,
                stats.sanitized_ops,
                stats.subset_fonts,
                stats.subset_bytes_saved,
                stats.kept_content_parts,
                stats.kept_fonts,
                if stats.skipped_merge_fonts {
                    " (merge_fonts skipped)"
                } else {
                    ""
                }
            );
            let ib = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
            let ob = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
            Ok(Some(CompressResponse {
                ok: true,
                input_bytes: ib,
                output_bytes: ob,
                ratio: safe_ratio(ib, ob),
                params_used: CompressParamsUsed {
                    compress_images: params.compress_images,
                    compress_fonts: params.compress_fonts,
                    garbage_level: params.garbage_level,
                    clean: params.clean,
                    sanitize: params.sanitize,
                    merge_fonts: params.merge_fonts,
                    object_stream: params.object_stream,
                    redact_outside_crop: false,
                    redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    font_subset: params.font_subset,
                    subset_skipped: false,
                    images_recompressed: None,
                },
                warning: None, // サイズ増加警告は compress() 末尾で真の入力サイズを使って一括判定する
            }))
        }
        Err(e) => {
            // clean / sanitize / サブセット化が原因のときは、通知にそう分かる処理名を使う
            // (理由にも "lopdf clean:" などが付く)
            let op = crate::compress_lopdf::content_rewrite_op(&e).unwrap_or(op);
            if crate::backend::abort_or_notify_fallback(op, input, &e) {
                return Err(e);
            }
            Ok(None)
        }
    }
}

/// 従来の MuPDF 実装（lopdf 実装が使えないときのフォールバック）。
#[allow(clippy::too_many_arguments)]
fn safe_compress_only_mupdf(
    input: &str,
    output: &str,
    compress_images: bool,
    compress_fonts: bool,
    gc: i32,
    clean: bool,
    sanitize: bool,
    merge_fonts: bool,
    object_stream: bool,
) -> Result<CompressResponse> {
    use mupdf::pdf::PdfDocument;

    // メタデータを事前に収集（圧縮処理で /Info が失われる場合に備える）
    let metadata = collect_metadata(input);

    let doc = PdfDocument::open(input).map_err(|e| CoreError::MuPdf(e.to_string()))?;

    let mut opts = mupdf::pdf::PdfWriteOptions::default();
    // MuPDF 1.28: set_compress_fonts は廃止 (compress=true で自動的にフォントも圧縮)
    opts.set_compress(true)
        .set_decompress(false)
        .set_compress_images(compress_images)
        .set_garbage_level(gc)
        .set_clean(clean)
        .set_sanitize(sanitize);

    /*
        unsafe {
            let raw_ptr = &mut opts as *mut PdfWriteOptions as *mut mupdf_sys::pdf_write_options;
            enable_objstms(raw_ptr);
        }
    */
    unsafe {
        // 1. PdfDocument は *mut pdf_document へキャスト可能なはずです
        // (NonNull<pdf_document> が唯一のフィールドであれば、構造体そのもののアドレスがそれです)
        let doc_ptr: *mut mupdf_sys::pdf_document =
            *(&doc as *const _ as *const *mut mupdf_sys::pdf_document);

        // 2. 最も重要な「コンテキスト」の取得
        // mupdf_sys ではなく、mupdf クレートが提供している context() 関数などを探してください。
        // もし見当たらない場合は、PdfDocument が開かれた際のコンテキストを共有する必要があります。
        // 多くの MuPDF ラッパーでは、fz_context はスレッドローカルかグローバルに保持されています。
        let ctx = kozou_new_context();
        if ctx.is_null() {
            return Err(CoreError::Internal("MuPDF context creation failed".into()));
        }

        if merge_fonts && !doc_ptr.is_null() && !ctx.is_null() {
            merge_duplicate_fonts(ctx, doc_ptr);
        }

        // 3. 保存オプション (Garbage 5 で重複フォントを物理削除)
        //let mut opts = PdfWriteOptions::default();
        //opts.set_garbage_level(5);
        //opts.set_compress(true);

        // Object Streams 有効化
        if object_stream {
            let raw_opts_ptr = &mut opts as *mut _ as *mut mupdf_sys::pdf_write_options;
            enable_objstms(raw_opts_ptr);
        }

        //   doc.save_with_options(output_path, opts)?;
    }

    // let mut raw_options = unsafe { std::mem::transmute::<PdfWriteOptions, mupdf_sys::pdf_write_options>(options) };
    //raw_options.do_use_objstms = 1; // これが GS の Metadata Stream: yes に相当する
    //
    doc.save_with_options(output, opts)
        .map_err(|e| CoreError::MuPdf(e.to_string()))?;

    // メタデータを書き戻す（gc 処理で /Info が消えた場合に復元）
    copy_metadata_after_write(output, &metadata);

    let ib = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    let ob = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);

    Ok(CompressResponse {
        ok: true,
        input_bytes: ib,
        output_bytes: ob,
        ratio: safe_ratio(ib, ob),
        params_used: CompressParamsUsed {
            compress_images,
            compress_fonts,
            garbage_level: gc,
            clean,
            sanitize,
            merge_fonts,
            object_stream,
            redact_outside_crop: false,
            redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            font_subset: false,
            subset_skipped: false,
            images_recompressed: None,
        },
        warning: None, // サイズ増加警告は compress() 末尾で真の入力サイズを使って一括判定する
    })
}

// ── rewrite(): DocumentWriter 再描画パス (上級向け) ─────────────────────────

#[derive(Debug, Default)]
pub struct RewriteFallbackParams {
    pub garbage_level: Option<i32>,
    pub clean: bool,
    pub sanitize: bool,
    pub compress_images: Option<bool>,
    pub compress_fonts: Option<bool>,
    pub merge_fonts: Option<bool>,
    pub object_stream: Option<bool>,
    /// Type3 フォント検出時のラスタライズ DPI（None = 150dpi）
    pub rasterize_dpi: Option<f32>,
    /// Type3 フォント検出時の JPEG 品質（None = 85）
    pub rasterize_quality: Option<i32>,
}

/// DocumentWriter + page.run() による PDF 再書き出し
///
/// # 処理の優先順位
/// 1. TrueType のみ含む PDF → DocumentWriter で再描画 (高圧縮)
/// 2. Type1/CIDFont を含む PDF → font_subset FFI パス
/// 3. Type3 を含む PDF → 通常圧縮フォールバック
pub fn rewrite(
    input: &str,
    output: &str,
    options: &str,
    fallback: &RewriteFallbackParams,
) -> Result<CompressResponse> {
    use mupdf::DocumentWriter;

    crate::backend::note_mupdf_only(
        "rewrite",
        input,
        "rewrite (DocumentWriter) has no lopdf implementation",
    );
    let unsafe_fonts = detect_rewrite_unsafe_fonts(input);

    match unsafe_fonts {
        None => {
            // TrueType のみ — DocumentWriter + page.run()
            // メタデータを事前に収集（DocumentWriter は /Info を引き継がない）
            let metadata = collect_metadata(input);

            let doc = mupdf::Document::open(input).map_err(|e| CoreError::MuPdf(e.to_string()))?;
            let page_count = doc
                .page_count()
                .map_err(|e| CoreError::MuPdf(e.to_string()))?;
            // MuPDF 1.28: compress-fonts オプションは廃止されたので除去
            let options_filtered = filter_obsolete_options(options);
            let mut writer = DocumentWriter::new(output, "pdf", &options_filtered)
                .map_err(|e| CoreError::MuPdf(e.to_string()))?;
            let identity = mupdf::Matrix::IDENTITY;
            for i in 0..page_count {
                let page = doc
                    .load_page(i)
                    .map_err(|e| CoreError::MuPdf(e.to_string()))?;
                let bounds = page.bounds().map_err(|e| CoreError::MuPdf(e.to_string()))?;
                let dev = writer
                    .begin_page(bounds)
                    .map_err(|e| CoreError::MuPdf(e.to_string()))?;
                page.run(&dev, &identity)
                    .map_err(|e| CoreError::MuPdf(e.to_string()))?;
                writer
                    .end_page(dev)
                    .map_err(|e| CoreError::MuPdf(e.to_string()))?;
            }
            drop(writer);

            // DocumentWriter は /Info を引き継がないため、ここで書き戻す
            copy_metadata_after_write(output, &metadata);

            let ib = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
            let ob = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
            let gc = parse_rewrite_opt_i32(options, "garbage").unwrap_or(2);
            let clean = parse_rewrite_opt_bool(options, "clean").unwrap_or(false);
            let sanitize = parse_rewrite_opt_bool(options, "sanitize").unwrap_or(false);
            let ci = parse_rewrite_opt_bool(options, "compress-images").unwrap_or(true);
            let cf = parse_rewrite_opt_bool(options, "compress-fonts").unwrap_or(true);
            let merge_fonts = parse_rewrite_opt_bool(options, "merge_fonts").unwrap_or(true);
            let object_stream = parse_rewrite_opt_bool(options, "object_stream").unwrap_or(true);

            Ok(CompressResponse {
                ok: true,
                input_bytes: ib,
                output_bytes: ob,
                ratio: safe_ratio(ib, ob),
                params_used: CompressParamsUsed {
                    compress_images: ci,
                    compress_fonts: cf,
                    garbage_level: gc,
                    clean,
                    sanitize,
                    font_subset: false,
                    subset_skipped: false,
                    merge_fonts,
                    object_stream,
                    redact_outside_crop: false,
                    redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    images_recompressed: None,
                },
                warning: size_increased_warning(ib, ob),
            })
        }

        Some(reason) if !reason.contains("Type3") => {
            // Type1/CIDFont → font_subset FFI
            eprintln!("[rewrite] non-TrueType ({reason}) → font_subset FFI");
            let gc = fallback.garbage_level.unwrap_or(2);
            let merge_fonts = fallback.merge_fonts.unwrap_or(false);
            let object_stream = fallback.object_stream.unwrap_or(false);
            let result = crate::font_subset::subset_and_write(
                input,
                output,
                gc,
                fallback.clean,
                fallback.sanitize,
                fallback.compress_images.unwrap_or(true),
                fallback.compress_fonts.unwrap_or(true),
            )?;
            let ratio = safe_ratio(result.input_bytes, result.output_bytes);
            let mut warns = vec![format!(
                "{reason} のため font_subset FFI パスを使用しました。"
            )];
            if result.fell_back {
                warns.push(format!("gc={} に制限 (指定={gc})。", result.effective_gc));
            }
            if let Some(w) = size_increased_warning(result.input_bytes, result.output_bytes) {
                warns.push(w);
            }
            Ok(CompressResponse {
                ok: true,
                input_bytes: result.input_bytes,
                output_bytes: result.output_bytes,
                ratio,
                params_used: CompressParamsUsed {
                    compress_images: fallback.compress_images.unwrap_or(true),
                    compress_fonts: fallback.compress_fonts.unwrap_or(true),
                    garbage_level: result.effective_gc,
                    clean: result.effective_clean,
                    sanitize: result.effective_sanitize,
                    font_subset: result.subset_applied,
                    subset_skipped: result.fell_back,
                    merge_fonts,
                    object_stream,
                    redact_outside_crop: false,
                    redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
                    images_recompressed: None,
                },
                warning: Some(warns.join(" ")),
            })
        }

        Some(reason) => {
            // Type3 → graft 方式で全オブジェクトを保持しながら圧縮
            // pdf_graft_mapped_object: Type3 CharProcs を含む全参照オブジェクトを移植
            // gc は 0-2 に制限（3以上はフォント統合で Type3 破壊リスク）
            eprintln!("[rewrite] Type3 detected ({reason}) → compress_preserving_type3");

            let gc = fallback.garbage_level.unwrap_or(2).clamp(0, 2);
            let ci = fallback.compress_images.unwrap_or(true);

            match compress_preserving_type3(input, output, gc, ci) {
                Ok(mut resp) => {
                    let mut warns = vec![format!(
                        "Type3 フォントを含むため graft 方式で圧縮しました（gc={gc}）。"
                    )];
                    if let Some(w) = size_increased_warning(resp.input_bytes, resp.output_bytes) {
                        warns.push(w);
                    }
                    resp.warning = Some(warns.join(" "));
                    Ok(resp)
                }
                Err(e) => {
                    eprintln!("[rewrite] compress_preserving_type3 failed ({e}) → safe fallback");
                    rewrite_safe_fallback(input, output, Some(reason), fallback)
                }
            }
        }
    }
}

fn rewrite_safe_fallback(
    input: &str,
    output: &str,
    reason: Option<String>,
    p: &RewriteFallbackParams,
) -> Result<CompressResponse> {
    let gc = p.garbage_level.unwrap_or(2);
    let clean = false;
    let sanitize = false;
    let ci = p.compress_images.unwrap_or(true);
    let cf = p.compress_fonts.unwrap_or(true);
    let merge_fonts = p.merge_fonts.unwrap_or(false);
    let object_stream = p.object_stream.unwrap_or(false);
    let mut res = safe_compress_only(
        input,
        output,
        ci,
        cf,
        gc,
        clean,
        sanitize,
        merge_fonts,
        object_stream,
    )?;
    let mut warns: Vec<String> = Vec::new();
    if let Some(r) = reason {
        warns.push(format!("{r} のため通常圧縮を使用します。"));
    }
    if gc >= 3 {
        warns.push("gc=3以上はフォントサブセット統合が発生する可能性があります。".into());
    }
    if !warns.is_empty() {
        let prev = res.warning.take().unwrap_or_default();
        let sep = if prev.is_empty() { "" } else { " " };
        res.warning = Some(format!("{}{}{}", warns.join(" "), sep, prev));
    }
    res.params_used.subset_skipped = true;
    Ok(res)
}

// ── rasterize(): ラスタライズ (最終手段) ────────────────────────────────────

/// PDF を全ページ画像化 (テキスト・アウトライン失う — 非推奨)
pub fn rasterize(input: &str, output: &str, dpi: f32) -> Result<CompressResponse> {
    rasterize_with_quality(input, output, dpi, 85, false, None, 1)
}

/// pages: 1ベースのページ番号リスト。None の場合は全ページ。
///
/// supersample_max: 1以下=無効(既定・従来と同一挙動)。2〜6を指定すると、
/// dpi<300 の場合にのみ内部を最大 supersample_max 倍の高dpiでレンダリング
/// してから目標dpiへ高品質ダウンサンプリングし、細い罫線/ヘアラインの
/// 消失・フェードを緩和する(出力の画素数・ファイルサイズ・quality設定は
/// 変わらない。生成時間はやや増える)。
pub fn rasterize_with_quality(
    input: &str,
    output: &str,
    dpi: f32,
    quality: i32,
    use_png: bool,
    pages: Option<&[i32]>,
    supersample_max: i32,
) -> Result<CompressResponse> {
    use crate::ffi::{FfiResult, kozou_new_context, kozou_rasterize as ffi_rasterize};
    use std::ffi::CString;
    use std::os::raw::c_int;
    crate::engine_notice::notify_if_decrypted(input);

    let metadata = collect_metadata(input);

    let c_output =
        CString::new(output).map_err(|_| CoreError::InvalidArg("invalid output path".into()))?;

    // 一時ファイルを pdf-kozou 専用 temp ディレクトリに置く
    let tmp_dir = {
        let base = std::env::temp_dir().join("pdf-kozou");
        let _ = std::fs::create_dir_all(&base);
        base
    };
    let c_tmp_dir = CString::new(tmp_dir.to_string_lossy().as_ref())
        .map_err(|_| CoreError::InvalidArg("invalid tmp_dir path".into()))?;

    // 1ベース → 0ベースに変換
    let page_indices_0based: Vec<c_int> = pages
        .map(|ps| ps.iter().map(|&p| (p - 1) as c_int).collect())
        .unwrap_or_default();
    let (indices_ptr, indices_len) = if page_indices_0based.is_empty() {
        (std::ptr::null(), 0)
    } else {
        (
            page_indices_0based.as_ptr(),
            page_indices_0based.len() as c_int,
        )
    };

    // hayro (描画) + lopdf (PDF 組み立て) での画像化。"auto" は失敗時に MuPDF 実装へフォールバック。
    #[allow(unused_mut)]
    let mut done = false;
    {
        let engine = crate::render::Engine::resolve_default();
        if engine != crate::render::Engine::MuPdf {
            #[cfg(feature = "hayro")]
            {
                let t0 = std::time::Instant::now();
                match crate::render_hayro::rasterize_pdf(
                    input,
                    output,
                    dpi,
                    use_png,
                    quality.clamp(1, 100) as u8,
                    pages,
                    supersample_max,
                ) {
                    Ok(()) => {
                        eprintln!(
                            "[render] engine=hayro (requested={}) rasterize {:?}",
                            engine.name(),
                            t0.elapsed()
                        );
                        done = true;
                    }
                    Err(e) if engine == crate::render::Engine::Hayro => {
                        eprintln!("[render] engine=hayro rasterize failed (no fallback): {e}");
                        return Err(CoreError::Internal(format!("hayro rasterize: {e}")));
                    }
                    Err(e) => crate::engine_notice::report_fallback(
                        "rasterize",
                        Some(input),
                        None,
                        &e.to_string(),
                    ),
                }
            }
            #[cfg(not(feature = "hayro"))]
            eprintln!(
                "[render] engine={} requested but this build has no \"hayro\" feature; using mupdf",
                engine.name()
            );
        }
    }

    // MuPDF は、文字コードが GID の CID キー付き CFF フォント (◀ など) を描けないので、直した
    // 一時コピーを渡す (直すものが無ければ元のまま。hayro で済んだときは何もしない)。
    let mu_input = crate::font_gidfix_lopdf::mupdf_input_if(!done, input);
    let c_input = CString::new(mu_input.path())
        .map_err(|_| CoreError::InvalidArg("invalid input path".into()))?;
    if !done {
        unsafe {
            let ctx = kozou_new_context();
            if ctx.is_null() {
                return Err(CoreError::MuPdf("kozou_new_context failed".into()));
            }
            let mut res = FfiResult::default();
            ffi_rasterize(
                ctx,
                c_input.as_ptr(),
                c_output.as_ptr(),
                dpi,
                quality,
                if use_png { 1 } else { 0 },
                c_tmp_dir.as_ptr(),
                indices_ptr,
                indices_len,
                supersample_max as c_int,
                &mut res,
            );
            mupdf_sys::fz_drop_context(ctx);
            if res.ok == 0 {
                return Err(CoreError::MuPdf(format!("{res}")));
            }
        }
    }

    // MuPDF が埋め込んだ JPEG を、jpegtran 方式で可逆最適化する (hayro 経路は生成時に済み)
    if !done {
        crate::render::optimize_output_pdf_jpegs(output);
    }

    // DocumentWriter は /Info を引き継がないため書き戻す
    copy_metadata_after_write(output, &metadata);

    let ib = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    let ob = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    let supersample_note = if supersample_max > 1 && dpi < 300.0 {
        " (高品質アンチエイリアス有効)"
    } else {
        ""
    };
    Ok(CompressResponse {
        ok: true,
        input_bytes: ib,
        output_bytes: ob,
        ratio: safe_ratio(ib, ob),
        params_used: CompressParamsUsed {
            compress_images: true,
            compress_fonts: false,
            garbage_level: 0,
            clean: false,
            sanitize: false,
            font_subset: false,
            subset_skipped: false,
            merge_fonts: false,
            object_stream: false,
            redact_outside_crop: false,
            redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            images_recompressed: None,
        },
        warning: Some(format!(
            "ラスタライズ: {dpi}dpi 画像化PDFに変換{supersample_note}。テキスト選択・検索・コピー不可。"
        )),
    })
}

/// 画像PDF化(フォント保持版)の Stage 1 検証用。
///
/// `rasterize_with_quality` と同じ入出力形式だが、テキスト(Type3含む)を
/// 一切描画しない背景画像を生成する。まだページのテキストとの合成は
/// 行わない(Stage 2で実装予定) — 現時点では「非テキスト要素だけが
/// 正しく1枚の画像に焼き込まれているか」を目視確認するための出力。
///
/// pages: 1ベースのページ番号リスト。None の場合は全ページ。
pub fn rasterize_no_text_with_quality(
    input: &str,
    output: &str,
    dpi: f32,
    quality: i32,
    use_png: bool,
    pages: Option<&[i32]>,
) -> Result<CompressResponse> {
    use crate::ffi::{FfiResult, kozou_new_context, kozou_rasterize_no_text as ffi_rasterize};
    use std::ffi::CString;
    use std::os::raw::c_int;
    crate::engine_notice::notify_if_decrypted(input);

    let metadata = collect_metadata(input);

    let c_output =
        CString::new(output).map_err(|_| CoreError::InvalidArg("invalid output path".into()))?;

    let tmp_dir = {
        let base = std::env::temp_dir().join("pdf-kozou");
        let _ = std::fs::create_dir_all(&base);
        base
    };
    let c_tmp_dir = CString::new(tmp_dir.to_string_lossy().as_ref())
        .map_err(|_| CoreError::InvalidArg("invalid tmp_dir path".into()))?;

    let page_indices_0based: Vec<c_int> = pages
        .map(|ps| ps.iter().map(|&p| (p - 1) as c_int).collect())
        .unwrap_or_default();
    let (indices_ptr, indices_len) = if page_indices_0based.is_empty() {
        (std::ptr::null(), 0)
    } else {
        (
            page_indices_0based.as_ptr(),
            page_indices_0based.len() as c_int,
        )
    };

    // hayro (描画) + lopdf (テキスト除去・PDF 組み立て) での生成。
    // "auto" は失敗時に MuPDF 実装へフォールバックする。
    #[allow(unused_mut)]
    let mut done = false;
    {
        let engine = crate::render::Engine::resolve_default();
        if engine != crate::render::Engine::MuPdf {
            #[cfg(feature = "hayro")]
            {
                let t0 = std::time::Instant::now();
                match crate::render_hayro::rasterize_pdf_no_text(
                    input,
                    output,
                    dpi,
                    use_png,
                    quality.clamp(1, 100) as u8,
                    pages,
                    1,
                ) {
                    Ok(()) => {
                        eprintln!(
                            "[render] engine=hayro (requested={}) rasterize_no_text {:?}",
                            engine.name(),
                            t0.elapsed()
                        );
                        done = true;
                    }
                    Err(e) if engine == crate::render::Engine::Hayro => {
                        eprintln!(
                            "[render] engine=hayro rasterize_no_text failed (no fallback): {e}"
                        );
                        return Err(CoreError::Internal(format!("hayro rasterize_no_text: {e}")));
                    }
                    Err(e) => crate::engine_notice::report_fallback(
                        "rasterize_no_text",
                        Some(input),
                        None,
                        &e.to_string(),
                    ),
                }
            }
            #[cfg(not(feature = "hayro"))]
            eprintln!(
                "[render] engine={} requested but this build has no \"hayro\" feature; using mupdf",
                engine.name()
            );
        }
    }

    // MuPDF は、文字コードが GID の CID キー付き CFF フォント (◀ など) を描けないので、直した
    // 一時コピーを渡す (直すものが無ければ元のまま。hayro で済んだときは何もしない)。
    let mu_input = crate::font_gidfix_lopdf::mupdf_input_if(!done, input);
    let c_input = CString::new(mu_input.path())
        .map_err(|_| CoreError::InvalidArg("invalid input path".into()))?;
    if !done {
        unsafe {
            let ctx = kozou_new_context();
            if ctx.is_null() {
                return Err(CoreError::MuPdf("kozou_new_context failed".into()));
            }
            let mut res = FfiResult::default();
            ffi_rasterize(
                ctx,
                c_input.as_ptr(),
                c_output.as_ptr(),
                dpi,
                quality,
                if use_png { 1 } else { 0 },
                c_tmp_dir.as_ptr(),
                indices_ptr,
                indices_len,
                &mut res,
            );
            mupdf_sys::fz_drop_context(ctx);
            if res.ok == 0 {
                return Err(CoreError::MuPdf(format!("{res}")));
            }
        }
    }

    // 背景ラスタ (JPEG) を jpegtran 方式で可逆最適化する (hayro 経路は生成時に済み)
    if !done {
        crate::render::optimize_output_pdf_jpegs(output);
    }
    copy_metadata_after_write(output, &metadata);

    let ib = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    let ob = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    Ok(CompressResponse {
        ok: true,
        input_bytes: ib,
        output_bytes: ob,
        ratio: safe_ratio(ib, ob),
        params_used: CompressParamsUsed {
            compress_images: true,
            compress_fonts: false,
            garbage_level: 0,
            clean: false,
            sanitize: false,
            font_subset: false,
            subset_skipped: false,
            merge_fonts: false,
            object_stream: false,
            redact_outside_crop: false,
            redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            images_recompressed: None,
        },
        warning: Some(format!(
            "Stage 1 検証用: {dpi}dpi 背景画像のみ(テキスト除外)。まだ元のテキストとの合成は行っていません。"
        )),
    })
}

/// キープテキストの前処理 (lopdf 実装、hayro 版) が「隠れている」として除去する覆われ率の下限。
/// MuPDF 版の既定 (0.8) には合わせない。一部でも見えている文字は残して、重ね合わせ
/// (隠し直しパッチ) で再現する方針なので、完全に隠れた文字だけを対象にする。覆われ率は
/// 浮動小数点の面積比で、完全に覆われてもちょうど 1.0 にならないことがあるため、
/// わずかに下げた値にしている。
const FULLY_HIDDEN_RATIO: f32 = 0.999;

/// 部分的に隠れたテキストがあるページ (1 ベース) を返す。hayro 版のキープテキストは、
/// そのページだけ、隠れていた部分を背景の画素のパッチで覆い直す (render_hayro::keep_text_pdf)。
/// 完全に隠れたテキスト (覆われ率 FULLY_HIDDEN_RATIO 以上) は前処理で除去済みの入力を渡す想定なので、
/// 低い閾値 (0.002) でも "buried" と判定されるものが残っていれば、部分的な重なりがある。
/// 戻り値: Some(該当ページ。無ければ空)、判定できなければ None。
#[cfg(feature = "hayro")]
fn partially_covered_pages(path: &str, pages: Option<&[i32]>) -> Option<Vec<i32>> {
    use crate::stext::{DetectBuriedRequest, detect_buried_text_mupdf};
    // まず lopdf で調べる (MuPDF を使わない)。解析できないページは、隠れた文字があるかもしれない
    // ページとして含める。読めない入力だけ MuPDF 実装へフォールバックする。
    if crate::backend::try_lopdf("keep-text-probe") {
        match crate::hidden_text_lopdf::partially_covered_pages_file(path, pages, 0.002) {
            Ok(v) => return Some(v),
            Err(e) => {
                if crate::backend::abort_or_notify_fallback("keep-text-probe", path, &e) {
                    return None;
                }
            }
        }
    }
    let count = mupdf::pdf::PdfDocument::open(path)
        .ok()?
        .page_count()
        .ok()?;
    if count <= 0 {
        return None;
    }
    let list: Vec<i32> = match pages {
        Some(p) if !p.is_empty() => p.iter().map(|&x| x - 1).collect(),
        _ => (0..count).collect(),
    };
    let mut found = Vec::new();
    for page in list {
        let req = DetectBuriedRequest {
            path: path.to_string(),
            page,
            // 探索用の小さな値 (C 側 KOZOU_BURIED_PROBE_RATIO 未満)。吊り紐のような細い線は
            // 文字 bbox との重なりが 2% に満たないので、ここでは取りこぼさない。実際に
            // 見た目が違うかどうかは画素差分 (cover_patch) が判断する。
            cover_ratio: Some(0.002),
            // 薄い影 (SMask 付き半透明画像) も覆いとして拾う。既定 (0.5) だと拾えず、
            // 隠し直しパッチを作るページとして選ばれない。
            image_alpha_threshold: Some(0.02),
            layout_w: None,
            layout_h: None,
            layout_em: None,
        };
        match detect_buried_text_mupdf(&req) {
            Ok(r) => {
                if r.hits.iter().any(|h| h.reason == "buried") {
                    found.push(page + 1);
                }
            }
            Err(_) => return None,
        }
    }
    Some(found)
}

/// 画像PDF化(フォント保持版) Stage 2。
///
/// 非テキスト要素(画像・イラスト・ベクター図形)を1枚の背景画像に
/// 焼き込みつつ、ページのテキスト(Type3含む)は元のフォント
/// オブジェクトを無変更のままベクターで残す。
///
/// 既知の制限:
/// - トップレベルのページコンテンツストリームのみ対象。Form XObject
///   内部の描画命令(そこに含まれるテキストも含む)は失われる
///   (視覚的には既に背景画像に焼き込まれているため欠落しない)。
/// - `/Rotate` が0以外のページは、そのページだけ通常の全面
///   ラスタライズ(テキスト含む)に自動フォールバックする。
///
/// pages: 1ベースのページ番号リスト。None の場合は全ページ。
/// keep text 版画像化PDFの前処理: オブジェクト裏に完全に隠れている
/// テキスト (kozou_detect_buried_text の reason=="buried") を、既存の
/// 隠しテキスト検出・無害化機構 (detect_buried_text / sanitize_hidden_text)
/// を使って幅保持のまま除去した一時ファイルを作る。
///
/// 背景: kozou_compose_image_pdf_keep_text は「非テキスト要素を1枚の
/// 背景画像に平坦化し、保持したテキストは常にその上に重ねて描く」という
/// 設計のため、元のPDFで「後から不透明な図形/画像を重ねて隠す」ことで
/// 隠されていたテキストがあると、その隠す側の図形は非テキストとして
/// 背景画像に(正しく)焼き込まれる一方、テキスト側は常に最前面レイヤーに
/// 昇格してしまい、本来隠されているべきテキストが前面に単独で現れてしまう
/// (この関数の warning に元々明記されていた既知の問題)。
///
/// detect_buried_text は「後から描かれた不透明な図形/画像でどれだけ
/// 覆われているか」を cover_ratio 閾値(既定0.8)で判定できる、まさに
/// この判断のために既に存在する検出器なので、それをそのまま流用する。
/// 対象はデフォルト閾値で「実質的に完全に隠れている」と判定された文字
/// (reason=="buried")のみに限定し、閾値未満の部分的な重なりは、ここでは
/// 無傷のまま保持する — 誤って可視テキストまで消してしまう方が実害が
/// 大きいため、安全側に倒す。1up の画像化(kozou_compose_image_pdf_keep_text)
/// では、部分的に隠れているテキストは C 側が、隠れていた部分だけを覆う
/// 小さなパッチ画像(SMask付き)を最前面に重ねて隠し直す
/// (kozou_keeptext_add_partial_covers)。面付け(N-up/見開き)のキープ
/// テキスト版は、この隠し直しにはまだ対応していない。
///
/// 検出/無害化に失敗した場合や対象が無い場合は None を返し、呼び出し元は
/// 元の input をそのまま使う (従来動作にフォールバックするだけで、
/// この前処理が無くても compose 自体は今まで通り動作する)。
///
/// `cover_ratio`: MuPDF 実装で「隠れている」とみなす覆われ率の下限 (None = 既定の 0.8)。
/// lopdf 実装は、この値に関わらず、完全に (実質 100%) 隠れた文字だけを除去する
/// (FULLY_HIDDEN_RATIO)。部分的に隠れた文字は、重ね合わせ (隠し直しパッチ) で再現する。
pub(crate) fn strip_fully_buried_text_for_keep_text(
    input: &str,
    tmp_dir: &std::path::Path,
    cover_ratio: Option<f32>,
) -> Option<std::path::PathBuf> {
    strip_buried_for_keep_text(input, tmp_dir, cover_ratio).0
}

/// `strip_fully_buried_text_for_keep_text` の本体。戻り値の 2 つ目は、lopdf 実装で処理した
/// (成否にかかわらず MuPDF 実装へ進まなかった) か。
///
/// まず lopdf で、検出と除去を一度に行う (MuPDF を使わない)。読めない入力・暗号化は
/// MuPDF 実装へフォールバックする。backend=lopdf のときはフォールバックせず、前処理なし
/// (入力のまま) で進める。
pub(crate) fn strip_buried_for_keep_text(
    input: &str,
    tmp_dir: &std::path::Path,
    cover_ratio: Option<f32>,
) -> (Option<std::path::PathBuf>, bool) {
    if crate::backend::try_lopdf("keep-text-strip") {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = tmp_dir.join(format!(
            "kozou_keeptext_buried_stripped_{}_{unique:x}.pdf",
            std::process::id()
        ));
        match crate::hidden_text_lopdf::strip_buried_text_file(
            input,
            &tmp_path.to_string_lossy(),
            f64::from(FULLY_HIDDEN_RATIO),
        ) {
            Ok(Some(n)) => {
                eprintln!("[keep-text] lopdf: removed {n} hidden glyph(s)");
                return (Some(tmp_path), true);
            }
            Ok(None) => return (None, true),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                if crate::backend::abort_or_notify_fallback("keep-text-strip", input, &e) {
                    return (None, true);
                }
            }
        }
    }
    (strip_buried_text_mupdf(input, tmp_dir, cover_ratio), false)
}

/// 従来の MuPDF 実装 (C の検出 + 無害化)。
fn strip_buried_text_mupdf(
    input: &str,
    tmp_dir: &std::path::Path,
    cover_ratio: Option<f32>,
) -> Option<std::path::PathBuf> {
    use crate::stext::{
        DetectBuriedRequest, SanitizeOrigin, SanitizeRequest, detect_buried_text_mupdf,
        sanitize_hidden_text_mupdf,
    };

    let page_count = mupdf::pdf::PdfDocument::open(input)
        .ok()
        .and_then(|d| d.page_count().ok())
        .unwrap_or(0);
    if page_count <= 0 {
        return None;
    }

    let mut targets: Vec<SanitizeOrigin> = Vec::new();
    for page in 0..page_count {
        let req = DetectBuriedRequest {
            path: input.to_string(),
            page,
            // 既定 0.8: 隠しテキストレビュー機能 (HiddenTextPage) が
            // 「buried」として表示するのと同じ基準に揃える。
            cover_ratio,
            image_alpha_threshold: None,
            layout_w: None,
            layout_h: None,
            layout_em: None,
        };
        let resp = match detect_buried_text_mupdf(&req) {
            Ok(r) => r,
            // 検出失敗時は安全側 (前処理なし=従来動作) にフォールバック。
            Err(_) => continue,
        };
        for hit in resp.hits {
            // "clipped" (クリップによる隠蔽) と "whitespace_only" は
            // このバグの対象外 (前者は覆う図形が無い別の隠蔽経路、
            // 後者はそもそも空白なので前面化しても実害がない)。
            if hit.reason != "buried" {
                continue;
            }
            let codepoint = hit.char.chars().next().map(|c| c as i32).unwrap_or(-1);
            targets.push(SanitizeOrigin {
                x: hit.origin[0],
                y: hit.origin[1],
                page,
                xobj_xref: hit.xobj_xref,
                internal_x: hit.internal_origin[0],
                internal_y: hit.internal_origin[1],
                ox: hit.origin[0],
                oy: hit.origin[1],
                is_buried: 1,
                render_invisible: -1,
                codepoint,
                size: hit.size,
                alpha_gate: 0,
                font_class: if hit.is_type3 { 1 } else { -1 },
                xobj_tj_seq: hit.xobj_tj_seq,
            });
        }
    }

    if targets.is_empty() {
        return None;
    }

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = tmp_dir.join(format!(
        "kozou_keeptext_buried_stripped_{}_{unique:x}.pdf",
        std::process::id()
    ));
    let sreq = SanitizeRequest {
        input: input.to_string(),
        output: tmp_path.to_string_lossy().into_owned(),
        targets,
        tolerance: None,
        layout_w: None,
        layout_h: None,
        layout_em: None,
        alpha_threshold: None,
    };
    match sanitize_hidden_text_mupdf(&sreq) {
        Ok(r) if r.ok && r.replaced > 0 => Some(tmp_path),
        _ => None,
    }
}

/// 面付け結合のキープテキスト版 (hayro 描画 + lopdf)。
///
/// 1) lopdf で、完全に隠れた文字を除去した入力から、ベクター保持の面付けシート (各元ページを
///    Form XObject にして配置) を一時ファイルに作る (imposition::compose_with_lopdf)。
/// 2) そのシート PDF を、1up と同じキープテキスト (render_hayro::keep_text_pdf) で処理する。
///    シートごとに、非テキスト要素を 1 枚の背景ラスタに焼き込み、テキストは元のフォントのまま
///    ベクターで重ねる。覆いの層分割・顔写真などの背景への焼き込み・隠し直しパッチも 1up と同じ。
///
/// 部分的に隠れたテキストは、元のページ単位で調べ、そのページを含むシートだけ隠し直しを試す。
/// 描けない・変換できない入力は Err (呼び出し側が MuPDF 実装へフォールバックする)。
#[cfg(feature = "hayro")]
pub(crate) fn compose_imposition_keep_text_hayro(
    req: &crate::stext::ComposeImpositionPdfKeepTextRequest,
) -> std::result::Result<(), String> {
    let tmp_dir = {
        let base = std::env::temp_dir().join("pdf-kozou");
        let _ = std::fs::create_dir_all(&base);
        base
    };
    let (buried_stripped, _) =
        strip_buried_for_keep_text(&req.input, &tmp_dir, Some(FULLY_HIDDEN_RATIO));
    let compose_input: String = buried_stripped
        .as_deref()
        .and_then(|p| p.to_str())
        .unwrap_or(req.input.as_str())
        .to_string();
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sheets_path = tmp_dir.join(format!(
        "kozou_imposed_keeptext_{}_{unique:x}.pdf",
        std::process::id()
    ));
    let sheets_str = sheets_path.to_string_lossy().to_string();

    let result = (|| -> std::result::Result<(), String> {
        let per = (req.cols * req.rows).max(1) as usize;
        let compose_req = crate::stext::ComposeImpositionPdfRequest {
            input: compose_input.clone(),
            output: sheets_str.clone(),
            target_w: req.target_w,
            target_h: req.target_h,
            cols: req.cols,
            rows: req.rows,
            sheet_pages: req.sheet_pages.clone(),
            n_sheets: req.n_sheets,
            gutter: req.gutter,
            margin: req.margin,
            auto_orient: req.auto_orient,
            layout_w: None,
            layout_h: None,
            layout_em: None,
        };
        crate::imposition::compose_with_lopdf(&compose_req).map_err(|e| e.to_string())?;

        // 隠し直しを試すシート (1 ベース): 部分的に隠れたテキストのある元ページを含むもの
        let covered_src = partially_covered_pages(&compose_input, None)
            .ok_or_else(|| "could not check for covered text".to_string())?;
        let cover_sheets: Vec<i32> = (0..req.n_sheets.max(0) as usize)
            .filter(|&s| {
                req.sheet_pages[s * per..(s + 1) * per]
                    .iter()
                    .any(|p| covered_src.contains(p))
            })
            .map(|s| s as i32 + 1)
            .collect();

        crate::render_hayro::keep_text_pdf(
            &sheets_str,
            &req.output,
            req.dpi.unwrap_or(150.0),
            req.use_png.unwrap_or(false),
            req.quality.unwrap_or(85).clamp(1, 100) as u8,
            None,
            req.supersample_max.unwrap_or(1),
            Some(&cover_sheets),
        )
    })();

    let _ = std::fs::remove_file(&sheets_path);
    if let Some(p) = &buried_stripped {
        let _ = std::fs::remove_file(p);
    }
    result
}

/// 前処理の除去しきい値。hayro 版は完全に隠れた文字だけ、MuPDF 版は既定 (None = 0.8)。
fn keep_text_strip_ratio(hayro_first: bool) -> Option<f32> {
    #[cfg(feature = "hayro")]
    if hayro_first {
        return Some(FULLY_HIDDEN_RATIO);
    }
    let _ = hayro_first;
    None
}

/// supersample_max: kozou_rasterize_with_quality と同じ意味(1以下=無効・既定)。
/// 背景画像(非テキスト要素)のレンダリングと、/Rotate!=0 ページの全面
/// ラスタライズ・フォールバックの両方に適用される。
pub fn compose_image_pdf_keep_text_with_quality(
    input: &str,
    output: &str,
    dpi: f32,
    quality: i32,
    use_png: bool,
    pages: Option<&[i32]>,
    supersample_max: i32,
) -> Result<CompressResponse> {
    use crate::ffi::{
        FfiResult, kozou_compose_image_pdf_keep_text as ffi_compose, kozou_new_context,
    };
    use std::ffi::CString;
    use std::os::raw::c_int;
    crate::engine_notice::notify_if_decrypted(input);

    let metadata = collect_metadata(input);

    let tmp_dir = {
        let base = std::env::temp_dir().join("pdf-kozou");
        let _ = std::fs::create_dir_all(&base);
        base
    };

    // オブジェクト裏に完全に隠れているテキストが前面レイヤーに誤って
    // 現れる問題への対処 (詳細は strip_fully_buried_text_for_keep_text の
    // コメント参照)。前処理済みの一時ファイルがあればそちらを compose の
    // 実際の入力として使う。前処理は失敗しても None を返すだけなので、
    // 対象なし/検出失敗時は常に元の input にフォールバックする。
    //
    // 一部でも見えている文字は残して重ね合わせで再現できるので、lopdf 実装の前処理は
    // 完全に隠れた文字だけを除去する (MuPDF の 0.8 には合わせない)。MuPDF 実装の前処理は、
    // hayro 版なら完全に隠れた文字だけ、MuPDF 版 (既定) は 80% 以上で除去する。
    let engine = crate::render::Engine::resolve_default();
    #[cfg(feature = "hayro")]
    let hayro_first = engine != crate::render::Engine::MuPdf;
    #[cfg(not(feature = "hayro"))]
    let hayro_first = false;
    // lopdf 実装の前処理は、エンジンに関わらず、完全に隠れた文字だけを除去する
    // (部分的に隠れた文字は重ね合わせで再現する)。
    #[allow(unused_variables)]
    let (first_strip, stripped_by_lopdf) =
        strip_buried_for_keep_text(input, &tmp_dir, keep_text_strip_ratio(hayro_first));
    #[allow(unused_mut)]
    let mut buried_stripped = first_strip;
    #[allow(unused_mut)]
    let mut compose_input: String = buried_stripped
        .as_deref()
        .and_then(|p| p.to_str())
        .unwrap_or(input)
        .to_string();

    #[allow(unused_mut)]
    let mut c_input = CString::new(compose_input.as_str())
        .map_err(|_| CoreError::InvalidArg("invalid input path".into()))?;

    // compose の直接の出力先はまず一時ファイルにする。この後、GUIの
    // 「圧縮」ボタンと全く同じ compress()(preset=Standard,
    // object_stream=true) を通してから最終的な output へ保存する。
    //
    // 背景: kozou_compose_image_pdf_keep_text 自身の保存
    // (pdf_create_document 由来の、一度もディスクへ保存されたことの
    // 無いドキュメント)に対して opts.do_use_objstms=1 を設定しても、
    // 実際にはオブジェクトストリームが1つも生成されないことを実機で
    // 確認した。C側で別の保存経路(kozou_compress_preserving_type3)を
    // 経由するラウンドトリップも試したが、そちらも同様に効果が無かった。
    // 一方、GUIの「圧縮」ボタンは compress() -> safe_compress_only() ->
    // enable_objstms() という経路を通っており、これは
    // mupdf::pdf::PdfDocument::open() で一度実ファイルとして保存された
    // ドキュメントを開き直してから保存するため、オブジェクトストリームが
    // 正しく効くことを実機で確認済み。ここでC側を新たに調整するのでは
    // なく、既に動作確認済みのこの Rust 側の compress() をそのまま
    // 再利用する(処理コストはGUIで「圧縮」を別途押すのと変わらない)。
    let precompress_path = tmp_dir.join(format!(
        "kozou_keeptext_precompress_{}.pdf",
        std::process::id()
    ));
    let precompress_str = precompress_path.to_string_lossy().to_string();
    let c_output = CString::new(precompress_str.as_str())
        .map_err(|_| CoreError::InvalidArg("invalid output path".into()))?;

    let c_tmp_dir = CString::new(tmp_dir.to_string_lossy().as_ref())
        .map_err(|_| CoreError::InvalidArg("invalid tmp_dir path".into()))?;

    let page_indices_0based: Vec<c_int> = pages
        .map(|ps| ps.iter().map(|&p| (p - 1) as c_int).collect())
        .unwrap_or_default();
    let (indices_ptr, indices_len) = if page_indices_0based.is_empty() {
        (std::ptr::null(), 0)
    } else {
        (
            page_indices_0based.as_ptr(),
            page_indices_0based.len() as c_int,
        )
    };

    // hayro (描画) + lopdf (テキスト層・PDF 組み立て) での生成。
    // "auto" は、失敗したとき・部分的に隠れたテキストがあるときに MuPDF 実装へフォールバックする。
    #[allow(unused_mut)]
    let mut done = false;
    {
        if engine != crate::render::Engine::MuPdf {
            #[cfg(feature = "hayro")]
            {
                let t0 = std::time::Instant::now();
                // 部分的に隠れたテキストのあるページだけ、hayro 側で隠し直す。
                // KOZOU_KEEPTEXT_COVER: "0" = 隠し直しを使わず従来どおり MuPDF へ、
                // "all" = 検出に頼らず全ページで元の描画と比べる (検証用)。
                let cover_env = std::env::var("KOZOU_KEEPTEXT_COVER").unwrap_or_default();
                let covered: Option<Vec<i32>> = if cover_env == "all" {
                    Some(Vec::new())
                } else {
                    partially_covered_pages(&compose_input, pages)
                };
                let attempt: std::result::Result<(), String> = match covered {
                    Some(cov) if cover_env == "0" && !cov.is_empty() => {
                        Err("partially covered text (cover patches disabled)".into())
                    }
                    Some(cov) => crate::render_hayro::keep_text_pdf(
                        &compose_input,
                        &precompress_str,
                        dpi,
                        use_png,
                        quality.clamp(1, 100) as u8,
                        pages,
                        supersample_max,
                        if cover_env == "all" { None } else { Some(&cov) },
                    ),
                    None => Err("could not check for covered text".into()),
                };
                match attempt {
                    Ok(()) => {
                        eprintln!(
                            "[render] engine=hayro (requested={}) keep-text {:?}",
                            engine.name(),
                            t0.elapsed()
                        );
                        done = true;
                    }
                    Err(e) if engine == crate::render::Engine::Hayro => {
                        eprintln!("[render] engine=hayro keep-text failed (no fallback): {e}");
                        if let Some(p) = &buried_stripped {
                            let _ = std::fs::remove_file(p);
                        }
                        let _ = std::fs::remove_file(&precompress_path);
                        return Err(CoreError::Internal(format!("hayro keep-text: {e}")));
                    }
                    Err(e) => {
                        crate::engine_notice::report_fallback(
                            "keep-text",
                            Some(input),
                            None,
                            &e.to_string(),
                        );
                        // MuPDF 実装の前処理は 80% 以上隠れた文字を除去する前提なので、MuPDF の
                        // 前処理 (hayro 用に緩めたもの) の結果は捨て、既定のしきい値でやり直す。
                        // lopdf 実装の前処理 (完全に隠れた文字のみ) は、そのまま使う。
                        if !stripped_by_lopdf {
                            if let Some(p) = buried_stripped.take() {
                                let _ = std::fs::remove_file(p);
                            }
                            buried_stripped =
                                strip_fully_buried_text_for_keep_text(input, &tmp_dir, None);
                        }
                        compose_input = buried_stripped
                            .as_deref()
                            .and_then(|p| p.to_str())
                            .unwrap_or(input)
                            .to_string();
                        c_input = CString::new(compose_input.as_str())
                            .map_err(|_| CoreError::InvalidArg("invalid input path".into()))?;
                    }
                }
            }
            #[cfg(not(feature = "hayro"))]
            eprintln!(
                "[render] engine={} requested but this build has no \"hayro\" feature; using mupdf",
                engine.name()
            );
        }
    }

    let mut compose_err: Option<CoreError> = None;
    // MuPDF は、文字コードが GID の CID キー付き CFF フォント (◀ など) を描けないので、直した
    // 一時コピーを渡す (描画も、出力のテキスト層のフォントも直ったものになる)。直すものが無ければ
    // 元のまま。hayro / lopdf の実装は、自分で同じ修正をするので対象外。
    let gid_fixed_input = if done {
        None
    } else {
        crate::font_gidfix_lopdf::fixed_copy_file(&compose_input, &tmp_dir)
    };
    if let Some(copy) = &gid_fixed_input {
        c_input = CString::new(copy.path().to_string_lossy().as_ref())
            .map_err(|_| CoreError::InvalidArg("invalid input path".into()))?;
    }
    if !done {
        unsafe {
            let ctx = kozou_new_context();
            if ctx.is_null() {
                return Err(CoreError::MuPdf("kozou_new_context failed".into()));
            }
            let mut res = FfiResult::default();
            ffi_compose(
                ctx,
                c_input.as_ptr(),
                c_output.as_ptr(),
                dpi,
                quality,
                if use_png { 1 } else { 0 },
                c_tmp_dir.as_ptr(),
                indices_ptr,
                indices_len,
                supersample_max as c_int,
                &mut res,
            );
            mupdf_sys::fz_drop_context(ctx);
            if res.ok == 0 {
                compose_err = Some(CoreError::MuPdf(format!("{res}")));
            }
        }
    }

    // 前処理で作った一時ファイルは compose の成否に関わらず必ず削除する。
    if let Some(p) = &buried_stripped {
        let _ = std::fs::remove_file(p);
    }

    if let Some(e) = compose_err {
        let _ = std::fs::remove_file(&precompress_path);
        return Err(e);
    }

    //　圧縮前にメタデータを書き込んでおく。
    copy_metadata_after_write(&precompress_str, &metadata);

    // GUIの標準プリセット相当(compress_images=true, gc=2, object_stream=true)
    // で圧縮する。font_subset は明示的に false にする — この時点の
    // precompress_path は無数の小さな Type3 フォント(Form毎にサブセット化
    // 済み)を持つため、pdf_subset_fonts() を重ねて走らせるとかえって
    // 遅い/安全性が未検証な経路(subset_and_write)に入ってしまう。
    //
    // 圧縮画面の標準設定と同じく、次の 2 つを有効にする:
    // - crop_to_visible_image_area: 表示範囲への切り詰めと、描画に使われない
    //   /XObject 参照 (compose 後も元画像への参照がページのリソースに残る
    //   ことがあり、ガベージコレクションでも消えず元画像がそのまま残る) の
    //   整理。実ファイルで 19.4MB → 2.0MB になることを確認済み
    // - redact_outside_crop: CropBox の外側を削除する (CropBox が無い/
    //   ページ全体と同じ場合は何もしない)
    let compress_req = CompressRequest {
        input: precompress_str.clone(),
        output: output.to_string(),
        preset: Some(CompressPreset::Standard),
        compress_images: if use_png { Some(true) } else { Some(false) },
        compress_fonts: Some(true),
        garbage_level: Some(2),
        clean: Some(false),
        sanitize: Some(false),
        font_subset: Some(false),
        merge_fonts: Some(false),
        object_stream: Some(true),
        redact_outside_crop: Some(true),
        redact_margin_pt: None,
        redact_margin_top: None,
        redact_margin_bottom: None,
        redact_margin_left: None,
        redact_margin_right: None,
        image_dpi: None,
        image_jpeg_quality: None,
        crop_to_visible_image_area: Some(true),
        jpeg_progressive: None,
    };

    let compress_ok = match compress(&compress_req) {
        Ok(_) => true,
        Err(e) => {
            // 圧縮に失敗しても、precompress_path 自体は有効な変換結果
            // なので、それを最終出力としてそのまま使い、変換自体は
            // 失敗させない(圧縮が一段効かないだけの安全側フォールバック)。
            eprintln!(
                "[compose_image_pdf_keep_text] compress step failed, falling back to uncompressed output: {e}"
            );
            std::fs::copy(&precompress_path, output).is_ok()
        }
    };
    let _ = std::fs::remove_file(&precompress_path);

    if !compress_ok {
        return Err(CoreError::Internal(
            "keep_text: compress step failed and fallback copy also failed".into(),
        ));
    }

    // 最終出力の背景ラスタ (JPEG) を jpegtran 方式で可逆最適化する
    // (圧縮工程が画像を作り直すため、その前ではなく最終出力に対して行う)
    crate::render::optimize_output_pdf_jpegs(output);

    // この処理でオブジェクトストリームがオフになっている可能性があるため圧縮前に移動。
    //copy_metadata_after_write(output, &metadata);

    let ib = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    let ob = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    Ok(CompressResponse {
        ok: true,
        input_bytes: ib,
        output_bytes: ob,
        ratio: safe_ratio(ib, ob),
        params_used: CompressParamsUsed {
            compress_images: true,
            compress_fonts: true,
            garbage_level: 2,
            clean: false,
            sanitize: false,
            font_subset: false,
            subset_skipped: false,
            merge_fonts: false,
            object_stream: true,
            redact_outside_crop: false,
            redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            images_recompressed: None,
        },
        warning: Some(format!(
            "画像PDF化(フォント保持版) Stage 2: {dpi}dpi 背景画像＋前面テキスト(Type3含む、ネストしたForm XObject内も含む)を保持。\
             オブジェクト裏に完全に隠れているテキストは前面レイヤーから除外します(検出できた場合のみ。完全な網羅は保証しません)。\
             部分的にしか隠れていないテキストは現状まだ前面に現れる場合があります。/Rotate!=0のページは全面ラスタライズにフォールバックしています。"
        )),
    })
}

/// Type3 フォントを保持しながら PDF を圧縮する。
///
/// pdf_graft_mapped_object で全オブジェクト（Type3 CharProcs を含む）を
/// 新規 PDF に移植し、gc=0-2 で保存する。
///
/// safe_compress_only との違い:
///   - graft 方式で未参照オブジェクトをより確実に除去できる
///   - gc 制限（max 2）は同じだが、graft の性質上フォント統合は発生しない
pub fn compress_preserving_type3(
    input: &str,
    output: &str,
    gc: i32,
    compress_images: bool,
) -> Result<CompressResponse> {
    use crate::ffi::{
        FfiResult, kozou_compress_preserving_type3 as ffi_compress, kozou_new_context,
    };
    use std::ffi::CString;

    let metadata = collect_metadata(input);

    let c_input =
        CString::new(input).map_err(|_| CoreError::InvalidArg("invalid input path".into()))?;
    let c_output =
        CString::new(output).map_err(|_| CoreError::InvalidArg("invalid output path".into()))?;

    // gc は 0-2 に制限
    let gc = gc.clamp(0, 2);

    unsafe {
        let ctx = kozou_new_context();
        if ctx.is_null() {
            return Err(CoreError::MuPdf("kozou_new_context failed".into()));
        }
        let mut res = FfiResult::default();
        ffi_compress(
            ctx,
            c_input.as_ptr(),
            c_output.as_ptr(),
            gc,
            1, // compress=1
            if compress_images { 1 } else { 0 },
            1, // clip_to_cropbox=1: CropBox 外の描画をクリップ
            &mut res,
        );
        mupdf_sys::fz_drop_context(ctx);
        if res.ok == 0 {
            return Err(CoreError::MuPdf(format!("{res}")));
        }
    }

    copy_metadata_after_write(output, &metadata);

    let ib = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    let ob = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    Ok(CompressResponse {
        ok: true,
        input_bytes: ib,
        output_bytes: ob,
        ratio: safe_ratio(ib, ob),
        params_used: CompressParamsUsed {
            compress_images,
            compress_fonts: true,
            garbage_level: gc,
            clean: false,
            sanitize: false,
            font_subset: false,
            subset_skipped: false,
            merge_fonts: false,
            object_stream: false,
            redact_outside_crop: false,
            redact_margin_top: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_bottom: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_left: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            redact_margin_right: crate::crop_cleanup::DEFAULT_REDACT_MARGIN_PT,
            images_recompressed: None,
        },
        warning: size_increased_warning(ib, ob),
    })
}

// ── ユーティリティ ────────────────────────────────────────────────────────────

fn safe_ratio(input_bytes: u64, output_bytes: u64) -> f64 {
    if input_bytes > 0 {
        output_bytes as f64 / input_bytes as f64
    } else {
        1.0
    }
}

fn size_increased_warning(ib: u64, ob: u64) -> Option<String> {
    if ob > ib {
        Some(format!(
            "サイズが増加しました ({} → {} bytes)。元ファイルの使用を推奨します。",
            ib, ob
        ))
    } else {
        None
    }
}

/// rewrite が安全に処理できないフォントを検出
pub fn detect_rewrite_unsafe_fonts(input: &str) -> Option<String> {
    use mupdf::pdf::PdfDocument;
    let pdf = PdfDocument::open(input).ok()?;
    let page_count = pdf.page_count().unwrap_or(0);
    let mut unsafe_types: Vec<String> = Vec::new();
    for page_no in 0..page_count {
        let page_obj = match pdf.find_page(page_no) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let resources = page_obj
            .get_dict_inheritable("Resources")
            .or_else(|_| page_obj.get_dict("Resources"))
            .ok()
            .flatten();
        let resources = match resources {
            Some(r) => r.resolve().ok().flatten().unwrap_or(r),
            None => continue,
        };
        collect_unsafe_font_types(&resources, &mut unsafe_types);
    }
    unsafe_types.sort();
    unsafe_types.dedup();
    if unsafe_types.is_empty() {
        None
    } else {
        Some(format!(
            "{} フォントの再描画には対応できない",
            unsafe_types.join(", ")
        ))
    }
}

/// ページ単位で Type3 フォントを含むかどうかを返す（ページ番号のセット）
/// ページ単位で Type3 フォントを含むかどうかを返す（将来の最適化用）
#[allow(dead_code)]
fn detect_type3_pages(input: &str) -> Vec<bool> {
    use mupdf::pdf::PdfDocument;
    let pdf = match PdfDocument::open(input) {
        Ok(p) => p,
        Err(_) => return vec![],
    };
    let page_count = pdf.page_count().unwrap_or(0);
    let mut result = vec![false; page_count as usize];
    for page_no in 0..page_count {
        let page_obj = match pdf.find_page(page_no) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let resources = page_obj
            .get_dict_inheritable("Resources")
            .or_else(|_| page_obj.get_dict("Resources"))
            .ok()
            .flatten();
        let resources = match resources {
            Some(r) => r.resolve().ok().flatten().unwrap_or(r),
            None => continue,
        };
        let mut types = Vec::new();
        collect_unsafe_font_types(&resources, &mut types);
        if types.iter().any(|t| t.contains("Type3")) {
            result[page_no as usize] = true;
        }
    }
    result
}

fn collect_unsafe_font_types(resources: &mupdf::pdf::PdfObject, found: &mut Vec<String>) {
    if let Ok(Some(fd_raw)) = resources.get_dict("Font") {
        let fd = fd_raw.resolve().ok().flatten().unwrap_or(fd_raw);
        let len = fd.dict_len().unwrap_or(0);
        for i in 0..len as i32 {
            if let Some(fo) = fd
                .get_dict_val(i)
                .ok()
                .flatten()
                .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
            {
                let sub = fo
                    .get_dict("Subtype")
                    .ok()
                    .flatten()
                    .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
                    .and_then(|o| {
                        o.as_name()
                            .ok()
                            .as_ref()
                            .map(|b| String::from_utf8_lossy(b).to_string())
                    });
                match sub.as_deref() {
                    Some("TrueType") => {}
                    Some(t) => {
                        found.push(t.to_string());
                        if t == "Type0"
                            && let Ok(Some(da)) = fo.get_dict("DescendantFonts")
                            && let Some(d) = da
                                .get_dict_val(0)
                                .ok()
                                .flatten()
                                .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
                        {
                            let ds = d
                                .get_dict("Subtype")
                                .ok()
                                .flatten()
                                .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
                                .and_then(|o| {
                                    o.as_name()
                                        .ok()
                                        .as_ref()
                                        .map(|b| String::from_utf8_lossy(b).to_string())
                                });
                            if let Some(dt) = ds {
                                found.push(dt);
                            }
                        }
                    }
                    None => {}
                }
            }
        }
    }
    // Form XObject 内も再帰チェック
    if let Ok(Some(xd_raw)) = resources.get_dict("XObject") {
        let xd = xd_raw.resolve().ok().flatten().unwrap_or(xd_raw);
        let len = xd.dict_len().unwrap_or(0);
        for i in 0..len as i32 {
            if let Some(xo) = xd
                .get_dict_val(i)
                .ok()
                .flatten()
                .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
            {
                let st = xo
                    .get_dict("Subtype")
                    .ok()
                    .flatten()
                    .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
                    .and_then(|o| {
                        o.as_name()
                            .ok()
                            .as_ref()
                            .map(|b| String::from_utf8_lossy(b).to_string())
                    });
                if st.as_deref() == Some("Form")
                    && let Ok(Some(ir_raw)) = xo.get_dict("Resources")
                {
                    let ir = ir_raw.resolve().ok().flatten().unwrap_or(ir_raw);
                    collect_unsafe_font_types(&ir, found);
                }
            }
        }
    }
}

/// MuPDF バージョン間で廃止されたオプションを options 文字列から取り除く。
/// MuPDF 1.28: compress-fonts は廃止 (compress=yes で自動的にフォントも圧縮される)
fn filter_obsolete_options(options: &str) -> String {
    // 廃止されたキー一覧 (MuPDF 1.28+)
    const OBSOLETE_KEYS: &[&str] = &["compress-fonts", "compress_fonts"];
    options
        .split(',')
        .map(|s| s.trim())
        .filter(|s| {
            let key = s.split('=').next().unwrap_or("").trim();
            !OBSOLETE_KEYS.contains(&key)
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// PDF に Type3 フォントが含まれるか判定
pub fn has_type3_fonts(input: &str) -> bool {
    use mupdf::pdf::PdfDocument;
    let pdf = match PdfDocument::open(input) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let page_count = pdf.page_count().unwrap_or(0);
    for page_no in 0..page_count {
        let page_obj = match pdf.find_page(page_no) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let resources = page_obj
            .get_dict_inheritable("Resources")
            .or_else(|_| page_obj.get_dict("Resources"))
            .ok()
            .flatten();
        let resources = match resources {
            Some(r) => r.resolve().ok().flatten().unwrap_or(r),
            None => continue,
        };
        if resources_has_type3(&resources) {
            return true;
        }
    }
    false
}

fn resources_has_type3(resources: &mupdf::pdf::PdfObject) -> bool {
    if let Ok(Some(fd_raw)) = resources.get_dict("Font") {
        let fd = fd_raw.resolve().ok().flatten().unwrap_or(fd_raw);
        let len = fd.dict_len().unwrap_or(0);
        for i in 0..len as i32 {
            if let Some(fo) = fd
                .get_dict_val(i)
                .ok()
                .flatten()
                .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
            {
                let sub = fo
                    .get_dict("Subtype")
                    .ok()
                    .flatten()
                    .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
                    .and_then(|o| {
                        o.as_name()
                            .ok()
                            .as_ref()
                            .map(|b| String::from_utf8_lossy(b).to_string())
                    });
                if sub.as_deref() == Some("Type3") {
                    return true;
                }
            }
        }
    }
    if let Ok(Some(xd_raw)) = resources.get_dict("XObject") {
        let xd = xd_raw.resolve().ok().flatten().unwrap_or(xd_raw);
        let len = xd.dict_len().unwrap_or(0);
        for i in 0..len as i32 {
            if let Some(xo) = xd
                .get_dict_val(i)
                .ok()
                .flatten()
                .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
            {
                let st = xo
                    .get_dict("Subtype")
                    .ok()
                    .flatten()
                    .and_then(|o| o.resolve().ok().flatten().or(Some(o)))
                    .and_then(|o| {
                        o.as_name()
                            .ok()
                            .as_ref()
                            .map(|b| String::from_utf8_lossy(b).to_string())
                    });
                if st.as_deref() == Some("Form")
                    && let Ok(Some(ir_raw)) = xo.get_dict("Resources")
                {
                    let ir = ir_raw.resolve().ok().flatten().unwrap_or(ir_raw);
                    if resources_has_type3(&ir) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub fn parse_rewrite_opt_i32(options: &str, key: &str) -> Option<i32> {
    let kn = key.replace('-', "_");
    options
        .split(',')
        .find(|s| s.trim().split('=').next().unwrap_or("").replace('-', "_") == kn)
        .and_then(|s| s.split('=').nth(1))
        .and_then(|v| v.trim().parse().ok())
}

pub fn parse_rewrite_opt_bool(options: &str, key: &str) -> Option<bool> {
    let kn = key.replace('-', "_");
    options
        .split(',')
        .find(|s| s.trim().split('=').next().unwrap_or("").replace('-', "_") == kn)
        .and_then(|s| s.split('=').nth(1))
        .map(|v| matches!(v.trim(), "yes" | "true" | "1"))
}

// MuPDF 1.28: compress-fonts オプションは廃止 (compress=yes 時は自動的に圧縮)
pub const REWRITE_OPTIONS_DEFAULT: &str = "compress=yes,compress-images=yes,garbage=2";

/// PDF のメタデータを直接編集して上書き保存する。
/// /Info dict が存在すれば incremental 更新、なければ新規作成。
/// 空文字列のフィールドは「削除」として扱う。
pub fn set_metadata(path: &str, metadata: &[(String, String)]) -> std::result::Result<(), String> {
    crate::engine_notice::notify_if_decrypted(path);
    let updates: Vec<(String, Option<String>)> = metadata
        .iter()
        .map(|(k, v)| (k.clone(), (!v.trim().is_empty()).then(|| v.clone())))
        .collect();
    if crate::backend::try_lopdf("metadata") {
        match write_info_lopdf(path, &updates) {
            Ok(()) => {
                eprintln!(
                    "[metadata] set_metadata wrote {} keys to {path}",
                    metadata.len()
                );
                return Ok(());
            }
            Err(e) => {
                if crate::backend::abort_on_lopdf_failure("metadata", &e) {
                    return Err(e.to_string());
                }
            }
        }
    }
    set_metadata_mupdf(path, metadata)
}

/// 従来の MuPDF 実装（lopdf 実装が失敗したときのフォールバック）。
fn set_metadata_mupdf(
    path: &str,
    metadata: &[(String, String)],
) -> std::result::Result<(), String> {
    // 空でない項目だけ書き込む、空は削除扱い（削除は write_pdf_info_clear で対応）
    let to_write: Vec<(String, String)> = metadata
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .cloned()
        .collect();

    // /Info dict があるか確認して分岐
    let has_info = {
        use mupdf::pdf::PdfDocument;
        match PdfDocument::open(path) {
            Ok(doc) => doc
                .trailer()
                .ok()
                .and_then(|t| t.get_dict("Info").ok().flatten())
                .is_some(),
            Err(_) => false,
        }
    };

    if has_info {
        // 既存 /Info を incremental 更新
        write_pdf_info_with_delete(path, metadata)
    } else {
        // /Info なし → 新規作成（to_write のみ書く）
        if to_write.is_empty() {
            return Ok(());
        }
        write_pdf_info_new(path, &to_write)
    }
}

/// /Info dict を incremental 更新。空文字列フィールドはキー削除。
fn write_pdf_info_with_delete(
    path: &str,
    metadata: &[(String, String)],
) -> std::result::Result<(), String> {
    use mupdf::pdf::{PdfDocument, PdfObject, PdfWriteOptions};

    let doc = PdfDocument::open(path).map_err(|e| format!("open failed: {e}"))?;
    let trailer = doc.trailer().map_err(|e| format!("trailer failed: {e}"))?;
    let info_obj = trailer
        .get_dict("Info")
        .map_err(|e| format!("get Info failed: {e}"))?;

    let mut info = match info_obj {
        Some(obj) => obj
            .resolve()
            .map_err(|e| format!("resolve Info failed: {e}"))?
            .unwrap_or(obj),
        None => return Ok(()),
    };

    for (key, value) in metadata {
        if value.trim().is_empty() {
            // 空文字列 → キーを削除
            let _ = info.dict_delete(key.as_str());
        } else {
            let val_obj = PdfObject::new_string(value)
                .map_err(|e| format!("new_string({key}) failed: {e}"))?;
            info.dict_put(key.as_str(), val_obj)
                .map_err(|e| format!("dict_put({key}) failed: {e}"))?;
        }
    }

    let mut opts = PdfWriteOptions::default();
    opts.set_incremental(true)
        .set_compress(true)
        .set_garbage_level(0)
        .set_clean(false);

    doc.save_with_options(path, opts)
        .map_err(|e| format!("save failed: {e}"))?;

    eprintln!(
        "[metadata] set_metadata wrote {} keys to {path}",
        metadata.len()
    );
    Ok(())
}
