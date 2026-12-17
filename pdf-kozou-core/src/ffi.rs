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




    pub fn kozou_drop_buffer(ctx: *mut mupdf_sys::fz_context, buf: *mut mupdf_sys::fz_buffer);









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
