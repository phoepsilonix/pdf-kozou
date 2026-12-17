// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/ffi.rs

use mupdf_sys;
use mupdf_sys::fz_context;
use mupdf_sys::pdf_document;

use std::ffi::c_char;
use std::ffi::c_int;
use std::fmt;

#[repr(C)]
pub struct FfiResult {
    pub ok: i32,
    pub message: [u8; 512],
}

impl Default for FfiResult {
    fn default() -> Self {
        FfiResult {
            ok: 0,
            message: [0u8; 512],
        }
    }
}

impl fmt::Display for FfiResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let end = self.message.iter().position(|&b| b == 0).unwrap_or(512);
        let s = String::from_utf8_lossy(&self.message[..end]);
        write!(f, "{s}")
    }
}

unsafe extern "C" {
    pub fn kozou_fz_open_document(
        ctx: *mut fz_context,
        path: *const c_char,
        result: *mut FfiResult,
    ) -> *mut mupdf_sys::fz_document;

    pub fn kozou_pdf_document_from_fz_document(
        ctx: *mut fz_context,
        doc: *mut mupdf_sys::fz_document,
        result: *mut FfiResult,
    ) -> *mut pdf_document;

    pub fn kozou_pdf_subset_fonts(
        ctx: *mut fz_context,
        pdf: *mut pdf_document,
        page_count: c_int,
        result: *mut FfiResult,
    );

    pub fn kozou_pdf_save_document(
        ctx: *mut fz_context,
        pdf: *mut pdf_document,
        path: *const c_char,
        opts: *const mupdf_sys::pdf_write_options,
        result: *mut FfiResult,
    );

    pub fn kozou_pdf_default_write_options(opts: *mut mupdf_sys::pdf_write_options);

    pub fn enable_objstms(opts: *mut mupdf_sys::pdf_write_options);

    pub fn merge_duplicate_fonts(ctx: *mut fz_context, doc: *mut pdf_document);

    pub fn kozou_pdf_count_pages(
        ctx: *mut fz_context,
        pdf: *mut pdf_document,
        result: *mut FfiResult,
    ) -> c_int;

    pub fn kozou_set_pdf_info_key(
        ctx: *mut fz_context,
        pdf: *mut pdf_document,
        key: *const c_char,
        value: *const c_char,
        result: *mut FfiResult,
    );

    pub fn kozou_write_pdf_info(
        ctx: *mut fz_context,
        pdf: *mut pdf_document,
        path: *const c_char,
        gc: c_int,
        result: *mut FfiResult,
    );

    pub fn kozou_get_pdf_info_key(
        ctx: *mut fz_context,
        pdf: *mut pdf_document,
        key: *const c_char,
        buf: *mut c_char,
        buf_len: c_int,
        result: *mut FfiResult,
    ) -> c_int;

    pub fn kozou_pdf_purge_unused_fonts(
        ctx: *mut fz_context,
        pdf: *mut pdf_document,
        result: *mut FfiResult,
    );

    pub fn kozou_pdf_purge_and_save(
        ctx: *mut fz_context,
        input: *const c_char,
        output: *const c_char,
        result: *mut FfiResult,
    );

    /// mutool convert 相当のフローで非 PDF を PDF に変換する。
    pub fn kozou_convert_to_pdf(
        ctx: *mut mupdf_sys::fz_context,
        input: *const c_char,
        output: *const c_char,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        page_w_pt: f32,
        page_h_pt: f32,
        auto_orient: c_int,
        result: *mut FfiResult,
    );

    /// ドキュメントを開いてページ数・各ページの bounds を取得する。
    /// Rust バインディング（mupdf::Document::open）を使わないため
    /// Windows での font_kit フリーズが発生しない。
    pub fn kozou_get_doc_info(
        ctx: *mut mupdf_sys::fz_context,
        path: *const c_char,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        page_rects: *mut f32,
        out_page_count: *mut c_int,
        max_pages: c_int,
        result: *mut FfiResult,
    );


    pub fn kozou_drop_buffer(ctx: *mut mupdf_sys::fz_context, buf: *mut mupdf_sys::fz_buffer);

    /// ページ内の透明テキスト（alpha <= alpha_threshold）を検出して JSON を out に書く。
    /// alpha_threshold: 0=完全透明のみ, 25=10%未満も対象, など 0-255 で指定。
    /// 文字色と背景色のコントラスト比が contrast_threshold 以下の文字を検出して JSON を out に書く。
    /// contrast_threshold: 1.0〜21.0 (推奨: 1.5 = ほぼ同色のみ, 3.0 = かなり見えにくい)
    /// フォントサイズが size_threshold pt 以下の文字を検出して JSON を out に書く。
    /// size_threshold: pt 単位 (デフォルト 2.0)
    /// 後から描画された不透明オブジェクトに覆われたテキストを検出して JSON を out に書く。
    /// cover_ratio: 0.0〜1.0 (デフォルト 0.8 = 80%以上覆われていれば隠蔽)
    /// 隠しテキストの文字コードをスペースに置き換え TJ カーニングで幅を補正する（試験的）。
    /// target_origins: 対象文字の origin 座標配列 [x0,y0, x1,y1, ...] (pt)
    /// n_origins: ペア数
    /// tolerance: 座標照合の許容距離 pt (推奨 1.0)
    pub fn kozou_sanitize_hidden_text(
        ctx: *mut mupdf_sys::fz_context,
        input_path: *const c_char,
        output_path: *const c_char,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        target_origins: *const f32,
        n_origins: c_int,
        tolerance: f32,
        target_render_class: *const c_int,
        // 並列配列: 各ターゲットが detect_transparent_text の
        // reason=="transparent" (ExtGState ca=0) 由来かどうか
        // (1=書き換え時に実際の ca も確認する, 0=不要)。NULL 可。
        target_alpha_gate: *const c_int,
        // 0-255: ca 照合時、この値以下を「実際に透明」とみなす。
        // 検出側の alpha_threshold と同じ値を渡すこと。
        alpha_threshold: c_int,
        // 並列配列: 各ターゲットが検出されたフォントの種別
        // (1=Type3, 0=Type3以外, -1=絞り込まない)。NULL可。
        target_font_class: *const c_int,
        // 並列配列: 各ターゲットについて検出時に確定させた、所属XObject
        // 自身のcontent stream内でのTj/TJコマンド通し番号(0起点)。
        // -1=未確定(座標+identityのみでの従来照合にフォールバック)。NULL可。
        target_xobj_tj_seq: *const c_int,
        result: *mut FfiResult,
    );




    /// ベクター保持の面付け結合（n-up / 見開き製本 / ページサイズ変更）。
    /// 各元ページを出力ページ上に再生するためテキスト/ベクターが保持される。
    /// sheet_pages: n_sheets*(cols*rows) 個（出力順, 1始まりページ番号, 0=空白）。
    pub fn kozou_compose_imposition_pdf(
        ctx: *mut mupdf_sys::fz_context,
        input: *const c_char,
        output: *const c_char,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        target_w: f32,
        target_h: f32,
        cols: c_int,
        rows: c_int,
        sheet_pages: *const c_int,
        n_sheets: c_int,
        gutter: f32,
        margin: f32,
        auto_orient: c_int,
        result: *mut FfiResult,
    );



    pub fn kozou_detect_control_chars(
        ctx: *mut mupdf_sys::fz_context,
        path: *const c_char,
        page_index: c_int,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        out: *mut mupdf_sys::fz_output,
        result: *mut FfiResult,
    );

    pub fn kozou_collect_xobj_bboxes(
        ctx: *mut mupdf_sys::fz_context,
        path: *const std::os::raw::c_char,
        page_index: std::os::raw::c_int,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        out: *mut mupdf_sys::fz_output,
        result: *mut FfiResult,
    );

    pub fn kozou_detect_buried_text(
        ctx: *mut mupdf_sys::fz_context,
        path: *const c_char,
        page_index: c_int,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        cover_ratio: f32,
        image_alpha_threshold: f32,
        out: *mut mupdf_sys::fz_output,
        result: *mut FfiResult,
    );

    pub fn kozou_detect_tiny_text(
        ctx: *mut mupdf_sys::fz_context,
        path: *const c_char,
        page_index: c_int,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        size_threshold: f32,
        out: *mut mupdf_sys::fz_output,
        result: *mut FfiResult,
    );

    pub fn kozou_detect_low_contrast_text(
        ctx: *mut mupdf_sys::fz_context,
        path: *const c_char,
        page_index: c_int,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        contrast_threshold: f32,
        ratio_threshold: f32,
        out: *mut mupdf_sys::fz_output,
        result: *mut FfiResult,
    );

    pub fn kozou_detect_transparent_text(
        ctx: *mut mupdf_sys::fz_context,
        path: *const c_char,
        page_index: c_int,
        layout_w: f32,
        layout_h: f32,
        layout_em: f32,
        alpha_threshold: c_int,
        out: *mut mupdf_sys::fz_output,
        result: *mut FfiResult,
    );

    /// fz_buffer の内容ポインタと長さを返す
    pub fn kozou_buffer_get_data(
        ctx: *mut mupdf_sys::fz_context,
        buf: *mut mupdf_sys::fz_buffer,
        data_out: *mut *const u8,
    ) -> usize;



}

/// `fz_new_context()` で独立に作った `fz_context` は、mupdf-rs クレート
/// 自身が使う共有コンテキスト(メモリアロケータ/ロック/store/グリフキャッシュ)
/// とは完全に別物のグループになる。ところが `system-fonts`/`bundled-fonts-*`
/// のフォールバックフック実装は、内部で mupdf-rs 自身の共有コンテキスト
/// (`mupdf::context()`) を使って `fz_font` を生成するため、無関係な独立
/// コンテキストにその `fz_font` を渡す(`fz_keep_font` 等)と未定義動作になる
/// (メモリ破壊/クラッシュ/デッドロックとして顕在化し、フックを繋いだだけの
/// 前バージョンでこれが起きていた)。
///
/// `mupdf::new_context()` は mupdf-rs 自身の共有コンテキストの「クローン」
/// を返す(フックのインストールも内部で保証される)ため、この問題を起こさない。
/// 呼び出し側は従来通り `crate::ffi::kozou_new_context()` を呼ぶだけでよい。
pub fn kozou_new_context() -> *mut fz_context {
    unsafe { mupdf::new_context() }
}

/// [`kozou_new_context`] と同じ理由で、こちらのコンテキスト生成経路にも
/// `mupdf::new_context()` を使う。
pub fn kozou_fz_new_context() -> *mut fz_context {
    unsafe { mupdf::new_context() }
}

unsafe extern "C" {
    /// テキスト保持版の覆い層を、ベクター (元の部品のまま) で出力するかを設定する。
    /// -1 = 未設定 (環境変数 KOZOU_KEEPTEXT_VECTOR_COVER に従う)、0 = 使わない、1 = 使う。
    pub fn kozou_keeptext_set_vector_cover(value: c_int);
}
