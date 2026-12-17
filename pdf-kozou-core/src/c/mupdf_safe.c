/*
 * mupdf_safe.c
 *
 * MuPDF の fz_try/fz_catch (setjmp/longjmp ベース) を Rust FFI 境界の
 * 内側で完結させる薄いラッパー。
 *
 * pdf_subset_fonts: 使われていないフォントグリフデータを除去する。
 *   - 埋め込みアウトラインフォント (TrueType/CFF/Type1) のサブセット化
 *   - テキスト選択・コピー・検索・拡大縮小の品質は完全に維持
 *   - Type3 フォントは対象外 (グリフが手書きPDFコンテンツのため)
 *   - ビットマップフォントは変換せず (PDF優位性維持)
 */

#include <limits.h>
#include <math.h>
#include "mupdf/fitz.h"
#include "mupdf/pdf.h"

/* プラットフォーム共通インクルード */
#ifdef _WIN32
#  include <process.h>      /* _getpid */
#  define getpid() ((int)_getpid())
#  define KOZOU_PATH_SEP "\\"
#else
#  include <unistd.h>       /* getpid */
#  define KOZOU_PATH_SEP "/"
#endif

typedef struct {
    int  ok;
    char message[512];
} FfiResult;

static void set_ok(FfiResult *r) {
    r->ok = 1;
    r->message[0] = '\0';
}

static void set_err(FfiResult *r, const char *msg) {
    r->ok = 0;
    if (msg) {
        int i;
        for (i = 0; i < 511 && msg[i]; i++) r->message[i] = msg[i];
        r->message[i] = '\0';
    } else {
        r->message[0] = '\0';
    }
}


/* ------------------------------------------------------------------ */
/* kozou_sanitize が出力した U+0020 を「無害化済み」として識別する      */

/* kozou_control_char_category の前方宣言                               */
/* （定義は detect_control_chars の直前にあるため先に宣言する）         */
static const char *kozou_control_char_category(int cp);

/* フォント名が Helvetica 系かどうか判定する                             */
#define KOZOU_HV "KOZOU_HV"  /* Helvetica Type1 フォントのリソース名 */
/* kozou_sanitize は KOZOU_HV (Helvetica Type1) を使うため、           */
/* Helvetica + U+0020 の組み合わせを sanitized と確定判定できる         */
/* ------------------------------------------------------------------ */
/* Helvetica U+0020 の標準幅 (1/1000em)。KOZOU_HV フォント自身の
 * /Widths 配列にもこの値 (278) を設定している (後方の
 * KOZOU_HELVETICA_SPACE_WIDTH と同じ値、用途が異なるため定数は分けている)。
 * PDF仕様上、/Widths が明示された単純フォントはレイアウト計算に必ず
 * この値を使うことが要求されるため、実際にどの書体がレンダリング用に
 * 代替されようとも fz_advance_glyph() はこの値を返すはずで、
 * フォント名文字列(fz_font_name)に依存する判定よりプラットフォーム間で
 * 安定する。 */
#define KOZOU_HV_SPACE_ADV_1000 278.0f

/* KOZOU_HV_SPACE_TTF: 半角スペース(U+0020)1文字のみを持つ、自前で
 * 生成した極小TrueTypeフォント(852バイト)。/Widths や fz_font_name()
 * がプラットフォームのフォント代替解決に依存しないよう、無害化の
 * 置き換え文字は「他のどの標準フォント名にも依存しない、常に自分で
 * 埋め込む専用フォント」を使う方針にした(実機でAndroidのみ
 * fz_font_name()が"Helvetica"/"KOZOU_HV"を含まない値を返すことを
 * 確認済み — 実機検証: fz_new_font_from_memory + fz_advance_glyph で
 * name="KozouSpace", U+0020のadvance=278/1000em を確認)。
 * fontTools で生成 (space グリフのみ、輪郭なし、advance width=278)。 */
static const unsigned char KOZOU_HV_SPACE_TTF[] = {
    0,1,0,0,0,10,0,128,0,3,0,32,79,83,47,50,
    69,0,66,210,0,0,1,40,0,0,0,96,99,109,97,112,
    0,12,0,115,0,0,1,144,0,0,0,52,103,108,121,102,
    0,0,0,0,0,0,1,204,0,0,0,1,104,101,97,100,
    44,96,209,164,0,0,0,172,0,0,0,54,104,104,101,97,
    3,34,0,81,0,0,0,228,0,0,0,36,104,109,116,120,
    1,22,0,0,0,0,1,136,0,0,0,8,108,111,99,97,
    0,0,0,0,0,0,1,196,0,0,0,6,109,97,120,112,
    0,3,0,2,0,0,1,8,0,0,0,32,110,97,109,101,
    78,132,120,185,0,0,1,208,0,0,1,92,112,111,115,116,
    0,7,0,0,0,0,3,44,0,0,0,38,0,1,0,0,
    0,1,0,0,29,49,127,62,95,15,60,245,0,3,3,232,
    0,0,0,0,230,165,72,98,0,0,0,0,230,165,72,98,
    0,0,0,0,0,0,0,0,0,0,0,3,0,2,0,0,
    0,0,0,0,0,1,0,0,3,32,255,56,0,0,1,22,
    0,0,0,0,0,0,0,1,0,0,0,0,0,0,0,0,
    0,0,0,0,0,0,0,2,0,1,0,0,0,2,0,0,
    0,0,0,0,0,0,0,2,0,0,0,0,0,0,0,0,
    0,0,0,0,0,0,0,0,0,3,1,22,1,144,0,5,
    0,4,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
    0,0,0,0,0,1,0,0,0,0,0,0,0,0,0,0,
    0,0,63,63,63,63,0,0,0,32,0,32,3,32,255,56,
    0,0,3,32,0,200,0,0,0,0,0,0,0,0,0,0,
    0,0,0,0,0,32,0,0,0,0,0,0,1,22,0,0,
    0,0,0,2,0,0,0,3,0,0,0,20,0,3,0,1,
    0,0,0,20,0,4,0,32,0,0,0,4,0,4,0,1,
    0,0,0,32,255,255,0,0,0,32,255,255,255,225,0,1,
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
    0,0,0,12,0,150,0,1,0,0,0,0,0,1,0,10,
    0,0,0,1,0,0,0,0,0,2,0,7,0,10,0,1,
    0,0,0,0,0,3,0,18,0,17,0,1,0,0,0,0,
    0,4,0,18,0,35,0,1,0,0,0,0,0,5,0,13,
    0,53,0,1,0,0,0,0,0,6,0,18,0,17,0,3,
    0,1,4,9,0,1,0,20,0,66,0,3,0,1,4,9,
    0,2,0,14,0,86,0,3,0,1,4,9,0,3,0,36,
    0,100,0,3,0,1,4,9,0,4,0,36,0,136,0,3,
    0,1,4,9,0,5,0,26,0,172,0,3,0,1,4,9,
    0,6,0,36,0,100,75,111,122,111,117,83,112,97,99,101,
    82,101,103,117,108,97,114,75,111,122,111,117,83,112,97,99,
    101,45,82,101,103,117,108,97,114,75,111,122,111,117,83,112,
    97,99,101,32,82,101,103,117,108,97,114,86,101,114,115,105,
    111,110,32,49,46,48,48,48,0,75,0,111,0,122,0,111,
    0,117,0,83,0,112,0,97,0,99,0,101,0,82,0,101,
    0,103,0,117,0,108,0,97,0,114,0,75,0,111,0,122,
    0,111,0,117,0,83,0,112,0,97,0,99,0,101,0,45,
    0,82,0,101,0,103,0,117,0,108,0,97,0,114,0,75,
    0,111,0,122,0,111,0,117,0,83,0,112,0,97,0,99,
    0,101,0,32,0,82,0,101,0,103,0,117,0,108,0,97,
    0,114,0,86,0,101,0,114,0,115,0,105,0,111,0,110,
    0,32,0,49,0,46,0,48,0,48,0,48,0,2,0,0,
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
    0,0,0,0,0,0,0,0,0,0,0,0,0,2,0,0,
    0,3,0,0
};
#define KOZOU_HV_SPACE_TTF_LEN ((int)sizeof(KOZOU_HV_SPACE_TTF))

/* U+0020 以外の空白系文字 — 無害化対象候補として検出する               */
/* ------------------------------------------------------------------ */
static int kozou_is_whitespace_codepoint(int cp)
{
    return (cp == 0x00A0 ||  /* ノーブレークスペース */
            cp == 0x3000 ||  /* 全角スペース */
            cp == 0x2000 || cp == 0x2001 || cp == 0x2002 ||
            cp == 0x2003 || cp == 0x2004 || cp == 0x2005 ||
            cp == 0x2006 || cp == 0x2007 || cp == 0x2008 ||
            cp == 0x2009 || cp == 0x200A || /* 各種幅スペース */
            cp == 0x0009 || cp == 0x000D); /* TAB/CR (LF除外) */
}

/* 注: Rust側 (ffi.rs) からはもう呼ばれていません。mupdf-rs のフォント代替
 * フックが内部で使う共有コンテキストと異なるグループになってしまうため、
 * Rust側は代わりに mupdf::new_context() (共有コンテキストのクローン) を
 * 使うよう変更されました。単独のコンテキストが必要なC側の他の用途のために
 * 関数自体は残しています。 */
fz_context *kozou_new_context(void) {
    // 第1引数(alloc)と第2引数(locks)を NULL にするとデフォルトが使われます
    // FZ_STORE_DEFAULT はメモリキャッシュサイズです
    fz_context *ctx = fz_new_context(NULL, NULL, FZ_STORE_DEFAULT);

    // コンテキスト作成自体に失敗した場合、後続の処理で落ちるのを防ぐ
    if (!ctx) return NULL;

    return ctx;
}

/* ------------------------------------------------------------------ */
/* kozou_fz_new_context                                                */
/* ------------------------------------------------------------------ */
fz_context *kozou_fz_new_context(void)
{
    return fz_new_context(NULL, NULL, 256 * 1024 * 1024);
}

/* ------------------------------------------------------------------ */
/* kozou_fz_open_document                                              */
/* ------------------------------------------------------------------ */
fz_document *kozou_fz_open_document(
    fz_context *ctx,
    const char *path,
    FfiResult  *result)
{
    fz_document *doc = NULL;
    fz_try(ctx) {
        doc = fz_open_document(ctx, path);
        set_ok(result);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
        doc = NULL;
    }
    return doc;
}

/* ------------------------------------------------------------------ */
/* kozou_pdf_document_from_fz_document                                 */
/* ------------------------------------------------------------------ */
pdf_document *kozou_pdf_document_from_fz_document(
    fz_context  *ctx,
    fz_document *doc,
    FfiResult   *result)
{
    pdf_document *pdf = NULL;
    fz_try(ctx) {
        pdf = pdf_document_from_fz_document(ctx, doc);
        if (pdf) {
            set_ok(result);
        } else {
            set_err(result, "not a PDF document");
        }
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
        pdf = NULL;
    }
    return pdf;
}

/* ------------------------------------------------------------------ */
/* kozou_pdf_subset_fonts                                              */
/*                                                                     */
/* 使われていないフォントグリフデータを除去する。                      */
/* pdf_subset_fonts() は MuPDF 1.18+ で利用可能。                     */
/*                                                                     */
/* 引数:                                                               */
/*   ctx      - MuPDF コンテキスト                                    */
/*   pdf      - 対象 PDF ドキュメント                                 */
/*   page_count - ドキュメントの総ページ数 (pdf_count_pages の結果)  */
/*   result   - 成功/失敗を返す FfiResult                             */
/*                                                                     */
/* 動作:                                                               */
/*   pdf_subset_fonts は全ページの文字使用状況を解析し、              */
/*   使われていないグリフをフォントストリームから除去する。           */
/*   アウトライン (ベクター) データは保持される。                     */
/*   テキスト選択・検索・コピー機能は引き続き動作する。              */
/* ------------------------------------------------------------------ */
void kozou_pdf_subset_fonts(
    fz_context *ctx,
    pdf_document *pdf,
    int page_count,  /* ドキュメントの総ページ数 */
    FfiResult *result)
{
    if (page_count <= 0) {
        set_ok(result);
        return;
    }

    int *pages = fz_malloc(ctx, page_count * sizeof(int));
    if (pages == NULL) {
        fz_throw(ctx, FZ_ERROR_SYSTEM, "cannot allocate page list for font subsetting");
        goto catch_block;
    }

    for (int i = 0; i < page_count; i++) {
        pages[i] = i;
    }

    fz_try(ctx) {
        pdf_subset_fonts(ctx, pdf, page_count, pages);
        set_ok(result);
    }
    fz_always(ctx) {
        fz_free(ctx, pages);
    }
    fz_catch(ctx) {
    catch_block:
        set_err(result, fz_caught_message(ctx));
        //set_error_from_fz_catch(ctx, result);  // あなたのエラー設定関数
    }
}
/*
void kozou_pdf_subset_fonts(
    fz_context   *ctx,
    pdf_document *pdf,
    int           page_count,  // ドキュメントの総ページ数 
    FfiResult    *result)
{
    fz_try(ctx) {
        if (page_count > 0) {
            ///
             // MuPDF 1.28 以降: nranges=0/NULL の全ページ指定が
             // 廃止またはセマンティクスが変化した可能性があるため、
             // 全ページを明示的な fz_range 配列で指定する。
             //
             // pdf_subset_fonts(ctx, doc, nranges, ranges)
             //   ranges[i] = {0ベースの開始ページ, 終了ページ(含む)}
             //
            fz_range range;
            range.page0 = 0;
            range.page1 = page_count - 1;
            pdf_subset_fonts(ctx, pdf, 1, &range);
        } else {
            // page_count <= 0 の場合は nranges=0 でフォールバック 
            pdf_subset_fonts(ctx, pdf, 0, NULL);
        }
        set_ok(result);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
    }
}
*/
/* ------------------------------------------------------------------ */
/* kozou_pdf_save_document                                             */
/* ------------------------------------------------------------------ */
void kozou_pdf_save_document(
    fz_context              *ctx,
    pdf_document            *doc,
    const char              *filename,
    const pdf_write_options *opts,
    FfiResult               *result)
{
    fz_try(ctx) {
        pdf_save_document(ctx, doc, filename, opts);
        set_ok(result);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
    }
}

/* ------------------------------------------------------------------ */
/* kozou_pdf_default_write_options                                     */
/* ------------------------------------------------------------------ */
void kozou_pdf_default_write_options(pdf_write_options *out)
{
    *out = pdf_default_write_options;
}

/* ------------------------------------------------------------------ */
/* kozou_pdf_count_pages                                               */
/* pdf_count_pages を fz_try/catch でラップ                           */
/* ------------------------------------------------------------------ */
int kozou_pdf_count_pages(
    fz_context   *ctx,
    pdf_document *pdf,
    FfiResult    *result)
{
    int count = 0;
    fz_try(ctx) {
        count = pdf_count_pages(ctx, pdf);
        set_ok(result);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
        count = -1;
    }
    return count;
}

/* ------------------------------------------------------------------ */
/* kozou_pdf_purge_unused_fonts                                        */
/* ページを走査して参照されていないフォントを Resources 辞書から除去する */
/* ------------------------------------------------------------------ */
void kozou_pdf_purge_unused_fonts(
    fz_context   *ctx,
    pdf_document *pdf,
    FfiResult    *result)
{
    int *page_list = NULL;
    fz_try(ctx) {
        int page_count = pdf_count_pages(ctx, pdf);
        if (page_count <= 0) {
            set_ok(result);
            return;
        }

        /* MuPDFのマクロ定義によっては fz_malloc_array(ctx, count, int) と書く必要があります */
        /* エラーを回避するため、よりプリミティブな関数を使用するか、型を明示します */
        page_list = (int *)fz_malloc(ctx, sizeof(int) * page_count);

        for (int i = 0; i < page_count; i++) {
            page_list[i] = i;
        }

        /* 実際に使用されているリソースのみを内部でマークし、参照を整理する */
        /* 第3引数 0 は「サブセット化（グリフ削り）をせず、参照パスの解決のみ」を意味します */
        pdf_subset_fonts(ctx, pdf, page_count, page_list);

        fz_free(ctx, page_list);
        set_ok(result);
    }
    fz_catch(ctx) {
        if (page_list) fz_free(ctx, page_list);
        set_err(result, fz_caught_message(ctx));
    }
}

/* src/c/mupdf_safe.c */

void kozou_pdf_purge_and_save(fz_context *ctx, const char *input, const char *output, FfiResult *res) {
    pdf_document *pdf = NULL;
    int *page_list = NULL;

    fz_try(ctx) {

        pdf = pdf_open_document(ctx, input);

        int page_count = pdf_count_pages(ctx, pdf);
        if (page_count > 0) {
            page_list = fz_malloc(ctx, sizeof(int) * page_count);
            for (int i = 0; i < page_count; i++) {
                page_list[i] = i;
            }
            pdf_subset_fonts(ctx, pdf, page_count, page_list);
            fz_free(ctx, page_list);
            page_list = NULL;
        }

        /* 修正箇所：関数呼び出しではなく、構造体の代入を行う */
        pdf_write_options opts = pdf_default_write_options; 

        /* 必要なオプションを上書き */
        opts.do_garbage = 2; 
        opts.do_compress = 1;

        pdf_save_document(ctx, pdf, output, &opts);

        pdf_drop_document(ctx, pdf);
        set_ok(res);
    }
    fz_catch(ctx) {
        if (page_list) fz_free(ctx, page_list);
        if (pdf) pdf_drop_document(ctx, pdf);
        set_err(res, fz_caught_message(ctx));
    }
}


#include <mupdf/fitz.h>
#include <mupdf/pdf.h>
#include <stdlib.h>
#include <stdio.h>

static void log_font(fz_context *ctx, pdf_obj *font, int id, const char *action) {
    pdf_obj *base_font = pdf_dict_get(ctx, font, PDF_NAME(BaseFont));
    const char *name = pdf_to_name(ctx, base_font);
    pdf_obj *subtype_obj = pdf_dict_get(ctx, font, PDF_NAME(Subtype));
    const char *subtype = pdf_to_name(ctx, subtype_obj);

    pdf_obj *desc = pdf_dict_get(ctx, font, PDF_NAME(FontDescriptor));
    int embedded = (pdf_dict_get(ctx, desc, PDF_NAME(FontFile)) || 
                    pdf_dict_get(ctx, desc, PDF_NAME(FontFile2)) || 
                    pdf_dict_get(ctx, desc, PDF_NAME(FontFile3)));

    printf("[%s] ID:%-4d | Type:%-12s | Embedded:%-3s | Name:%s\n", 
           action, id, subtype ? subtype : "Type3", embedded ? "YES" : "NO", name ? name : "(no name)");
}

// 確実にこのシグネチャでRust側と合わせます
int purge_unused_fonts(fz_context *ctx, pdf_document *pdf) {
    if (!pdf) return -1;

    int n_objs = pdf_count_objects(ctx, pdf);
    int n_pages = pdf_count_pages(ctx, pdf);
    unsigned char *used_flags = (unsigned char *)calloc(n_objs, sizeof(unsigned char));
    if (!used_flags) return -1;

    for (int p = 0; p < n_pages; p++) {
        pdf_page *page = NULL;
        fz_try(ctx) {
            page = pdf_load_page(ctx, pdf, p);
            pdf_obj *res = pdf_dict_get_inheritable(ctx, page->obj, PDF_NAME(Resources));
            pdf_obj *fonts = pdf_dict_get(ctx, res, PDF_NAME(Font));
            if (pdf_is_dict(ctx, fonts)) {
                int nf = pdf_dict_len(ctx, fonts);
                for (int k = 0; k < nf; k++) {
                    int id = pdf_to_num(ctx, pdf_dict_get_val(ctx, fonts, k));
                    if (id > 0 && id < n_objs) used_flags[id] = 1;
                }
            }
        } fz_always(ctx) {
            if (page) pdf_drop_page(ctx, page);
        } fz_catch(ctx) {}
    }

    printf("\n[C-DEBUG] --- FULL FONT INVENTORY START ---\n");
    int purged_count = 0;
    for (int i = 1; i < n_objs; i++) {
        pdf_obj *obj = pdf_new_indirect(ctx, pdf, i, 0);
        if (pdf_is_dict(ctx, obj) && pdf_name_eq(ctx, pdf_dict_get(ctx, obj, PDF_NAME(Type)), PDF_NAME(Font))) {
            if (!used_flags[i]) {
                log_font(ctx, obj, i, "PURGING");
                purged_count++;
                int n_keys = pdf_dict_len(ctx, obj);
                for (int k = n_keys - 1; k >= 0; k--) pdf_dict_del(ctx, obj, pdf_dict_get_key(ctx, obj, k));
                pdf_dict_put_drop(ctx, obj, PDF_NAME(Type), pdf_new_name(ctx, "XObject"));
            } else {
                log_font(ctx, obj, i, "KEEPING");
            }
        }
        pdf_drop_obj(ctx, obj);
    }
    printf("[C-DEBUG] --- FULL FONT INVENTORY END. Purged: %d ---\n", purged_count);

    free(used_flags);
    return purged_count;
}

/*
#include <mupdf/fitz.h>
#include <mupdf/pdf.h>
#include <stdlib.h>
#include <stdio.h>

// ヘルパー：指定されたフォントとその子(DescendantFonts)を保護リストに加える
static void protect_font_recursive(fz_context *ctx, pdf_obj *font, unsigned char *used_flags, int n_objs) {
    int id = pdf_to_num(ctx, font);
    if (id <= 0 || id >= n_objs || used_flags[id]) return;

    // このオブジェクトを保護
    used_flags[id] = 1;

    // CIDフォント（Type0）の場合、その子（DescendantFonts）も芋づる式に保護する
    pdf_obj *font_resolved = pdf_resolve_indirect(ctx, font);
    pdf_obj *descendants = pdf_dict_get(ctx, font_resolved, PDF_NAME(DescendantFonts));
    if (pdf_is_array(ctx, descendants)) {
        int n = pdf_array_len(ctx, descendants);
        for (int i = 0; i < n; i++) {
            // 再帰呼び出し時も ctx を渡す
            protect_font_recursive(ctx, pdf_array_get(ctx, descendants, i), used_flags, n_objs);
        }
    }
}

int purge_unused_fonts(fz_context *ctx, pdf_document *pdf) {
    if (!pdf) return -1;

    int n_objs = pdf_count_objects(ctx, pdf);
    unsigned char *used_flags = (unsigned char *)calloc(n_objs, sizeof(unsigned char));
    if (!used_flags) return -1;

    printf("[C-DEBUG] Starting Exhaustive Deep Scan of %d objects...\n", n_objs);

    // 1. 総当たりスキャン：全オブジェクトの辞書を調べ、/Font 参照を全て抽出
    for (int i = 1; i < n_objs; i++) {
        pdf_obj *obj = NULL;
        fz_try(ctx) {
            // pdf_load_indirect ではなく pdf_load_object を使用
            obj = pdf_load_object(ctx, pdf, i);
            if (pdf_is_dict(ctx, obj)) {
                // Resources 辞書を探す (PageだけでなくXObject/Form内にも存在する)
                pdf_obj *res = pdf_dict_get(ctx, obj, PDF_NAME(Resources));
                if (pdf_is_dict(ctx, res)) {
                    pdf_obj *fonts = pdf_dict_get(ctx, res, PDF_NAME(Font));
                    if (pdf_is_dict(ctx, fonts)) {
                        int nf = pdf_dict_len(ctx, fonts);
                        for (int k = 0; k < nf; k++) {
                            // 第1引数に ctx を追加
                            protect_font_recursive(ctx, pdf_dict_get_val(ctx, fonts, k), used_flags, n_objs);
                        }
                    }
                }
                // 直接 /Font キーを持っているケースも考慮
                pdf_obj *direct_font = pdf_dict_get(ctx, obj, PDF_NAME(Font));
                if (pdf_is_dict(ctx, direct_font)) {
                    // 第1引数に ctx を追加
                    protect_font_recursive(ctx, direct_font, used_flags, n_objs);
                }
            }
        } fz_always(ctx) {
            pdf_drop_obj(ctx, obj);
        } fz_catch(ctx) {}
    }

    // 2. パージ：どこからも参照されなかったフォントのみ、バイナリを削除
    int purged_count = 0;
    for (int i = 1; i < n_objs; i++) {
        pdf_obj *obj = pdf_new_indirect(ctx, pdf, i, 0);
        if (pdf_is_dict(ctx, obj) && pdf_name_eq(ctx, pdf_dict_get(ctx, obj, PDF_NAME(Type)), PDF_NAME(Font))) {
            if (!used_flags[i]) {
                purged_count++;
                pdf_obj *desc = pdf_dict_get(ctx, obj, PDF_NAME(FontDescriptor));
                if (pdf_is_dict(ctx, desc)) {
                    // バイナリのみ削除（構造は維持してレンダラーのクラッシュを防ぐ）
                    pdf_dict_del(ctx, desc, PDF_NAME(FontFile));
                    pdf_dict_del(ctx, desc, PDF_NAME(FontFile2));
                    pdf_dict_del(ctx, desc, PDF_NAME(FontFile3));
                }
            }
        }
        pdf_drop_obj(ctx, obj);
    }

    printf("[C-DEBUG] Purge Finished. Truly unused fonts binary-stripped: %d\n", purged_count);
    free(used_flags);
    return purged_count;
}
*/
/*
#include <mupdf/fitz.h>
#include <mupdf/pdf.h>
#include <stdlib.h>
#include <stdio.h>

// ヘルパー：リソース辞書（Font, XObjectなど）を再帰的にスキャンしてフォントをマーク
static void trace_resources(fz_context *ctx, pdf_obj *res, unsigned char *used_flags, int n_objs) {
    if (!pdf_is_dict(ctx, res)) return;

    // 1. このリソース内の Font をマーク
    pdf_obj *fonts = pdf_dict_get(ctx, res, PDF_NAME(Font));
    if (pdf_is_dict(ctx, fonts)) {
        int n = pdf_dict_len(ctx, fonts);
        for (int i = 0; i < n; i++) {
            pdf_obj *f_ref = pdf_dict_get_val(ctx, fonts, i);
            int id = pdf_to_num(ctx, f_ref);
            if (id > 0 && id < n_objs && !used_flags[id]) {
                used_flags[id] = 1;
                // CIDフォントの子要素も保護
                pdf_obj *f_obj = pdf_resolve_indirect(ctx, f_ref);
                pdf_obj *descendants = pdf_dict_get(ctx, f_obj, PDF_NAME(DescendantFonts));
                if (pdf_is_array(ctx, descendants)) {
                    for (int j = 0; j < pdf_array_len(ctx, descendants); j++) {
                        int sub_id = pdf_to_num(ctx, pdf_array_get(ctx, descendants, j));
                        if (sub_id > 0 && sub_id < n_objs) used_flags[sub_id] = 1;
                    }
                }
            }
        }
    }

    // 2. このリソース内の XObject を再帰的にスキャン (Canvaなどのネスト対策)
    pdf_obj *xobjs = pdf_dict_get(ctx, res, PDF_NAME(XObject));
    if (pdf_is_dict(ctx, xobjs)) {
        int n = pdf_dict_len(ctx, xobjs);
        for (int i = 0; i < n; i++) {
            pdf_obj *x_obj = pdf_resolve_indirect(ctx, pdf_dict_get_val(ctx, xobjs, i));
            pdf_obj *sub_res = pdf_dict_get(ctx, x_obj, PDF_NAME(Resources));
            if (sub_res) trace_resources(ctx, sub_res, used_flags, n_objs);
        }
    }
}

int purge_unused_fonts(fz_context *ctx, pdf_document *pdf) {
    if (!pdf) return -1;
    int n_objs = pdf_count_objects(ctx, pdf);
    int n_pages = pdf_count_pages(ctx, pdf);
    unsigned char *used_flags = (unsigned char *)calloc(n_objs, sizeof(unsigned char));
    if (!used_flags) return -1;

    printf("[C-DEBUG] Starting Page-Rooted Recursive Trace...\n");

    // 1. 各ページから辿れるリソースだけをマーク
    for (int p = 0; p < n_pages; p++) {
        pdf_page *page = NULL;
        fz_try(ctx) {
            page = pdf_load_page(ctx, pdf, p);
            pdf_obj *res = pdf_dict_get_inheritable(ctx, page->obj, PDF_NAME(Resources));
            trace_resources(ctx, res, used_flags, n_objs);
        } fz_always(ctx) {
            if (page) pdf_drop_page(ctx, page);
        } fz_catch(ctx) {}
    }

    // 2. パージ実行
    int purged_count = 0;
    for (int i = 1; i < n_objs; i++) {
        pdf_obj *obj = pdf_new_indirect(ctx, pdf, i, 0);
        if (pdf_is_dict(ctx, obj) && pdf_name_eq(ctx, pdf_dict_get(ctx, obj, PDF_NAME(Type)), PDF_NAME(Font))) {
            if (!used_flags[i]) {
                purged_count++;
                pdf_obj *desc = pdf_dict_get(ctx, obj, PDF_NAME(FontDescriptor));
                if (pdf_is_dict(ctx, desc)) {
                    pdf_dict_del(ctx, desc, PDF_NAME(FontFile));
                    pdf_dict_del(ctx, desc, PDF_NAME(FontFile2));
                    pdf_dict_del(ctx, desc, PDF_NAME(FontFile3));
                }
            }
        }
	pdf_obj *type = pdf_dict_get(ctx, obj, PDF_NAME(Type));
	if (pdf_name_eq(ctx, type, PDF_NAME(Font))) {
		printf("[DEBUG] Found Font Object ID: %d, Marked as Used: %s\n", 
		       i, used_flags[i] ? "YES" : "NO");
	}
        pdf_drop_obj(ctx, obj);
    }

    printf("[C-DEBUG] Purge Finished. Truly unreachable fonts stripped: %d\n", purged_count);
    free(used_flags);
    return purged_count;
}
*/

void enable_objstms(pdf_write_options *opts) {
    opts->do_use_objstms = 1;   // オブジェクトストリームを使用

    // 特に影響なし
    //opts->do_appearance = 1; /* (Re)create appearance streams. */

    // size 増大した
    //opts->do_pretty = 1; /* Pretty-print dictionaries and arrays. */

    //以下は他オプションで設定できる
    //opts->do_sanitize = 1;      // [追加] 描画命令の冗長な記述を掃除
    //opts->do_garbage = 5;       // 重複を徹底排除（GSの/prepress相当）
    //opts->do_compress = 1;      // ストリーム圧縮を強制
    //opts->do_compress_fonts = 1;
    //opts->do_compress_images = 1;
    //opts->do_clean = 1;         // コンテンツを整理してパッキングしやすくする
}


#include <mupdf/pdf.h>
#include <string.h>

void merge_duplicate_fonts(fz_context *ctx, pdf_document *doc) {
    if (!ctx || !doc) return;

    int n_objs = pdf_count_objects(ctx, doc);
    struct {
        char name[128];
        pdf_obj *font_obj; // ここを確実に font_obj と定義
    } registry[100];
    int registry_count = 0;

    // 1. 全オブジェクトを走査して「各フォント名の代表（Font Dict）」を決定
    for (int i = 1; i < n_objs; i++) {
        pdf_obj *obj = pdf_new_indirect(ctx, doc, i, 0);
        if (pdf_is_dict(ctx, obj) && pdf_name_eq(ctx, pdf_dict_get(ctx, obj, PDF_NAME(Type)), PDF_NAME(Font))) {
            pdf_obj *base_font = pdf_dict_get(ctx, obj, PDF_NAME(BaseFont));
            if (base_font) {
                const char *full_name = pdf_to_name(ctx, base_font);
                const char *name = strchr(full_name, '+');
                name = (name) ? name + 1 : full_name;

                int found_idx = -1;
                for (int j = 0; j < registry_count; j++) {
                    const char *reg_full = registry[j].name;
                    const char *reg_name = strchr(reg_full, '+');
                    reg_name = (reg_name) ? reg_name + 1 : reg_full;
                    if (strcmp(reg_name, name) == 0) { found_idx = j; break; }
                }

                if (found_idx == -1 && registry_count < 100) {
                    strncpy(registry[registry_count].name, full_name, 127);
                    registry[registry_count].font_obj = pdf_keep_obj(ctx, obj);
                    registry_count++;
                }
            }
        }
        pdf_drop_obj(ctx, obj);
    }

    // 2. 全オブジェクト（Page, XObject 等）の /Font 辞書を代表へ差し替え
    for (int i = 1; i < n_objs; i++) {
        pdf_obj *obj = pdf_new_indirect(ctx, doc, i, 0);
        if (pdf_is_dict(ctx, obj)) {
            // 直接 Font 辞書を持っているか、Resources 内に持っているか確認
            pdf_obj *fonts = pdf_dict_get(ctx, obj, PDF_NAME(Font));
            if (!fonts) {
                pdf_obj *res = pdf_dict_get(ctx, obj, PDF_NAME(Resources));
                if (res) fonts = pdf_dict_get(ctx, res, PDF_NAME(Font));
            }

            if (pdf_is_dict(ctx, fonts)) {
                int n_fonts = pdf_dict_len(ctx, fonts);
                for (int f = 0; f < n_fonts; f++) {
                    pdf_obj *key = pdf_dict_get_key(ctx, fonts, f);
                    pdf_obj *f_val = pdf_dict_get_val(ctx, fonts, f);
                    pdf_obj *base_font = pdf_dict_get(ctx, f_val, PDF_NAME(BaseFont));

                    if (base_font) {
                        const char *full_name = pdf_to_name(ctx, base_font);
                        const char *name = strchr(full_name, '+');
                        name = (name) ? name + 1 : full_name;

                        for (int j = 0; j < registry_count; j++) {
                            const char *reg_full = registry[j].name;
                            const char *reg_name = strchr(reg_full, '+');
                            reg_name = (reg_name) ? reg_name + 1 : reg_full;

                            if (strcmp(reg_name, name) == 0) {
                                // 代表の Font Object ID に上書き
                                pdf_dict_put(ctx, fonts, key, registry[j].font_obj);
                                pdf_dirty_obj(ctx, fonts);
                                break;
                            }
                        }
                    }
                }
            }
        }
        pdf_drop_obj(ctx, obj);
    }

    for (int i = 0; i < registry_count; i++) {
        pdf_drop_obj(ctx, registry[i].font_obj);
    }
}


/* ------------------------------------------------------------------ */
/* utf8_to_pdf_string_obj                                              */
/*                                                                     */
/* UTF-8 文字列から PDF /Info 文字列オブジェクトを生成する。           */
/* ASCII のみなら PDFDocEncoding (= Latin-1 サブセット) として格納し、 */
/* 非 ASCII を含む場合は BOM 付き UTF-16 BE として格納する。           */
/* これにより pdfinfo・Adobe Acrobat など標準ツールで正しく表示される。*/
/* ------------------------------------------------------------------ */
static pdf_obj *utf8_to_pdf_string_obj(fz_context *ctx, const char *utf8)
{
    if (!utf8) return pdf_new_string(ctx, "", 0);

    /* ASCII のみか判定 */
    int is_ascii = 1;
    for (const char *p = utf8; *p; p++) {
        if ((unsigned char)*p > 0x7F) { is_ascii = 0; break; }
    }

    if (is_ascii) {
        /* ASCII のみ: そのまま PDFDocEncoding 文字列として格納 */
        return pdf_new_string(ctx, utf8, strlen(utf8));
    }

    /* UTF-8 → BOM 付き UTF-16 BE に変換 */
    /* まず必要バイト数を計算: BOM(2) + 各コードポイント*2 (or *4) */
    size_t buf_capacity = 2 + strlen(utf8) * 3 + 4; /* 余裕を持たせる */
    unsigned char *buf = (unsigned char *)fz_malloc(ctx, buf_capacity);

    buf[0] = 0xFE; /* BOM high */
    buf[1] = 0xFF; /* BOM low  */
    int out = 2;

    const unsigned char *s = (const unsigned char *)utf8;
    while (*s) {
        unsigned int cp = 0;
        if (*s < 0x80) {
            cp = *s++;
        } else if ((*s & 0xE0) == 0xC0) {
            cp = (*s++ & 0x1F) << 6;
            if (*s) cp |= (*s++ & 0x3F);
        } else if ((*s & 0xF0) == 0xE0) {
            cp = (*s++ & 0x0F) << 12;
            if (*s) cp |= (*s++ & 0x3F) << 6;
            if (*s) cp |= (*s++ & 0x3F);
        } else if ((*s & 0xF8) == 0xF0) {
            cp = (*s++ & 0x07) << 18;
            if (*s) cp |= (*s++ & 0x3F) << 12;
            if (*s) cp |= (*s++ & 0x3F) << 6;
            if (*s) cp |= (*s++ & 0x3F);
        } else {
            s++; cp = 0xFFFD; /* 不正バイト → 置換文字 */
        }

        if (cp < 0x10000) {
            /* BMP: 2バイト */
            buf[out++] = (cp >> 8) & 0xFF;
            buf[out++] = cp & 0xFF;
        } else {
            /* サプリメンタリ: サロゲートペア */
            cp -= 0x10000;
            unsigned int hi = 0xD800 + (cp >> 10);
            unsigned int lo = 0xDC00 + (cp & 0x3FF);
            buf[out++] = (hi >> 8) & 0xFF;
            buf[out++] = hi & 0xFF;
            buf[out++] = (lo >> 8) & 0xFF;
            buf[out++] = lo & 0xFF;
        }

        /* バッファ拡張（念のため） */
        if ((size_t)(out + 8) >= buf_capacity) {
            buf_capacity *= 2;
            buf = (unsigned char *)fz_realloc(ctx, buf, buf_capacity);
        }
    }

    pdf_obj *obj = pdf_new_string(ctx, (const char *)buf, out);
    fz_free(ctx, buf);
    return obj;
}

/* ------------------------------------------------------------------ */
/* kozou_set_pdf_info_key                                              */
/*                                                                     */
/* PDF ファイルを開き、/Info 辞書の指定キーに値を設定して保存する。   */
/* UTF-8 入力を BOM 付き UTF-16 BE に変換して格納する。               */
/* ------------------------------------------------------------------ */
void kozou_set_pdf_info_key(
    fz_context   *ctx,
    const char   *path,
    const char   *key,
    const char   *value,
    FfiResult    *result)
{
    pdf_document *pdf = NULL;


    fz_try(ctx) {

        /* PDF を読み書きモードで開く */
        pdf = pdf_open_document(ctx, path);

        /* trailer から /Info を取得。なければ新規作成 */
        pdf_obj *trailer = pdf_trailer(ctx, pdf);
        pdf_obj *info    = pdf_dict_get(ctx, trailer, PDF_NAME(Info));

        if (!info || pdf_is_null(ctx, info)) {
            /* /Info 辞書を新規作成して trailer に追加 */
            info = pdf_add_new_dict(ctx, pdf, 4);
            pdf_dict_put(ctx, trailer, PDF_NAME(Info), info);
            pdf_drop_obj(ctx, info);
            /* trailer に追加した後、再取得 */
            info = pdf_dict_get(ctx, trailer, PDF_NAME(Info));
        }

        /* 間接参照を解決する */
        info = pdf_resolve_indirect(ctx, info);

        /* UTF-8 → BOM 付き UTF-16 BE (非ASCII含む場合) で格納 */
        pdf_obj *key_obj = pdf_new_name(ctx, key);
        pdf_obj *val_obj = utf8_to_pdf_string_obj(ctx, value);
        pdf_dict_put(ctx, info, key_obj, val_obj);
        pdf_drop_obj(ctx, val_obj);
        pdf_drop_obj(ctx, key_obj);

        /* do_incremental = 0: 新規作成 PDF にも対応するため通常保存。*/
        pdf_write_options opts = pdf_default_write_options;
        opts.do_incremental = 0;
        opts.do_garbage     = 0;
        opts.do_compress    = 0;

        pdf_save_document(ctx, pdf, path, &opts);

        set_ok(result);
    }
    fz_always(ctx) {
        if (pdf) pdf_drop_document(ctx, pdf);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
    }
}

/* ------------------------------------------------------------------ */
/* kozou_write_pdf_info                                                */
/*                                                                     */
/* PDF ファイルを1回だけ開き、複数の /Info キーをまとめて書き込んで   */
/* 1回だけ保存するバッチ関数。                                         */
/* PdfDocument::new() で作成した新規 PDF にも対応。                   */
/* ------------------------------------------------------------------ */
void kozou_write_pdf_info(
    fz_context  *ctx,
    const char  *path,
    const char **keys,
    const char **values,
    int          count,
    FfiResult   *result)
{
    pdf_document *pdf  = NULL;
    pdf_obj      *info = NULL;

    fz_try(ctx) {

        pdf = pdf_open_document(ctx, path);

        /* --- /Info 辞書を取得または新規作成 --- */
        pdf_obj *trailer = pdf_trailer(ctx, pdf);

        /* trailer は通常 direct dict だが念のため解決する */
        if (pdf_is_indirect(ctx, trailer))
            trailer = pdf_resolve_indirect(ctx, trailer);

        pdf_obj *info_ref = pdf_dict_get(ctx, trailer, PDF_NAME(Info));

        if (info_ref && !pdf_is_null(ctx, info_ref)) {
            /* 既存 /Info: 間接参照を解決して実体を取得 */
            info = pdf_resolve_indirect(ctx, info_ref);
        } else {
            /* /Info がない（新規 PDF など）: オブジェクトとして追加 */
            /* pdf_add_new_dict: xref に登録された新規辞書オブジェクトを返す */
            info = pdf_add_new_dict(ctx, pdf, count > 0 ? count : 8);

            /* trailer の /Info に間接参照として設定 */
            pdf_dict_put(ctx, trailer, PDF_NAME(Info), info);

            /* pdf_add_new_dict が返したオブジェクトは既に xref 登録済み
             * なので drop して trailer 経由で再取得 */
            pdf_drop_obj(ctx, info);
            info = pdf_resolve_indirect(ctx,
                       pdf_dict_get(ctx, trailer, PDF_NAME(Info)));
        }

        /* --- 各キー/値を書き込む --- */
        for (int i = 0; i < count; i++) {
            if (!keys[i] || !values[i]) continue;
            pdf_obj *key_obj = pdf_new_name(ctx, keys[i]);
            /* UTF-8 → BOM 付き UTF-16 BE に変換して格納 */
            pdf_obj *val_obj = utf8_to_pdf_string_obj(ctx, values[i]);
            pdf_dict_put(ctx, info, key_obj, val_obj);
            pdf_drop_obj(ctx, val_obj);
            pdf_drop_obj(ctx, key_obj);
        }

        /* --- 保存 ---
         * do_incremental = 0: 新規 PDF には /Info が xref にないため
         *                      インクリメンタル保存では追加できない。
         *                      通常保存（全体再書き込み）を使う。
         * do_garbage = 0:     メタデータ追加のみなので gc 不要。
         * do_compress = 0:    圧縮状態を変えない。                 */
        pdf_write_options opts = pdf_default_write_options;
        opts.do_incremental = 0;
        opts.do_garbage     = 0;
        opts.do_compress    = 0;

        pdf_save_document(ctx, pdf, path, &opts);

        set_ok(result);
    }
    fz_always(ctx) {
        if (pdf) pdf_drop_document(ctx, pdf);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
    }
}

/* ------------------------------------------------------------------ */
/* kozou_get_pdf_info_key                                              */
/*                                                                     */
/* PDF /Info 辞書から指定キーの文字列値を取得してバッファにコピーする。*/
/* UTF-16 BE 文字列 (BOM \xfe\xff 付き) を UTF-8 に変換して返す。     */
/*                                                                     */
/* 引数:                                                               */
/*   ctx     - MuPDF コンテキスト                                     */
/*   path    - 対象 PDF ファイルパス                                   */
/*   key     - /Info キー名 ("Title", "Author" 等)                    */
/*   buf     - 出力バッファ (UTF-8)                                    */
/*   buf_len - バッファサイズ (ヌル終端含む)                          */
/*   result  - 成功/失敗を返す FfiResult                              */
/*                                                                     */
/* 返り値: コピーしたバイト数（ヌル終端含まず）。0 なら未設定/エラー。*/
/* ------------------------------------------------------------------ */
int kozou_get_pdf_info_key(
    fz_context *ctx,
    const char *path,
    const char *key,
    char       *buf,
    int         buf_len,
    FfiResult  *result)
{
    pdf_document *pdf = NULL;
    int copied = 0;

    if (buf && buf_len > 0) buf[0] = '\0';

    fz_try(ctx) {

        pdf = pdf_open_document(ctx, path);

        pdf_obj *trailer = pdf_trailer(ctx, pdf);
        pdf_obj *info    = pdf_dict_get(ctx, trailer, PDF_NAME(Info));

        if (info && !pdf_is_null(ctx, info)) {
            info = pdf_resolve_indirect(ctx, info);
            pdf_obj *key_name = pdf_new_name(ctx, key);
            pdf_obj *val = pdf_dict_get(ctx, info, key_name);
            pdf_drop_obj(ctx, key_name);

            if (val && !pdf_is_null(ctx, val)) {
                val = pdf_resolve_indirect(ctx, val);

                if (pdf_is_string(ctx, val)) {
                    /* MuPDF 1.28: pdf_to_text_string(ctx, obj) は
                     * PDFDocEncoding / UTF-16 BE を自動で UTF-8 に変換して返す。
                     * 返り値は内部バッファへのポインタのため fz_free 不要。 */
                    const char *utf8 = pdf_to_text_string(ctx, val);
                    if (utf8 && buf && buf_len > 1) {
                        int len = (int)strlen(utf8);
                        int to_copy = len < buf_len - 1 ? len : buf_len - 1;
                        memcpy(buf, utf8, to_copy);
                        buf[to_copy] = '\0';
                        copied = to_copy;
                    }
                } else if (pdf_is_name(ctx, val)) {
                    /* /Name オブジェクトとして格納されている場合（稀）*/
                    const char *name_ptr = pdf_to_name(ctx, val);
                    if (name_ptr && name_ptr[0] && buf && buf_len > 1) {
                        int len = (int)strlen(name_ptr);
                        int to_copy = len < buf_len - 1 ? len : buf_len - 1;
                        memcpy(buf, name_ptr, to_copy);
                        buf[to_copy] = '\0';
                        copied = to_copy;
                    }
                }
            }
        }
        set_ok(result);
    }
    fz_always(ctx) {
        if (pdf) pdf_drop_document(ctx, pdf);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
        copied = 0;
    }
    return copied;
}

/* ------------------------------------------------------------------ */
/* kozou_convert_to_pdf                                                */
/*                                                                     */
/* mutool convert と同等のフローで非 PDF を PDF に変換する。           */
/*                                                                     */
/* mutool convert との違い:                                            */
/*   1. fz_layout_document を呼んでレイアウトを確定する                */
/*   2. pdf_page_write + fz_run_page でページを PDF に変換する          */
/*   3. gc=4 で保存する                                                */
/*                                                                     */
/* mupdf_convert_to_pdf_internal との違い:                             */
/*   - fz_layout_document を呼ぶ（reflowable 文書のオーバーラップ修正）*/
/*   - 直接 pdf_save_document で gc=4 付き保存まで行う                 */

/* ------------------------------------------------------------------ */
/* kozou_resolved_box_origin                                            */
/*                                                                     */
/* 「解決済み CropBox」(/CropBox を /MediaBox と intersect し、正規化   */
/* したもの。無ければ /MediaBox そのもの)の左下座標を返す。            */
/*                                                                     */
/* fz_bound_page が返す bounds は常に (0,0) 起点に正規化されている     */
/* (MuPDF がこの「解決済み CropBox」原点を (0,0) に平行移動してから     */
/* レンダリングするため)。そのため bounds.x0/y0 は常に 0 になり、元の  */
/* ページが /MediaBox 原点からどれだけオフセットしているかの情報が     */
/* 失われる。                                                          */
/*                                                                     */
/* kozou_rasterize 系の関数はページ全体を「画像1枚だけの新規ページ」に  */
/* 置き換えるが、これまでは新規ページの /MediaBox を常に               */
/* {0,0,pw_pt,ph_pt} にしていたため、元ページが /MediaBox 原点から      */
/* オフセットした位置に /CropBox を持つ場合 (スキャンPDFの余白カット、  */
/* 印刷用ブリードなど) に出力 PDF の座標系が元ページと食い違っていた。  */
/* kozou_compose_image_pdf_keep_text で確立したのと同じ「解決済み       */
/* CropBox の左下座標」を使うことで、この食い違いを解消する。           */
/*                                                                     */
/* 入力が PDF でない、または /MediaBox が取得できない場合は             */
/* bounds.x0/y0 (通常は 0,0) をそのまま返す (フォールバック)。          */

/* ------------------------------------------------------------------ */
/* kozou_compute_supersample_mult / kozou_render_page_to_pixmap        */
/*                                                                     */
/* 「画像化」機能で、指定 dpi が低いときに細い罫線・ヘアラインが       */
/* MuPDFのラスタライズ時にサブピクセル位相の影響でフェード/消失する   */
/* 問題への対策。内部を supersample_max 倍の高dpiでレンダリングして   */
/* から、目標dpi相当のサイズへ fz_scale_pixmap で高品質ダウンサンプル */
/* する。最終的な出力画素数・ファイルサイズは変わらない。             */
/*                                                                     */
/* 倍率の決定方針 (ページ単位で判定):                                 */
/*   - dpi >= KOZOU_SUPERSAMPLE_DPI_THRESHOLD (300) の場合は元々      */
/*     ヘアライン消失が起きないため無効(倍率1)                        */
/*   - 内部dpiは絶対値として KOZOU_SUPERSAMPLE_ABS_DPI_CAP (600) を   */
/*     超えない                                                       */
/*   - 内部一時ビットマップの総画素数が                                */
/*     KOZOU_SUPERSAMPLE_MAX_PIXELS (既定 5,000万px) を超えない        */
/*   - 呼び出し側が指定した上限 (supersample_max, 1で無効/最大6を想定) */
/*     を超えない                                                     */
/*                                                                     */
/* supersample_max <= 1 は「オプション無効」を意味し、この場合は既存  */
/* の直接描画パスと完全に同一の挙動になる(挙動・性能の後方互換性)。   */
/* ------------------------------------------------------------------ */
#define KOZOU_SUPERSAMPLE_DPI_THRESHOLD   300.0f
#define KOZOU_SUPERSAMPLE_ABS_DPI_CAP     600.0f
#define KOZOU_SUPERSAMPLE_MAX_PIXELS      50000000.0  /* 5,000万px ≈ RGBで約143MB */

static int kozou_compute_supersample_mult(
    float dpi, int supersample_max, float target_w_px, float target_h_px)
{
    if (supersample_max <= 1) return 1;
    if (dpi <= 0.0f) return 1;
    if (dpi >= KOZOU_SUPERSAMPLE_DPI_THRESHOLD) return 1;

    int by_abs_dpi = (int)floorf(KOZOU_SUPERSAMPLE_ABS_DPI_CAP / dpi);
    if (by_abs_dpi < 1) by_abs_dpi = 1;

    double target_px = (double)target_w_px * (double)target_h_px;
    int by_mem = supersample_max;
    if (target_px > 0.0) {
        double m = sqrt(KOZOU_SUPERSAMPLE_MAX_PIXELS / target_px);
        by_mem = (int)floor(m);
        if (by_mem < 1) by_mem = 1;
    }

    int mult = supersample_max;
    if (by_abs_dpi < mult) mult = by_abs_dpi;
    if (by_mem   < mult) mult = by_mem;
    if (mult < 1) mult = 1;
    return mult;
}

/* ------------------------------------------------------------------ */
/* kozou_fit_page: ページ全体にぴったり合わせたラスタライズ寸法・倍率  */
/*                                                                     */
/* 目標画素数 w×h は従来どおり fz_round_rect(ページ範囲×dpi/72) で決める */
/* が、ページ寸法×dpi/72 が整数でない場合 (例: 842.25pt×2 = 1684.5px   */
/* → 1685px) に、従来のように一様倍率 dpi/72 のまま 1685px 分を        */
/* ページ寸法 842.25pt に貼ると、画素格子とページが 0.5px 分食い違い、  */
/* 画像全体がページ下方ほど大きく (最大 0.5px = 72/dpi/2 pt) ずれる。   */
/* そこで描画の倍率を軸ごとに sx = w/ページ幅、sy = h/ページ高 とし、   */
/* 画素格子がページ範囲にちょうど一致するようにする。画像の配置は      */
/* 従来どおりページ寸法 (pw×ph) ぴったりに貼ればよい。                 */
/* sx, sy は dpi/72 に対して高々 0.5px/画素数 しか違わない (A4・144dpi  */
/* で約 0.03%) ので、dpi の意味は実質変わらない。                      */
/*                                                                     */
/* ページ座標 → 画素座標の変換は、必ず x に sx、y に sy を使うこと      */
/* (KozouScale)。一様な dpi/72 を使うと、ページ下方で最大 0.5px の       */
/* 食い違いが出て、描画結果の画素比較やパッチ位置がずれる。            */
/* ------------------------------------------------------------------ */
typedef struct { float x, y; } KozouScale;

typedef struct {
    int        w, h;     /* 目標画素数 */
    KozouScale s;        /* ページ座標(pt) → 画素 の軸ごとの倍率 */
    /* 画像を PDF に貼るときの大きさ(pt)。kozou_fit_page では常にページ寸法
     * (pw×ph) と同じ。kozou_fit_page_uniform では w/s.x × h/s.y で、ページ
     * 寸法より右・下へ最大 1画素分(72/dpi pt 未満)大きい。 */
    float      img_w_pt, img_h_pt;
    /* ページ範囲×倍率 (小数のままの画素数)。w,h との差が、右端列・下端行が
     * ページ範囲に半端にしか入っていないことを表す (kozou_fit_page では 0)。 */
    float      exact_w_px, exact_h_px;
} KozouFit;

static KozouFit kozou_fit_page(fz_rect bounds, float dpi)
{
    KozouFit f;
    float uni = dpi / 72.0f;
    fz_irect bb = fz_round_rect(fz_transform_rect(bounds, fz_scale(uni, uni)));
    float pw = bounds.x1 - bounds.x0;
    float ph = bounds.y1 - bounds.y0;
    f.w = bb.x1 - bb.x0;
    f.h = bb.y1 - bb.y0;
    if (f.w < 1) f.w = 1;
    if (f.h < 1) f.h = 1;
    f.s.x = (pw > 0.0f) ? (float)f.w / pw : uni;
    f.s.y = (ph > 0.0f) ? (float)f.h / ph : uni;
    f.img_w_pt = (pw > 0.0f) ? pw : (float)f.w / uni;
    f.img_h_pt = (ph > 0.0f) ? ph : (float)f.h / uni;
    f.exact_w_px = (float)f.w;
    f.exact_h_px = (float)f.h;
    return f;
}

/* kozou_fit_page_uniform: 縦横とも一様な倍率 dpi/72 を保ったまま (アスペクト比を
 * 変えずに) ページ全体を覆うラスタライズ寸法を決める。
 *
 * 画素数は kozou_fit_page と同じ (ページ範囲×dpi/72 を外側へ丸めた整数) だが、
 * 余り(例: 842.25pt×2=1684.5px → 1685px の 0.5px 分)を倍率の変更で吸収せず、
 * 画像の左上をページ左上に合わせたまま、右端・下端へはみ出させる。はみ出し部分は
 * 表示領域 (MediaBox/CropBox) の外なので表示されない。img_w_pt/img_h_pt が
 * 貼り付け寸法 (= 画素数 / 倍率)。ページ座標→画素座標の変換は kozou_fit_page と同じ
 * く (pt - 原点) × s.x, s.y で、左上基準なので呼び出し側の式は変わらない。
 * ただし画像の貼り付け位置は下端基準ではなく、上端をページ上端に合わせること:
 *   cm = img_w_pt 0 0 img_h_pt  mb_x0  (mb_y0 + ph_pt - img_h_pt) */
static KozouFit kozou_fit_page_uniform(fz_rect bounds, float dpi)
{
    KozouFit f;
    float uni = dpi / 72.0f;
    fz_irect bb = fz_round_rect(fz_transform_rect(bounds, fz_scale(uni, uni)));
    float pw = bounds.x1 - bounds.x0;
    float ph = bounds.y1 - bounds.y0;
    f.w = bb.x1 - bb.x0;
    f.h = bb.y1 - bb.y0;
    if (f.w < 1) f.w = 1;
    if (f.h < 1) f.h = 1;
    f.s.x = uni;
    f.s.y = uni;
    f.img_w_pt = (float)f.w / uni;
    f.img_h_pt = (float)f.h / uni;
    f.exact_w_px = pw * uni;
    f.exact_h_px = ph * uni;
    return f;
}

/* 右端列・下端行が、ページ範囲に半端にしか入っていない場合 (exact と w,h の差が
 * 0.001px 超) に、その列・行を1つ内側の列・行の複製で置き換える。
 * 半端な列・行には、表示領域の外側にある原本の内容 (裁ち落とし・トンボ・はみ出した
 * 画像など) が混ざる。表示領域の外は見えないが、画像から取り出せてしまうため、
 * 原本と無関係なダミー(内側の複製)にしておく。fit が kozou_fit_page の場合は
 * 差が 0 なので何もしない。 */
static void kozou_replicate_partial_edges(fz_pixmap *pix, const KozouFit *fit)
{
    if (!pix || !fit || pix->w < 2 || pix->h < 2) return;
    size_t n = (size_t)pix->n;
    size_t stride = (size_t)pix->stride;
    unsigned char *s = pix->samples;
    if ((float)pix->w - fit->exact_w_px > 0.001f) {
        for (int y = 0; y < pix->h; y++) {
            unsigned char *row = s + (size_t)y * stride;
            memcpy(row + (size_t)(pix->w - 1) * n, row + (size_t)(pix->w - 2) * n, n);
        }
    }
    if ((float)pix->h - fit->exact_h_px > 0.001f) {
        memcpy(s + (size_t)(pix->h - 1) * stride,
               s + (size_t)(pix->h - 2) * stride, (size_t)pix->w * n);
    }
}

/* 画像化(kozou_rasterize)で使う寸法の選択。1 なら縦横同一倍率+右端・下端調整方式、
 * 0 なら従来の縦横別倍率 (kozou_fit_page) に戻る。 */
#define KOZOU_RASTER_UNIFORM_FIT 1
static KozouFit kozou_fit_page_for_raster(fz_rect bounds, float dpi)
{
#if KOZOU_RASTER_UNIFORM_FIT
    return kozou_fit_page_uniform(bounds, dpi);
#else
    return kozou_fit_page(bounds, dpi);
#endif
}

/* 大きさ(画素数)だけを見る処理 (文字サイズ×倍率など) 用の代表値 */
static float kozou_scale_mean(KozouScale s) { return 0.5f * (s.x + s.y); }

/* ページを画素にレンダリングする描画デバイスの生成。
 * 通常の fz_new_draw_device は、画像を描くとき、画像の矩形を整数画素の格子へ
 * 「外側に」スナップする (左上を切り下げ、右下を切り上げる)。このため、画像の
 * 4辺は平均で約 0.5 画素ずつ外へはみ出し (144dpi で縦横とも約 +1 画素大きく
 * なる)、写真の外周が原本より余分に見える・位置が少しずれる原因になっていた。
 * fz_new_draw_device_type3 は、このスナップを行わない (画像の端は縮尺時の
 * アルファで半端な画素に正しく反映される)。それ以外の描画は通常と同じ
 * (MuPDF 内の FZ_DRAWDEV_FLAGS_TYPE3 は、画像のスナップの有無にのみ使われる)。
 * 背景・覆い層・差分検出が同じ画素格子で一致するよう、ページ描画はすべてこれで行う。 */
static fz_device *kozou_new_page_draw_device(fz_context *ctx, fz_matrix transform, fz_pixmap *dest)
{
    return fz_new_draw_device_type3(ctx, transform, dest);
}

/* 文字を、グリフの画像 (ビットマップ) ではなく輪郭 (パス) で描く fill_text。
 *
 * MuPDF の通常のテキスト描画は、グリフのビットマップを画素格子に丸めた位置へ貼る
 * (draw-glyph.c の fz_subpixel_adjust: 縦は常に整数画素、横も大きい文字 (48px 以上)
 * では整数画素に丸める)。このため、文字の位置が最大 0.5 画素 (144dpi で 0.25pt) ずれる。
 * 隠し直しパッチは、この描画結果 (元ページ全体 = full) の画素を焼き込むので、
 * ビューアがベクターで描く文字より、パッチの中の文字が少しずれて見える
 * (キラキラが重なった大きな文字で目立つ)。輪郭で描けば、丸めずに正確な位置に出る
 * (MuPDF 自身も、ビットマップにできないグリフはこの方法で描いている)。
 *
 * Type3 フォントは輪郭を取れないので、従来の描画に任せる。
 * 元の fill_text は、どの描画デバイスでも同じ関数なので、作成のたびに控える。 */
typedef void (*KozouFillTextFn)(fz_context *, fz_device *, const fz_text *, fz_matrix,
                                fz_colorspace *, const float *, float, fz_color_params);
static KozouFillTextFn kozou_draw_fill_text_orig = NULL;

static void kozou_exact_fill_text(
    fz_context *ctx, fz_device *dev, const fz_text *text, fz_matrix ctm,
    fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    int use_orig = (dev->fill_path == NULL);
    for (fz_text_span *span = text->head; span && !use_orig; span = span->next)
        if (!span->font || fz_font_t3_procs(ctx, span->font)) use_orig = 1;
    if (use_orig) {
        if (kozou_draw_fill_text_orig)
            kozou_draw_fill_text_orig(ctx, dev, text, ctm, cs, color, alpha, cp);
        return;
    }
    for (fz_text_span *span = text->head; span; span = span->next) {
        fz_matrix tm = span->trm;
        for (int i = 0; i < span->len; i++) {
            int gid = span->items[i].gid;
            if (gid < 0) continue;
            tm.e = span->items[i].x;
            tm.f = span->items[i].y;
            fz_path *path = fz_outline_glyph(ctx, span->font, gid, tm);
            if (!path) continue;
            fz_try(ctx)
                dev->fill_path(ctx, dev, path, 0, ctm, cs, color, alpha, cp);
            fz_always(ctx)
                fz_drop_path(ctx, path);
            fz_catch(ctx)
                fz_rethrow(ctx);
        }
    }
}

/* 縁取り (文字の輪郭線) も同じ理由で丸められるので、同様に輪郭で描く。 */
typedef void (*KozouStrokeTextFn)(fz_context *, fz_device *, const fz_text *, const fz_stroke_state *,
                                  fz_matrix, fz_colorspace *, const float *, float, fz_color_params);
static KozouStrokeTextFn kozou_draw_stroke_text_orig = NULL;

static void kozou_exact_stroke_text(
    fz_context *ctx, fz_device *dev, const fz_text *text, const fz_stroke_state *stroke,
    fz_matrix ctm, fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    int use_orig = (dev->stroke_path == NULL);
    for (fz_text_span *span = text->head; span && !use_orig; span = span->next)
        if (!span->font || fz_font_t3_procs(ctx, span->font)) use_orig = 1;
    if (use_orig) {
        if (kozou_draw_stroke_text_orig)
            kozou_draw_stroke_text_orig(ctx, dev, text, stroke, ctm, cs, color, alpha, cp);
        return;
    }
    for (fz_text_span *span = text->head; span; span = span->next) {
        fz_matrix tm = span->trm;
        for (int i = 0; i < span->len; i++) {
            int gid = span->items[i].gid;
            if (gid < 0) continue;
            tm.e = span->items[i].x;
            tm.f = span->items[i].y;
            fz_path *path = fz_outline_glyph(ctx, span->font, gid, tm);
            if (!path) continue;
            fz_try(ctx)
                dev->stroke_path(ctx, dev, path, stroke, ctm, cs, color, alpha, cp);
            fz_always(ctx)
                fz_drop_path(ctx, path);
            fz_catch(ctx)
                fz_rethrow(ctx);
        }
    }
}

/* kozou_new_page_draw_device の、文字を輪郭で描く版 (上の説明を参照)。 */
static fz_device *kozou_new_page_draw_device_exact(fz_context *ctx, fz_matrix transform, fz_pixmap *dest)
{
    fz_device *dev = fz_new_draw_device_type3(ctx, transform, dest);
    if (dev->fill_text && dev->fill_text != kozou_exact_fill_text) {
        kozou_draw_fill_text_orig = dev->fill_text;
        dev->fill_text = kozou_exact_fill_text;
    }
    if (dev->stroke_text && dev->stroke_text != kozou_exact_stroke_text) {
        kozou_draw_stroke_text_orig = dev->stroke_text;
        dev->stroke_text = kozou_exact_stroke_text;
    }
    return dev;
}

/* 汎用の低レベルプリミティブ: 与えられた ctm・目標サイズでページを
 * pixmap にレンダリングする。mult<=1 なら直接描画(従来と同一)。
 * mult>1 なら ctm をさらに mult 倍したデバイス空間で一時的に描いてから
 * fz_scale_pixmap で目標サイズ(target_w×target_h)へ高品質ダウンサンプル
 * する。exclude_text はテキスト描画を無効化するかどうか。
 * page には fz_run_page で描画できるもの(fz_page* または面付けの
 * サブページ)を渡す。                                                */
static fz_pixmap *kozou_render_ctm_to_pixmap_ex(
    fz_context *ctx, fz_page *page, fz_matrix ctm,
    int target_w, int target_h, int mult, int exclude_text, int exact_text)
{
    fz_colorspace *rgb = fz_device_rgb(ctx);
    fz_irect target_bbox = { 0, 0, target_w, target_h };
    fz_pixmap *pixmap = NULL;

    if (mult <= 1) {
        pixmap = fz_new_pixmap_with_bbox(ctx, rgb, target_bbox, NULL, 0);
        fz_clear_pixmap_with_value(ctx, pixmap, 0xff);
        fz_device *draw_dev = (exact_text ? kozou_new_page_draw_device_exact(ctx, ctm, pixmap)
                                       : kozou_new_page_draw_device(ctx, ctm, pixmap));
        if (exclude_text) {
            draw_dev->fill_text        = NULL;
            draw_dev->stroke_text      = NULL;
            draw_dev->clip_text        = NULL;
            draw_dev->clip_stroke_text = NULL;
            draw_dev->ignore_text      = NULL;
        }
        fz_try(ctx) {
            fz_run_page(ctx, page, draw_dev, fz_identity, NULL);
            fz_close_device(ctx, draw_dev);
        }
        fz_always(ctx) { fz_drop_device(ctx, draw_dev); }
        fz_catch(ctx) {
            fz_drop_pixmap(ctx, pixmap);
            fz_rethrow(ctx);
        }
    } else {
        /* ctm 全体を mult 倍したデバイス空間で描画してから縮小する。
         * fz_concat(ctm, scale) = 「ctmを適用した後にscaleを適用」
         * なので、ctm に平行移動(中央寄せ等)が含まれていても、結果は
         * 全体が mult 倍された座標系になり、後で正しく縮小できる。   */
        fz_matrix big_ctm = fz_concat(ctm, fz_scale((float)mult, (float)mult));
        fz_irect  big_bbox = { 0, 0, target_w * mult, target_h * mult };
        fz_pixmap *big = fz_new_pixmap_with_bbox(ctx, rgb, big_bbox, NULL, 0);
        fz_clear_pixmap_with_value(ctx, big, 0xff);

        fz_try(ctx) {
            fz_device *draw_dev = (exact_text ? kozou_new_page_draw_device_exact(ctx, big_ctm, big)
                                           : kozou_new_page_draw_device(ctx, big_ctm, big));
            if (exclude_text) {
                draw_dev->fill_text        = NULL;
                draw_dev->stroke_text      = NULL;
                draw_dev->clip_text        = NULL;
                draw_dev->clip_stroke_text = NULL;
                draw_dev->ignore_text      = NULL;
            }
            fz_try(ctx) {
                fz_run_page(ctx, page, draw_dev, fz_identity, NULL);
                fz_close_device(ctx, draw_dev);
            }
            fz_always(ctx) { fz_drop_device(ctx, draw_dev); }
            fz_catch(ctx) { fz_rethrow(ctx); }

            /* この結果はJPEG/PNGとして保存するか、他のpixmapへ行単位
             * コピーするだけなので、x/yオフセット(MuPDF内部合成用の
             * メタデータ)は0,0で構わない。使うのは幅・高さと画素内容。*/
            pixmap = fz_scale_pixmap(ctx, big,
                0.0f, 0.0f, (float)target_w, (float)target_h, NULL);
            if (!pixmap)
                fz_throw(ctx, FZ_ERROR_GENERIC,
                         "kozou: supersample downscale failed");
        }
        fz_always(ctx) { fz_drop_pixmap(ctx, big); }
        fz_catch(ctx) { fz_rethrow(ctx); }
    }

    return pixmap;
}

/* ページを pixmap にレンダリングする共通ヘルパー(bounds+dpiベース)。
 * supersample_max > 1 かつ dpi がしきい値未満の場合は、内部を高dpiで
 * レンダリングしてから目標サイズへ高品質ダウンサンプリングする。
 * exclude_text が真の場合はテキスト描画コールバックを無効化する
 * (kozou_compose_image_pdf_keep_text の背景画像生成用)。
 * *out_ctm / *out_bbox には「目標(最終)dpiでの」ctm/bbox を返す
 * (呼び出し側は従来通りこれを使って配置座標を計算できる)。         */
static fz_pixmap *kozou_render_page_to_pixmap_fit_ex(
    fz_context *ctx, fz_page *page, fz_rect bounds,
    float dpi, int supersample_max, int exclude_text, int exact_text,
    KozouFit fit, fz_matrix *out_ctm, fz_irect *out_bbox)
{
    fz_matrix ctm  = fz_scale(fit.s.x, fit.s.y);
    fz_irect  bbox = fz_round_rect(fz_transform_rect(bounds, ctm));

    int target_w = fit.w;
    int target_h = fit.h;
    int mult = kozou_compute_supersample_mult(
        dpi, supersample_max, (float)target_w, (float)target_h);

    fz_pixmap *pixmap = kozou_render_ctm_to_pixmap_ex(
        ctx, page, ctm, target_w, target_h, mult, exclude_text, exact_text);
    kozou_replicate_partial_edges(pixmap, &fit);

    if (out_ctm)  *out_ctm  = ctm;
    if (out_bbox) *out_bbox = bbox;
    return pixmap;
}

/* ------------------------------------------------------------------ */
/* kozou_rasterize                                                     */
/*                                                                     */
/* 各ページを DPI 指定でラスタライズして画像ページの PDF を生成する。   */
/* Type3 フォントを含む PDF でも動作する。                             */
/*                                                                     */
/* 方式:                                                               */
/*   1. fz_new_draw_device でページを pixmap にレンダリング             */
/*   2. pixmap を tmp_dir 内の一時ファイル (JPEG/PNG) に保存           */
/*   3. fz_new_image_from_file で fz_image を作成                     */
/*   4. pdf_add_image で PDF の xref に XObject として登録             */
/*   5. コンテンツストリームに cm + Do オペレータを手動で書く          */
/*   6. pdf_add_page + pdf_insert_page でページを追加                 */
/*   7. fz_always ブロックで一時ファイルを必ず削除                    */
/*                                                                     */
/* use_png      : 0=JPEG, 1=PNG                                       */
/* tmp_dir      : 一時ファイルを置くディレクトリ (pdf-kozou temp dir)  */
/*                NULL の場合は output と同じディレクトリを使う        */
/* page_indices : 0ベースのページ番号配列。NULL の場合は全ページ対象。 */
/* page_indices_len: page_indices の要素数。                           */

/* ------------------------------------------------------------------ */
/* kozou_rasterize_no_text                                             */
/*                                                                     */
/* kozou_rasterize と同じ手順だが、draw device の作成直後に            */
/* テキスト系コールバック (fill_text/stroke_text/clip_text/            */
/* clip_stroke_text/ignore_text) を NULL にしてから fz_run_page する。 */
/* fz_device のディスパッチ関数 (fz_fill_text 等) はコールバックが     */
/* NULL の場合そのオペレータを単に無視する設計になっている            */
/* (全デバイスが全メソッドを実装するわけではないための標準動作)。     */
/* これにより「テキスト(Type3グリフ含む)を一切描画しない背景画像」    */
/* を作れる。Type3 グリフの描画も内部的には fill_text 経由で           */
/* ディスパッチされるため、通常フォントと同様に除外される。            */
/*                                                                     */
/* 画像PDF化機能 (フォントを残す版) の Stage 1: 背景画像生成のみ。      */
/* ページのコンテンツストリーム側 (非テキスト演算子の除去 + 背景画像   */
/* の合成) は Stage 2 で別途実装する。                                 */

/* ------------------------------------------------------------------ */
/* kozou_compose_image_pdf_keep_text 用ヘルパー                        */
/* ------------------------------------------------------------------ */

/* バッファ中の BI ... ID ... EI (インライン画像) を丸ごと除去する。
 * インライン画像の ID~EI 間は任意のバイナリデータであり、'\n' を
 * 含みうるため、行単位ではなくバイト単位で走査する必要がある。
 * EI は前後を空白/デリミタで区切られたトークンとして探す
 * (バイナリデータの中に偶然 "EI" という2バイトが現れても、
 *  前がホワイトスペースであることを要求することで多くの誤検出を防ぐ)。*/
static fz_buffer *kozou_strip_inline_images(fz_context *ctx, fz_buffer *in_buf)
{
    unsigned char *d = NULL;
    size_t n = fz_buffer_storage(ctx, in_buf, &d);
    fz_buffer *out = fz_new_buffer(ctx, n + 16);
    if (!d || n == 0) return out;

    size_t i = 0;
    while (i < n) {
        /* "BI" をトークン境界付きで探す */
        if (d[i] == 'B' && i + 1 < n && d[i+1] == 'I' &&
            (i == 0 || d[i-1] == ' ' || d[i-1] == '\n' || d[i-1] == '\r' || d[i-1] == '\t') &&
            (i + 2 >= n || d[i+2] == ' ' || d[i+2] == '\n' || d[i+2] == '\r' || d[i+2] == '\t')) {
            /* BI から EI までスキップして出力しない */
            size_t j = i + 2;
            size_t ei_pos = n; /* 見つからなければ末尾まで */
            while (j + 1 < n) {
                if (d[j] == 'E' && d[j+1] == 'I' &&
                    (d[j-1] == ' ' || d[j-1] == '\n' || d[j-1] == '\r' || d[j-1] == '\t') &&
                    (j + 2 >= n || d[j+2] == ' ' || d[j+2] == '\n' || d[j+2] == '\r' || d[j+2] == '\t')) {
                    ei_pos = j + 2;
                    break;
                }
                j++;
            }
            i = ei_pos;
            continue;
        }
        fz_append_byte(ctx, out, d[i]);
        i++;
    }
    return out;
}

/* PDF コンテンツストリームの簡易字句解析用トークン。
 * 行区切りに依存せず、1行に複数演算子が書かれていても正しく
 * 演算子単位で処理できるようにするため導入。
 * 括弧文字列 "(...)" はエスケープ考慮のバランス走査で1トークンとして
 * 扱い、内部にある f/Do/sh 等の文字列を誤って演算子と解釈しない。 */
typedef struct { size_t start, end; } kozou_tok;

static size_t kozou_next_token(const char *s, size_t len, size_t pos, kozou_tok *out)
{
    while (pos < len && (s[pos]==' '||s[pos]=='\t'||s[pos]=='\r'||s[pos]=='\n')) pos++;
    if (pos >= len) { out->start = out->end = pos; return pos; }

    char c0 = s[pos];

    if (c0 == '(') {
        size_t start = pos; int depth = 1; pos++;
        while (pos < len && depth > 0) {
            if (s[pos] == '\\' && pos + 1 < len) { pos += 2; continue; }
            if (s[pos] == '(') depth++;
            else if (s[pos] == ')') depth--;
            pos++;
        }
        out->start = start; out->end = pos; return pos;
    }
    if (c0 == '<' && pos + 1 < len && s[pos+1] == '<') {
        size_t start = pos; int depth = 1; pos += 2;
        while (pos < len && depth > 0) {
            if (s[pos]=='<' && pos+1<len && s[pos+1]=='<') { depth++; pos+=2; continue; }
            if (s[pos]=='>' && pos+1<len && s[pos+1]=='>') { depth--; pos+=2; continue; }
            pos++;
        }
        out->start = start; out->end = pos; return pos;
    }
    if (c0 == '<') {
        size_t start = pos; pos++;
        while (pos < len && s[pos] != '>') pos++;
        if (pos < len) pos++;
        out->start = start; out->end = pos; return pos;
    }
    if (c0=='['||c0==']'||c0=='{'||c0=='}'||c0=='>') {
        out->start = pos; out->end = pos + 1; return pos + 1;
    }
    /* 名前("/xxx")・数値・演算子キーワードいずれもこの汎用パスで
     * 正しく1トークンとして切り出せる(先頭が '/' でもそれ以外でも、
     * 次のデリミタまで読み進めるだけでよい)。 */
    size_t start = pos;
    pos++;
    while (pos < len) {
        char c = s[pos];
        if (c==' '||c=='\t'||c=='\r'||c=='\n'||c=='('||c==')'||c=='<'||c=='>'||c=='['||c==']'||c=='{'||c=='}'||c=='/') break;
        pos++;
    }
    out->start = start; out->end = pos; return pos;
}

/* "/Name" トークン(先頭に '/' を含む)が指す XObject の Subtype が
 * /Form かどうかを判定する。Form XObject を指す Do は、その名前の
 * エントリが kozou_build_text_only_form で作った新規テキストのみ
 * Formに既に差し替えられている前提のため、Do 呼び出し自体は
 * 保持してよい。Image XObject や名前解決できない場合は 0 を返す
 * (呼び出し側で Do を除去する = 背景画像側に既に焼き込まれている)。*/
static int kozou_do_name_targets_form(fz_context *ctx, pdf_obj *xobj_dict,
                                       const char *name_tok, size_t name_tok_len)
{
    if (!xobj_dict || name_tok_len < 2 || name_tok[0] != '/') return 0;
    size_t name_len = name_tok_len - 1;
    if (name_len == 0 || name_len > 127) return 0;

    char namebuf[128];
    memcpy(namebuf, name_tok + 1, name_len);
    namebuf[name_len] = '\0';

    pdf_obj *xo = pdf_dict_gets(ctx, xobj_dict, namebuf);
    if (!xo) return 0;
    pdf_obj *resolved = pdf_resolve_indirect(ctx, xo);
    pdf_obj *subtype = resolved ? pdf_dict_get(ctx, resolved, PDF_NAME(Subtype)) : NULL;
    return subtype && pdf_name_eq(ctx, subtype, PDF_NAME(Form));
}

/* 定義は本ファイル後方。src 側の Form XObject (常に確実に読める) から
 * テキストだけを残した新規 Form XObject を dst に作成して返す。
 * ネストした Form XObject も再帰的に同じ方法で新規作成する。 */
static pdf_obj *kozou_build_text_only_form(
    fz_context *ctx, pdf_document *dst, pdf_graft_map *gmap,
    pdf_obj *src_xobj, int depth);

/* 定義は本ファイル後方 (kozou_detect_buried_text 系の描画順記録デバイスを
 * 使うため)。部分的に隠れていた文字の「隠し直し」パッチを作って dst に
 * 追加し、それを描く content 片を content_out に追記する。追加した
 * パッチ数を返す。詳細は定義側のコメント参照。 */
/* 層分割プラン (kozou_keeptext_plan_layers の結果)。定義は本ファイル後方。 */
typedef struct KozouLayerPlan KozouLayerPlan;
static KozouLayerPlan *kozou_keeptext_plan_layers(
    fz_context *ctx, fz_page *render_page, fz_rect bounds,
    float dpi, int supersample_max, fz_pixmap *bg_pix);
static void kozou_layer_plan_free(fz_context *ctx, KozouLayerPlan *pl);
static int kozou_keeptext_add_partial_covers(
    fz_context *ctx, pdf_document *dst, fz_page *render_page, fz_rect bounds,
    float dpi, int supersample_max, int page_index,
    fz_pixmap *nt_pix, fz_image *bg_image,
    float mb_x0, float mb_y0, float pw_pt, float ph_pt,
    pdf_obj *xobj_dict, fz_buffer *content_out, KozouLayerPlan *plan);

/* BT 外にある「非テキストの描画命令」を演算子単位で除去する
 * (トークン解析ベース。1行に複数演算子が書かれていても、対象の
 *  演算子とその演算子自身のオペランドだけを正確に取り除き、
 *  同じ行にある q/Q や他の演算子は一切変更しない)。
 *
 * パス構築(m l c v y h re)・クリップ確定(W W*)・パス終端演算子
 * (f F f* S s B B* b b* n) は「パス単位」でまとめて判定する:
 *   - そのパスが W/W* によるクリップに一度も使われていない場合、
 *     パス構築演算子・オペランド・終端演算子を丸ごと削除する。
 *     背景側は既に画像として焼き込まれており、このテキスト専用
 *     Form 側では見た目にも構造(クリップスタック)にも一切影響
 *     しないため、完全に削除して良い。装飾用の複雑なベジェ曲線
 *     イラスト等はこれでファイルサイズを大きく削減できる。
 *   - そのパスが W/W* によるクリップに使われている場合は、パス
 *     構築演算子・W/W* は温存し、実際に塗る/線を引く終端演算子
 *     (f 等)だけを 'n' に置換する(従来の挙動)。クリップ領域の
 *     確定自体は描画を伴わないため安全。単純に削除すると、
 *     直前のパス構築演算子が「未消費のパス」として残ってしまい、
 *     後続の W/W* に予期せず巻き込まれてクリップ領域が壊れる
 *     不具合が実機で確認されているため、この場合は必ず 'n' に
 *     置換してパスを正しく消費する。
 *   - パスの途中に上記以外の未知の演算子(cm/gs/色設定系など)を
 *     挟んでいる場合は、判定を安全側にフォールバックし、従来通り
 *     終端演算子のみ 'n' に置換する(パス構築側は一切変更しない)。
 *
 * 対象 (オペランド1個: 直前の名前トークンも一緒に除去):
 *   sh                    (シェーディング)
 *   Do                    ただし Image XObject を指す場合のみ除去する。
 *     Form XObject を指す場合は演算子・オペランドとも残す。
 * 対象外 (温存する):
 *   q Q cm gs 色設定系      : テキストの位置・色にも影響するため必須。
 * BT ～ ET の内側は無条件でそのまま温存する。
 *
 * xobj_dict: このコンテンツストリームが参照する Resources/XObject
 * (Do の名前解決に使う)。 */
static fz_buffer *kozou_strip_nontext_paint_ops(fz_context *ctx, fz_buffer *in_buf,
                                                 pdf_obj *xobj_dict)
{
    unsigned char *src_data = NULL;
    size_t src_len = fz_buffer_storage(ctx, in_buf, &src_data);
    fz_buffer *out = fz_new_buffer(ctx, src_len + 16);
    if (!src_data || src_len == 0) return out;
    const char *src = (const char *)src_data;

    size_t cap = 256, ntok = 0;
    kozou_tok *toks = (kozou_tok *)malloc(sizeof(kozou_tok) * cap);

    {
        size_t pos = 0;
        while (pos < src_len) {
            kozou_tok t;
            size_t next = kozou_next_token(src, src_len, pos, &t);
            if (t.start == t.end) break; /* 残りは空白のみ */
            if (ntok == cap) { cap *= 2; toks = (kozou_tok *)realloc(toks, sizeof(kozou_tok) * cap); }
            toks[ntok++] = t;
            pos = next;
        }
    }

    /* action: 0 = そのまま残す, 1 = 完全に削除する(バイトごと消す),
     * 2 = 'n' 1文字に置換する(パスを消費するだけで何も描画しない
     * no-op 演算子)。
     *
     * run_start / run_has_clip: パス構築演算子(m l c v y h re)・
     * クリップ確定(W W*)・数値オペランドだけが連続している区間を
     * 「パス1本分の run」として蓄積し、その run を終端演算子
     * (f 等 または n)に到達した時点でまとめて判定する。
     * run の途中に他の演算子(q/Q/cm/gs/色設定系など)が挟まった
     * 場合は run_start を -1 に戻し、安全側(従来通り終端演算子の
     * みを 'n' に置換)にフォールバックする。 */
    char *action = (char *)calloc(ntok ? ntok : 1, 1);
    int in_bt = 0;
    long run_start = -1;
    int run_has_clip = 0;

    for (size_t i = 0; i < ntok; i++) {
        size_t tlen = toks[i].end - toks[i].start;
        const char *tp = src + toks[i].start;

        if (tlen == 2 && tp[0] == 'B' && tp[1] == 'T') { in_bt = 1; run_start = -1; run_has_clip = 0; continue; }
        if (tlen == 2 && tp[0] == 'E' && tp[1] == 'T') { in_bt = 0; continue; }
        if (in_bt) continue;

        int is_path_construct =
            (tlen == 1 && (tp[0]=='m'||tp[0]=='l'||tp[0]=='c'||tp[0]=='v'||tp[0]=='y'||tp[0]=='h')) ||
            (tlen == 2 && tp[0]=='r' && tp[1]=='e');
        int is_clipmark =
            (tlen == 1 && tp[0]=='W') ||
            (tlen == 2 && tp[0]=='W' && tp[1]=='*');
        int is_paint0 =
            (tlen == 1 && (tp[0]=='f'||tp[0]=='F'||tp[0]=='S'||tp[0]=='s'||tp[0]=='B'||tp[0]=='b')) ||
            (tlen == 2 && tp[0]=='f' && tp[1]=='*') ||
            (tlen == 2 && tp[0]=='B' && tp[1]=='*') ||
            (tlen == 2 && tp[0]=='b' && tp[1]=='*');
        int is_endpath_noop = (tlen == 1 && tp[0]=='n');
        int is_terminal = is_paint0 || is_endpath_noop;
        int is_sh = (tlen == 2 && tp[0]=='s' && tp[1]=='h');
        int is_do = (tlen == 2 && tp[0]=='D' && tp[1]=='o');
        int is_numeric = (tlen > 0 && (tp[0]=='+'||tp[0]=='-'||tp[0]=='.'||(tp[0]>='0'&&tp[0]<='9')));

        if (is_sh) {
            run_start = -1; run_has_clip = 0;
            action[i] = 1;
            if (i > 0) action[i-1] = 1; /* シェーディング名オペランド */
            continue;
        }
        if (is_do) {
            run_start = -1; run_has_clip = 0;
            int keep_for_form = 0;
            if (i > 0) {
                size_t nlen = toks[i-1].end - toks[i-1].start;
                const char *np = src + toks[i-1].start;
                keep_for_form = kozou_do_name_targets_form(ctx, xobj_dict, np, nlen);
            }
            if (!keep_for_form) {
                action[i] = 1;
                if (i > 0) action[i-1] = 1; /* XObject名オペランド */
            }
            continue;
        }

        if (is_numeric || is_path_construct || is_clipmark) {
            /* パス構築中のオペランド・演算子、または W/W*。
             * この時点では確定させず、終端演算子が来るまで蓄積する。 */
            if (run_start < 0) run_start = (long)i;
            if (is_clipmark) run_has_clip = 1;
            continue;
        }

        if (is_terminal) {
            if (run_start >= 0) {
                /* run_start からここまでは数値・パス構築・クリップ確定
                 * だけで構成された「きれいな」1本のパス。 */
                if (run_has_clip) {
                    /* クリップに使われているためパス自体は消せない。
                     * 塗り/線引き演算子だけ 'n' に置換する(従来動作)。
                     * すでに 'n' の場合(=クリップ確定のみで元々何も
                     * 描いていない)は変更不要。 */
                    if (is_paint0) action[i] = 2;
                } else {
                    /* どこからもクリップに使われていない純粋な装飾用
                     * パス。背景画像側に既に焼き込まれているため、
                     * パス構築演算子・オペランド・終端演算子を丸ごと
                     * 削除してよい。 */
                    for (size_t k = (size_t)run_start; k <= i; k++) action[k] = 1;
                }
            } else {
                /* run が汚れている(未知の演算子を挟んだ)か空。
                 * 安全側にフォールバックし、従来通り終端演算子のみ
                 * 'n' に置換する(パス構築側は一切変更しない)。 */
                if (is_paint0) action[i] = 2;
            }
            run_start = -1;
            run_has_clip = 0;
            continue;
        }

        /* q Q cm gs 色設定系など、パス構築にも終端にも該当しない
         * 演算子。蓄積中の run があれば安全のため確定させずに手放す
         * (該当トークンには一切触れない = action は 0 のまま)。 */
        run_start = -1;
        run_has_clip = 0;
    }

    /* 削除(action==1)は連続範囲をまとめてバイトごとスキップし、
     * それ以外(action==0 のバイト、および action==2 のトークンを
     * 'n' 1バイトに差し替えたもの)は元のバイト列をそのままコピーする
     * ので、間の空白・改行やq/Q等は一切変更されない。 */
    size_t cur = 0, i = 0;
    while (i < ntok) {
        if (action[i] == 0) { i++; continue; }
        if (action[i] == 2) {
            if (toks[i].start > cur) fz_append_data(ctx, out, src + cur, toks[i].start - cur);
            fz_append_data(ctx, out, "n", 1);
            cur = toks[i].end;
            i++;
            continue;
        }
        /* action[i] == 1: 連続する削除トークン列をまとめて削る */
        size_t j = i;
        while (j < ntok && action[j] == 1) j++;
        size_t del_start = toks[i].start;
        size_t del_end   = toks[j-1].end;
        if (del_start > cur) fz_append_data(ctx, out, src + cur, del_start - cur);
        cur = del_end;
        i = j;
    }
    if (cur < src_len) fz_append_data(ctx, out, src + cur, src_len - cur);

    free(action);
    free(toks);
    return out;
}

/* KozouNameSet: 重複なしの名前(NUL終端文字列)の可変長集合。
 * フォントリソース名 (先頭の '/' を除いたもの) の収集に使う。 */
typedef struct {
    char **names;
    size_t count, cap;
} KozouNameSet;

static void kozou_nameset_init(KozouNameSet *s) {
    s->names = NULL; s->count = 0; s->cap = 0;
}
static int kozou_nameset_contains(const KozouNameSet *s, const char *name, size_t len) {
    for (size_t i = 0; i < s->count; i++) {
        if (strlen(s->names[i]) == len && memcmp(s->names[i], name, len) == 0) return 1;
    }
    return 0;
}
static void kozou_nameset_add(KozouNameSet *s, const char *name, size_t len) {
    if (kozou_nameset_contains(s, name, len)) return;
    if (s->count == s->cap) {
        s->cap = s->cap ? s->cap * 2 : 8;
        s->names = (char **)realloc(s->names, sizeof(char *) * s->cap);
    }
    char *copy = (char *)malloc(len + 1);
    memcpy(copy, name, len);
    copy[len] = '\0';
    s->names[s->count++] = copy;
}
static void kozou_nameset_free(KozouNameSet *s) {
    for (size_t i = 0; i < s->count; i++) free(s->names[i]);
    free(s->names);
    s->names = NULL; s->count = 0; s->cap = 0;
}

/* KozouFontUsage: フォントリソース名ごとに、そのフォントで実際に
 * Tj/TJ/'/" によって表示された1バイト文字コード(0-255)の集合を
 * ビットマップ(32byte=256bit)で記録する。
 *
 * 背景: kozou_collect_used_fonts は「そのForm内でTfされた
 * フォント名」を集めるだけで、フォント単位でしか判定していない
 * ため、Tfはされたが隠しテキスト除去等で実際のTj/TJが1つも
 * 残っていないフォントや、一部のグリフしか使われていないフォント
 * であっても /CharProcs を丸ごとグラフトしてしまい、Type3フォント
 * (1グリフ=1個の独立したベジェ曲線パス列)ではファイルサイズへの
 * 影響が非常に大きい(実測で1文書あたり数百KB〜1MB超)。
 * この構造体は Type3 フォントの /CharProcs をグリフ単位で
 * サブセット化するための実測データを提供する。
 * 単純フォント(Type1/TrueType/Type3)の文字コードは1バイトなので
 * 256bitで十分。Type0(合成フォント)は複数バイトコードを使うため
 * このビットマップでは正しく扱えないが、サブセット化はType3にしか
 * 適用しないため問題ない。 */
typedef struct {
    char *name;
    unsigned char used[32];
} KozouFontUsageEntry;

typedef struct {
    KozouFontUsageEntry *entries;
    size_t count, cap;
} KozouFontUsage;

static void kozou_fontusage_init(KozouFontUsage *u) {
    u->entries = NULL; u->count = 0; u->cap = 0;
}
static KozouFontUsageEntry *kozou_fontusage_find(KozouFontUsage *u, const char *name, size_t len) {
    for (size_t i = 0; i < u->count; i++) {
        if (strlen(u->entries[i].name) == len && memcmp(u->entries[i].name, name, len) == 0)
            return &u->entries[i];
    }
    return NULL;
}
static KozouFontUsageEntry *kozou_fontusage_find_or_add(KozouFontUsage *u, const char *name, size_t len) {
    KozouFontUsageEntry *e = kozou_fontusage_find(u, name, len);
    if (e) return e;
    if (u->count == u->cap) {
        u->cap = u->cap ? u->cap * 2 : 8;
        u->entries = (KozouFontUsageEntry *)realloc(u->entries, sizeof(KozouFontUsageEntry) * u->cap);
    }
    e = &u->entries[u->count++];
    e->name = (char *)malloc(len + 1);
    memcpy(e->name, name, len);
    e->name[len] = '\0';
    memset(e->used, 0, sizeof(e->used));
    return e;
}
static void kozou_fontusage_mark(KozouFontUsageEntry *e, unsigned char code) {
    if (!e) return;
    e->used[code >> 3] |= (unsigned char)(1u << (code & 7));
}
static int kozou_fontusage_code_used(const KozouFontUsageEntry *e, int code) {
    if (!e) return 1; /* 記録が無い(=このFormでは追跡できなかった)場合は安全側 */
    if (code < 0 || code > 255) return 1;
    return (e->used[code >> 3] >> (code & 7)) & 1;
}
static void kozou_fontusage_free(KozouFontUsage *u) {
    for (size_t i = 0; i < u->count; i++) free(u->entries[i].name);
    free(u->entries);
    u->entries = NULL; u->count = 0; u->cap = 0;
}

/* 定義は本ファイル後方。font_obj (src) を dst にグラフトする。Type3
 * フォントかつ usage が非NULLの場合は /CharProcs をグリフ単位で
 * サブセット化した新規フォント辞書を作って返す。ページ自身の
 * /Resources/Font (kozou_compose_image_pdf_keep_text) と、ネストした
 * Form XObject の /Resources/Font (kozou_build_text_only_form) の
 * 両方から使う。 */
static pdf_obj *kozou_graft_font_maybe_subset(
    fz_context *ctx, pdf_document *dst, pdf_graft_map *gmap,
    pdf_obj *font_obj, const KozouFontUsageEntry *usage);

/* リテラル文字列トークン "(...)" (s[start]=='(', s[end-1]==')') の
 * 中身をPDF仕様(7.3.4.2)に従って最小限デコードし、実際に表示される
 * 各バイトを used に立てる。文字列の中身そのものを復元する必要は
 * ないため、デコード結果は捨てて used マークだけ行う。 */
static void kozou_mark_literal_string_codes(const char *s, size_t start, size_t end,
                                             KozouFontUsageEntry *e)
{
    if (end < start + 2) return; /* "()" 未満は空文字列 */
    size_t i = start + 1, stop = end - 1;
    while (i < stop) {
        unsigned char c = (unsigned char)s[i];
        if (c == '\\' && i + 1 < stop) {
            unsigned char n = (unsigned char)s[i + 1];
            if (n >= '0' && n <= '7') {
                int val = 0, k = 0;
                size_t j = i + 1;
                while (k < 3 && j < stop && s[j] >= '0' && s[j] <= '7') {
                    val = val * 8 + (s[j] - '0');
                    j++; k++;
                }
                kozou_fontusage_mark(e, (unsigned char)val);
                i = j;
                continue;
            }
            if (n == '\r') { i += 2; if (i < stop && s[i] == '\n') i++; continue; }
            if (n == '\n') { i += 2; continue; }
            {
                unsigned char actual;
                switch (n) {
                    case 'n': actual = '\n'; break;
                    case 'r': actual = '\r'; break;
                    case 't': actual = '\t'; break;
                    case 'b': actual = '\b'; break;
                    case 'f': actual = '\f'; break;
                    default:  actual = n;    break; /* \( \) \\ その他 */
                }
                kozou_fontusage_mark(e, actual);
                i += 2;
                continue;
            }
        }
        kozou_fontusage_mark(e, c);
        i++;
    }
}

/* 16進文字列トークン "<...>" (s[start]=='<', s[end-1]=='>') をデコード
 * して used を立てる。奇数桁の場合は仕様通り末尾を0埋めして扱う。 */
static void kozou_mark_hex_string_codes(const char *s, size_t start, size_t end,
                                         KozouFontUsageEntry *e)
{
    if (end < start + 2) return;
    int have_nibble = 0, nibble_val = 0;
    for (size_t i = start + 1; i < end - 1; i++) {
        char c = s[i];
        int v;
        if (c >= '0' && c <= '9') v = c - '0';
        else if (c >= 'A' && c <= 'F') v = c - 'A' + 10;
        else if (c >= 'a' && c <= 'f') v = c - 'a' + 10;
        else continue; /* 空白はスキップ (仕様上許可される) */
        if (!have_nibble) { nibble_val = v; have_nibble = 1; }
        else {
            kozou_fontusage_mark(e, (unsigned char)((nibble_val << 4) | v));
            have_nibble = 0;
        }
    }
    if (have_nibble) kozou_fontusage_mark(e, (unsigned char)(nibble_val << 4));
}

/* コンテンツストリーム中で実際に "/FontName ... Tf" として使われている
 * フォントリソース名 (先頭の '/' を除いた文字列) を集める。
 * 併せて (out_usage が非NULLの場合) Tj/TJ/'/" で実際に表示された
 * 1バイト文字コードを、直前に Tf されたフォント名ごとに記録する。
 *
 * 背景: kozou_build_text_only_form は Form ごとに新しい /Resources を
 * 作る際、元の /Resources/Font 辞書を丸ごとグラフトしていた。PDF
 * ジェネレータは /Font 辞書をページ/Form 間で共有することが多く、
 * 文書全体で使われている全フォント (このケースでは171個、埋め込み
 * フォントプログラムだけで約450KB) が、実際にはその Form 内で1個も
 * 使われていなくても丸ごと引き継がれてしまい、テキスト保持画像化PDF
 * のファイルサイズが元のPDFより大きくなる原因になっていた。
 *
 * この関数で実際に Tf された名前だけを集め、呼び出し側で /Font
 * 辞書をその名前だけに絞り込む (見た目に影響しない範囲でのみ削減)。
 *
 * out_usage: Type3 フォントの /CharProcs をグリフ単位でサブセット化
 * するための実測データ。「Tf はされたが隠しテキスト除去等で実際の
 * Tj/TJ が1つも残っていない」フォントや、「一部のグリフしか使われて
 * いない」フォントを検出できる(実測で文書全体のType3グリフデータの
 * 過半数がこのケースだった)。
 *
 * out_any_used: Tf の文脈を問わず、このバッファ内で実際に表示された
 * 全1バイトコードの和集合(256bitビットマップ)。ネストしたForm
 * XObjectが親Formから継承したフォント状態のままTj/TJだけを呼び、
 * ローカルにTfを1つも持たないケース(実測で非常に多い)で、
 * used_fonts が空になり呼び出し側が丸ごとグラフトする安全策に
 * フォールバックしていた際の「どのフォントが有効か分からないなら
 * 一切サブセット化しない」という過度に保守的な挙動を避けるために
 * 使う。呼び出し側は、この和集合を(フォントを特定できない場合の)
 * 近似的な使用状況として全フォントに適用してサブセット化を試みる
 * ことができる(安全側: 実際に使われている以上のグリフを残すだけで、
 * 必要なグリフを消してしまうことはない)。 */
static void kozou_collect_used_fonts(fz_context *ctx, fz_buffer *buf, KozouNameSet *out,
                                      KozouFontUsage *out_usage, unsigned char out_any_used[32])
{
    unsigned char *data = NULL;
    size_t len = fz_buffer_storage(ctx, buf, &data);
    if (!data || len == 0) return;
    const char *src = (const char *)data;

    size_t cap = 256, ntok = 0;
    kozou_tok *toks = (kozou_tok *)malloc(sizeof(kozou_tok) * cap);
    {
        size_t pos = 0;
        while (pos < len) {
            kozou_tok t;
            size_t next = kozou_next_token(src, len, pos, &t);
            if (t.start == t.end) break;
            if (ntok == cap) { cap *= 2; toks = (kozou_tok *)realloc(toks, sizeof(kozou_tok) * cap); }
            toks[ntok++] = t;
            pos = next;
        }
    }

    KozouFontUsageEntry *cur_entry = NULL; /* 直近の Tf で選ばれたフォント */
    KozouFontUsageEntry any_entry_storage;
    KozouFontUsageEntry *any_entry = NULL;
    if (out_any_used) {
        any_entry_storage.name = NULL;
        memset(any_entry_storage.used, 0, sizeof(any_entry_storage.used));
        any_entry = &any_entry_storage;
    }

    for (size_t i = 0; i < ntok; i++) {
        size_t tlen = toks[i].end - toks[i].start;
        const char *tp = src + toks[i].start;

        if (tlen == 2 && tp[0] == 'T' && tp[1] == 'f' && i > 1) {
            /* "/FontName size Tf" — オペランドは2つ (フォント名、サイズ)
             * なので、フォント名は Tf の2つ前のトークン (i-2)。
             * 直前 (i-1) はサイズの数値であり、これを見ると
             * フォント名を絶対に取得できない(既存の実装が抱えていた
             * オフバイワン)。実データ("/F38 14.66 Tf" 等)で検証済み。 */
            size_t nlen = toks[i-2].end - toks[i-2].start;
            const char *np = src + toks[i-2].start;
            if (nlen > 1 && np[0] == '/') {
                kozou_nameset_add(out, np + 1, nlen - 1);
                cur_entry = out_usage ? kozou_fontusage_find_or_add(out_usage, np + 1, nlen - 1) : NULL;
            }
            continue;
        }
        if (!out_usage && !out_any_used) continue;

        /* mark_both: cur_entry (ローカルにTfされたフォント、判明していれば)
         * と any_entry (このForm内でTf文脈を問わず表示された全コード。
         * 親Formから継承したフォント状態でTjしているだけでローカルには
         * Tfが無いケースへの安全なフォールバック用) の両方に印を付ける。 */
#define KOZOU_MARK_STR(fn, s0, e0) do { \
            if ((e0) > (s0) && src[(s0)] == '(') { \
                if (cur_entry) fn(src, (s0), (e0), cur_entry); \
                if (any_entry) fn(src, (s0), (e0), any_entry); \
            } else if ((e0) > (s0) && src[(s0)] == '<') { \
                if (cur_entry) kozou_mark_hex_string_codes(src, (s0), (e0), cur_entry); \
                if (any_entry) kozou_mark_hex_string_codes(src, (s0), (e0), any_entry); \
            } } while (0)

        if (tlen == 2 && tp[0] == 'T' && tp[1] == 'j' && i > 0) {
            size_t s0 = toks[i-1].start, e0 = toks[i-1].end;
            KOZOU_MARK_STR(kozou_mark_literal_string_codes, s0, e0);
            continue;
        }
        if (tlen == 1 && (tp[0] == '\'' || tp[0] == '"')) {
            /* ' : オペランドは文字列のみ (string ')。
             * " : オペランドは aw ac string の順 ("aw ac string \"")。
             * どちらも表示文字列は演算子の直前(i-1)にある — aw/ac が
             * 前に付くのは文字列よりさらに手前であり、この位置判定には
             * 影響しない。 */
            long idx = (long)i - 1;
            if (idx >= 0) {
                size_t s0 = toks[idx].start, e0 = toks[idx].end;
                KOZOU_MARK_STR(kozou_mark_literal_string_codes, s0, e0);
            }
            continue;
        }
        if (tlen == 2 && tp[0] == 'T' && tp[1] == 'J' && i > 0) {
            /* 直前トークンは ']' のはず。対応する '[' まで深さカウントで
             * 遡り、その間にあるすべての文字列トークンをマークする。 */
            if (src[toks[i-1].start] == ']') {
                long depth = 1;
                long j = (long)i - 2;
                while (j >= 0 && depth > 0) {
                    size_t jl = toks[j].end - toks[j].start;
                    if (jl == 1 && src[toks[j].start] == ']') depth++;
                    else if (jl == 1 && src[toks[j].start] == '[') depth--;
                    if (depth == 0) break;
                    j--;
                }
                if (j >= 0) {
                    for (long k = j + 1; k < (long)i - 1; k++) {
                        size_t ks = toks[k].start, ke = toks[k].end;
                        KOZOU_MARK_STR(kozou_mark_literal_string_codes, ks, ke);
                    }
                }
            }
            continue;
        }
#undef KOZOU_MARK_STR
    }
    if (out_any_used) memcpy(out_any_used, any_entry_storage.used, 32);
    free(toks);
}

/* stripped コンテンツ内に実際にテキスト表示演算子 (Tj TJ ' ") が
 * 存在するかどうかを調べる。kozou_collect_used_fonts で Tf が1つも
 * 見つからなかった場合 (通常はこの Form にテキストが無いだけだが、
 * ごく稀に「呼び出し元から継承したフォント状態のまま、この Form
 * 内では独自の Tf を発行しない」ケースもPDF仕様上あり得る) に、
 * 安全側 (元の /Font 辞書を丸ごと維持する旧来の動作) へフォール
 * バックすべきかどうかの判定に使う。 */
static int kozou_has_text_show_ops(fz_context *ctx, fz_buffer *buf)
{
    unsigned char *data = NULL;
    size_t len = fz_buffer_storage(ctx, buf, &data);
    if (!data || len == 0) return 0;
    const char *src = (const char *)data;

    size_t pos = 0;
    while (pos < len) {
        kozou_tok t;
        size_t next = kozou_next_token(src, len, pos, &t);
        if (t.start == t.end) break;
        size_t tlen = t.end - t.start;
        const char *tp = src + t.start;
        if ((tlen == 2 && tp[0]=='T' && (tp[1]=='j' || tp[1]=='J')) ||
            (tlen == 1 && (tp[0]=='\'' || tp[0]=='"'))) {
            return 1;
        }
        pos = next;
    }
    return 0;
}

/* デバッグ用: 環境変数 KOZOU_COMPOSE_DEBUG=1 が設定されている場合のみ、
 * 指定バッファの内容を <output>.p<page>.<tag>.txt として書き出す。
 * 実機での位置ずれ/サイズ問題の切り分け用(該当ページの実際の
 * コンテンツストリームを目視確認できるようにする)。通常運用では
 * 環境変数が未設定なので何もしない。 */
static void kozou_debug_dump_buffer(fz_context *ctx, const char *output,
                                     int page_index, const char *tag,
                                     fz_buffer *buf)
{
    if (!buf) return;
    const char *dbg = getenv("KOZOU_COMPOSE_DEBUG");
    if (!dbg || dbg[0] == '\0' || dbg[0] == '0') return;

    char path[1200];
    snprintf(path, sizeof(path), "%s.p%d.%s.txt", output, page_index, tag);

    fz_try(ctx) {
        fz_output *fo = fz_new_output_with_path(ctx, path, 0);
        fz_try(ctx) {
            fz_write_buffer(ctx, fo, buf);
            fz_close_output(ctx, fo);
        }
        fz_always(ctx) { fz_drop_output(ctx, fo); }
        fz_catch(ctx) { fz_rethrow(ctx); }
    }
    fz_catch(ctx) {
        fz_warn(ctx, "kozou_debug_dump_buffer: failed to write %s: %s",
                path, fz_caught_message(ctx));
    }
}

/* ------------------------------------------------------------------ */
/* kozou_keeptext_fix_tounicode_radicals                               */
/*                                                                     */
/* キープテキスト版の出力に含まれるフォントの ToUnicode CMap のうち、  */
/* 変換先が「康熙部首 (U+2F00-2FD5)」または「CJK互換漢字              */
/* (U+F900-FAFF)」になっているエントリを、対応する通常の漢字に         */
/* 書き換える。                                                        */
/*                                                                     */
/* 見た目は同じでも、コピーや検索では別の文字として扱われるため、      */
/* 「玉入れ」で検索しても「⽟⼊れ」にヒットしない。ToUnicode は         */
/* コピー・検索・読み上げ用の対応表で、ページの描画 (グリフ・          */
/* 内容ストリーム) には一切使われないため、表示は変わらない。          */
/* 全角/半角や記号などは対象外 (NFKC 全体は適用しない)。               */
/*                                                                     */
/* グラフト済みの既存ストリームを pdf_update_stream で書き換える       */
/* 操作は信頼できないことが分かっているため、書き換えが必要な          */
/* ToUnicode だけ新規ストリームを作り、フォント辞書の /ToUnicode を     */
/* 差し替える。変換対象が無い ToUnicode は一切触らない。               */
/* 失敗しても警告だけで、変換全体は止めない。                          */
/* ------------------------------------------------------------------ */
static unsigned int kz_han_from_radical(unsigned int cp)
{
    /* U+2F00..U+2FD5 の NFKC 変換結果 */
    static const unsigned short kangxi[214] = {
        0x4E00, 0x4E28, 0x4E36, 0x4E3F, 0x4E59, 0x4E85, 0x4E8C, 0x4EA0, 0x4EBA, 0x513F, 0x5165, 0x516B,
        0x5182, 0x5196, 0x51AB, 0x51E0, 0x51F5, 0x5200, 0x529B, 0x52F9, 0x5315, 0x531A, 0x5338, 0x5341,
        0x535C, 0x5369, 0x5382, 0x53B6, 0x53C8, 0x53E3, 0x56D7, 0x571F, 0x58EB, 0x5902, 0x590A, 0x5915,
        0x5927, 0x5973, 0x5B50, 0x5B80, 0x5BF8, 0x5C0F, 0x5C22, 0x5C38, 0x5C6E, 0x5C71, 0x5DDB, 0x5DE5,
        0x5DF1, 0x5DFE, 0x5E72, 0x5E7A, 0x5E7F, 0x5EF4, 0x5EFE, 0x5F0B, 0x5F13, 0x5F50, 0x5F61, 0x5F73,
        0x5FC3, 0x6208, 0x6236, 0x624B, 0x652F, 0x6534, 0x6587, 0x6597, 0x65A4, 0x65B9, 0x65E0, 0x65E5,
        0x66F0, 0x6708, 0x6728, 0x6B20, 0x6B62, 0x6B79, 0x6BB3, 0x6BCB, 0x6BD4, 0x6BDB, 0x6C0F, 0x6C14,
        0x6C34, 0x706B, 0x722A, 0x7236, 0x723B, 0x723F, 0x7247, 0x7259, 0x725B, 0x72AC, 0x7384, 0x7389,
        0x74DC, 0x74E6, 0x7518, 0x751F, 0x7528, 0x7530, 0x758B, 0x7592, 0x7676, 0x767D, 0x76AE, 0x76BF,
        0x76EE, 0x77DB, 0x77E2, 0x77F3, 0x793A, 0x79B8, 0x79BE, 0x7A74, 0x7ACB, 0x7AF9, 0x7C73, 0x7CF8,
        0x7F36, 0x7F51, 0x7F8A, 0x7FBD, 0x8001, 0x800C, 0x8012, 0x8033, 0x807F, 0x8089, 0x81E3, 0x81EA,
        0x81F3, 0x81FC, 0x820C, 0x821B, 0x821F, 0x826E, 0x8272, 0x8278, 0x864D, 0x866B, 0x8840, 0x884C,
        0x8863, 0x897E, 0x898B, 0x89D2, 0x8A00, 0x8C37, 0x8C46, 0x8C55, 0x8C78, 0x8C9D, 0x8D64, 0x8D70,
        0x8DB3, 0x8EAB, 0x8ECA, 0x8F9B, 0x8FB0, 0x8FB5, 0x9091, 0x9149, 0x91C6, 0x91CC, 0x91D1, 0x9577,
        0x9580, 0x961C, 0x96B6, 0x96B9, 0x96E8, 0x9751, 0x975E, 0x9762, 0x9769, 0x97CB, 0x97ED, 0x97F3,
        0x9801, 0x98A8, 0x98DB, 0x98DF, 0x9996, 0x9999, 0x99AC, 0x9AA8, 0x9AD8, 0x9ADF, 0x9B25, 0x9B2F,
        0x9B32, 0x9B3C, 0x9B5A, 0x9CE5, 0x9E75, 0x9E7F, 0x9EA5, 0x9EBB, 0x9EC3, 0x9ECD, 0x9ED1, 0x9EF9,
        0x9EFD, 0x9F0E, 0x9F13, 0x9F20, 0x9F3B, 0x9F4A, 0x9F52, 0x9F8D, 0x9F9C, 0x9FA0
    };
    /* U+F900..U+FAFF の NFKC 変換結果 (0 は変換なし) */
    static const unsigned short compat[512] = {
        0x8C48, 0x66F4, 0x8ECA, 0x8CC8, 0x6ED1, 0x4E32, 0x53E5, 0x9F9C, 0x9F9C, 0x5951, 0x91D1, 0x5587,
        0x5948, 0x61F6, 0x7669, 0x7F85, 0x863F, 0x87BA, 0x88F8, 0x908F, 0x6A02, 0x6D1B, 0x70D9, 0x73DE,
        0x843D, 0x916A, 0x99F1, 0x4E82, 0x5375, 0x6B04, 0x721B, 0x862D, 0x9E1E, 0x5D50, 0x6FEB, 0x85CD,
        0x8964, 0x62C9, 0x81D8, 0x881F, 0x5ECA, 0x6717, 0x6D6A, 0x72FC, 0x90CE, 0x4F86, 0x51B7, 0x52DE,
        0x64C4, 0x6AD3, 0x7210, 0x76E7, 0x8001, 0x8606, 0x865C, 0x8DEF, 0x9732, 0x9B6F, 0x9DFA, 0x788C,
        0x797F, 0x7DA0, 0x83C9, 0x9304, 0x9E7F, 0x8AD6, 0x58DF, 0x5F04, 0x7C60, 0x807E, 0x7262, 0x78CA,
        0x8CC2, 0x96F7, 0x58D8, 0x5C62, 0x6A13, 0x6DDA, 0x6F0F, 0x7D2F, 0x7E37, 0x964B, 0x52D2, 0x808B,
        0x51DC, 0x51CC, 0x7A1C, 0x7DBE, 0x83F1, 0x9675, 0x8B80, 0x62CF, 0x6A02, 0x8AFE, 0x4E39, 0x5BE7,
        0x6012, 0x7387, 0x7570, 0x5317, 0x78FB, 0x4FBF, 0x5FA9, 0x4E0D, 0x6CCC, 0x6578, 0x7D22, 0x53C3,
        0x585E, 0x7701, 0x8449, 0x8AAA, 0x6BBA, 0x8FB0, 0x6C88, 0x62FE, 0x82E5, 0x63A0, 0x7565, 0x4EAE,
        0x5169, 0x51C9, 0x6881, 0x7CE7, 0x826F, 0x8AD2, 0x91CF, 0x52F5, 0x5442, 0x5973, 0x5EEC, 0x65C5,
        0x6FFE, 0x792A, 0x95AD, 0x9A6A, 0x9E97, 0x9ECE, 0x529B, 0x66C6, 0x6B77, 0x8F62, 0x5E74, 0x6190,
        0x6200, 0x649A, 0x6F23, 0x7149, 0x7489, 0x79CA, 0x7DF4, 0x806F, 0x8F26, 0x84EE, 0x9023, 0x934A,
        0x5217, 0x52A3, 0x54BD, 0x70C8, 0x88C2, 0x8AAA, 0x5EC9, 0x5FF5, 0x637B, 0x6BAE, 0x7C3E, 0x7375,
        0x4EE4, 0x56F9, 0x5BE7, 0x5DBA, 0x601C, 0x73B2, 0x7469, 0x7F9A, 0x8046, 0x9234, 0x96F6, 0x9748,
        0x9818, 0x4F8B, 0x79AE, 0x91B4, 0x96B8, 0x60E1, 0x4E86, 0x50DA, 0x5BEE, 0x5C3F, 0x6599, 0x6A02,
        0x71CE, 0x7642, 0x84FC, 0x907C, 0x9F8D, 0x6688, 0x962E, 0x5289, 0x677B, 0x67F3, 0x6D41, 0x6E9C,
        0x7409, 0x7559, 0x786B, 0x7D10, 0x985E, 0x516D, 0x622E, 0x9678, 0x502B, 0x5D19, 0x6DEA, 0x8F2A,
        0x5F8B, 0x6144, 0x6817, 0x7387, 0x9686, 0x5229, 0x540F, 0x5C65, 0x6613, 0x674E, 0x68A8, 0x6CE5,
        0x7406, 0x75E2, 0x7F79, 0x88CF, 0x88E1, 0x91CC, 0x96E2, 0x533F, 0x6EBA, 0x541D, 0x71D0, 0x7498,
        0x85FA, 0x96A3, 0x9C57, 0x9E9F, 0x6797, 0x6DCB, 0x81E8, 0x7ACB, 0x7B20, 0x7C92, 0x72C0, 0x7099,
        0x8B58, 0x4EC0, 0x8336, 0x523A, 0x5207, 0x5EA6, 0x62D3, 0x7CD6, 0x5B85, 0x6D1E, 0x66B4, 0x8F3B,
        0x884C, 0x964D, 0x898B, 0x5ED3, 0x5140, 0x55C0, 0x0000, 0x0000, 0x585A, 0x0000, 0x6674, 0x0000,
        0x0000, 0x51DE, 0x732A, 0x76CA, 0x793C, 0x795E, 0x7965, 0x798F, 0x9756, 0x7CBE, 0x7FBD, 0x0000,
        0x8612, 0x0000, 0x8AF8, 0x0000, 0x0000, 0x9038, 0x90FD, 0x0000, 0x0000, 0x0000, 0x98EF, 0x98FC,
        0x9928, 0x9DB4, 0x90DE, 0x96B7, 0x4FAE, 0x50E7, 0x514D, 0x52C9, 0x52E4, 0x5351, 0x559D, 0x5606,
        0x5668, 0x5840, 0x58A8, 0x5C64, 0x5C6E, 0x6094, 0x6168, 0x618E, 0x61F2, 0x654F, 0x65E2, 0x6691,
        0x6885, 0x6D77, 0x6E1A, 0x6F22, 0x716E, 0x722B, 0x7422, 0x7891, 0x793E, 0x7949, 0x7948, 0x7950,
        0x7956, 0x795D, 0x798D, 0x798E, 0x7A40, 0x7A81, 0x7BC0, 0x7DF4, 0x7E09, 0x7E41, 0x7F72, 0x8005,
        0x81ED, 0x8279, 0x8279, 0x8457, 0x8910, 0x8996, 0x8B01, 0x8B39, 0x8CD3, 0x8D08, 0x8FB6, 0x9038,
        0x96E3, 0x97FF, 0x983B, 0x6075, 0x0000, 0x8218, 0x0000, 0x0000, 0x4E26, 0x51B5, 0x5168, 0x4F80,
        0x5145, 0x5180, 0x52C7, 0x52FA, 0x559D, 0x5555, 0x5599, 0x55E2, 0x585A, 0x58B3, 0x5944, 0x5954,
        0x5A62, 0x5B28, 0x5ED2, 0x5ED9, 0x5F69, 0x5FAD, 0x60D8, 0x614E, 0x6108, 0x618E, 0x6160, 0x61F2,
        0x6234, 0x63C4, 0x641C, 0x6452, 0x6556, 0x6674, 0x6717, 0x671B, 0x6756, 0x6B79, 0x6BBA, 0x6D41,
        0x6EDB, 0x6ECB, 0x6F22, 0x701E, 0x716E, 0x77A7, 0x7235, 0x72AF, 0x732A, 0x7471, 0x7506, 0x753B,
        0x761D, 0x761F, 0x76CA, 0x76DB, 0x76F4, 0x774A, 0x7740, 0x78CC, 0x7AB1, 0x7BC0, 0x7C7B, 0x7D5B,
        0x7DF4, 0x7F3E, 0x8005, 0x8352, 0x83EF, 0x8779, 0x8941, 0x8986, 0x8996, 0x8ABF, 0x8AF8, 0x8ACB,
        0x8B01, 0x8AFE, 0x8AED, 0x8B39, 0x8B8A, 0x8D08, 0x8F38, 0x9072, 0x9199, 0x9276, 0x967C, 0x96E3,
        0x9756, 0x97DB, 0x97FF, 0x980B, 0x983B, 0x9B12, 0x9F9C, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
        0x0000, 0x0000, 0x0000, 0x0000, 0x9F43, 0x9F8E, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
        0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
        0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
        0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000
    };
    if (cp >= 0x2F00 && cp <= 0x2FD5) return kangxi[cp - 0x2F00];
    if (cp >= 0xF900 && cp <= 0xFAFF) {
        unsigned short v = compat[cp - 0xF900];
        return v ? (unsigned int)v : cp;
    }
    return cp;
}

enum { KZ_EOF = 0, KZ_HEX, KZ_LB, KZ_RB, KZ_WORD, KZ_BAD };

static int kz_hexdigit(int c)
{
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static int kz_is_ws(int c)
{
    return c == ' ' || c == '\t' || c == '\r' || c == '\n' || c == '\f' || c == 0;
}

/* 次のトークンを読む。KZ_HEX のとき [*s, *s+*n) は「<」「>」を除いた
 * 16進の桁。空白を含む16進文字列などの想定外のものは KZ_BAD。 */
static int kz_next(const unsigned char *d, size_t len, size_t *pos, size_t *s, size_t *n)
{
    size_t i = *pos;
    for (;;) {
        while (i < len && kz_is_ws(d[i])) i++;
        if (i < len && d[i] == '%') {
            while (i < len && d[i] != '\n' && d[i] != '\r') i++;
            continue;
        }
        break;
    }
    if (i >= len) { *pos = i; return KZ_EOF; }
    if (d[i] == '[') { *s = i; *n = 1; *pos = i + 1; return KZ_LB; }
    if (d[i] == ']') { *s = i; *n = 1; *pos = i + 1; return KZ_RB; }
    if (d[i] == '<') {
        size_t j;
        if (i + 1 < len && d[i + 1] == '<') { *pos = i + 2; return KZ_BAD; }
        j = i + 1;
        *s = j;
        while (j < len && d[j] != '>') {
            if (kz_hexdigit(d[j]) < 0) return KZ_BAD;
            j++;
        }
        if (j >= len) return KZ_BAD;
        *n = j - *s;
        *pos = j + 1;
        return KZ_HEX;
    }
    {
        size_t j = i;
        while (j < len && !kz_is_ws(d[j]) && !strchr("()<>[]{}/%", d[j])) j++;
        if (j == i) j = i + 1;
        *s = i; *n = j - i; *pos = j;
        return KZ_WORD;
    }
}

static int kz_word_is(const unsigned char *d, size_t s, size_t n, const char *w)
{
    return strlen(w) == n && memcmp(d + s, w, n) == 0;
}

static int kz_hexval(const unsigned char *d, size_t s, size_t n, unsigned long *v)
{
    unsigned long r = 0;
    size_t i;
    if (n == 0 || n > 8) return 0;
    for (i = 0; i < n; i++) {
        int h = kz_hexdigit(d[s + i]);
        if (h < 0) return 0;
        r = r * 16 + (unsigned long)h;
    }
    *v = r;
    return 1;
}

/* 変換先 (UTF-16BE の16進) を 16ビット単位の配列にしたもの */
typedef struct { unsigned u[8]; int n; } kz_dst;

static int kz_parse_dst(const unsigned char *d, size_t s, size_t n, kz_dst *o)
{
    int i;
    if (n == 0 || n % 4 != 0 || n > 32) return 0;
    o->n = (int)(n / 4);
    for (i = 0; i < o->n; i++) {
        unsigned long v;
        if (!kz_hexval(d, s + (size_t)i * 4, 4, &v)) return 0;
        o->u[i] = (unsigned)v;
    }
    return 1;
}

/* 最後の単位に add を足したとき、部首文字に変換される単位があるか */
static int kz_dst_affected(const kz_dst *x, unsigned long add)
{
    int i;
    for (i = 0; i < x->n; i++) {
        unsigned u = (x->u[i] + (i == x->n - 1 ? (unsigned)add : 0u)) & 0xFFFFu;
        if (kz_han_from_radical(u) != u) return 1;
    }
    return 0;
}

/* 16進(大文字)を width 桁、0埋めで書く。
 * fz_append_printf は %X を解釈せずそのまま出力してしまうため、自前で書く。 */
static void kz_append_hex(fz_context *ctx, fz_buffer *b, unsigned long v, int width)
{
    char tmp[24];
    int i = 0, k;
    static const char hexchars[] = "0123456789ABCDEF";
    do { tmp[i++] = hexchars[v & 15u]; v >>= 4; } while (v && i < 16);
    for (k = i; k < width && k < 16; k++) fz_append_byte(ctx, b, '0');
    while (i > 0) fz_append_byte(ctx, b, (unsigned char)tmp[--i]);
}

static void kz_emit_dst(fz_context *ctx, fz_buffer *b, const kz_dst *x, unsigned long add)
{
    int i;
    fz_append_byte(ctx, b, '<');
    for (i = 0; i < x->n; i++) {
        unsigned u = (x->u[i] + (i == x->n - 1 ? (unsigned)add : 0u)) & 0xFFFFu;
        kz_append_hex(ctx, b, kz_han_from_radical(u), 4);
    }
    fz_append_byte(ctx, b, '>');
}

static void kz_emit_hex(fz_context *ctx, fz_buffer *b, const unsigned char *d, size_t s, size_t n)
{
    fz_append_byte(ctx, b, '<');
    fz_append_data(ctx, b, d + s, n);
    fz_append_byte(ctx, b, '>');
}

typedef struct {
    fz_buffer *out;     /* 出力全体 */
    fz_buffer *chunk;   /* 作成中のセクションの行 */
    int cnt;            /* chunk の項目数 */
    int is_range;
} kz_sec;

static void kz_flush(fz_context *ctx, kz_sec *sc)
{
    if (sc->cnt == 0) return;
    fz_append_printf(ctx, sc->out, "%d begin%s\n", sc->cnt, sc->is_range ? "bfrange" : "bfchar");
    fz_append_buffer(ctx, sc->out, sc->chunk);
    fz_append_printf(ctx, sc->out, "end%s\n", sc->is_range ? "bfrange" : "bfchar");
    fz_clear_buffer(ctx, sc->chunk);
    sc->cnt = 0;
}

/* 仕様上の上限 (1セクション100項目) に合わせて区切る */
static void kz_item_done(fz_context *ctx, kz_sec *sc)
{
    if (++sc->cnt >= 100) kz_flush(ctx, sc);
}

static size_t kz_find_begin(const unsigned char *d, size_t len, size_t from, int *is_range)
{
    size_t i;
    for (i = from; i + 11 <= len; i++) {
        if (d[i] == 'b' && memcmp(d + i, "beginbfchar", 11) == 0) { *is_range = 0; return i; }
        if (i + 12 <= len && d[i] == 'b' && memcmp(d + i, "beginbfrange", 12) == 0) { *is_range = 1; return i; }
    }
    return (size_t)-1;
}

/* ToUnicode CMap を変換する。変換対象が無い、または想定外の構造なら NULL。 */
static fz_buffer *kz_fix_cmap(fz_context *ctx, const unsigned char *d, size_t len)
{
    fz_buffer *out = NULL, *chunk = NULL;
    int changed = 0, bad = 0;
    size_t pos = 0;
    size_t expanded = 0;
    fz_var(out); fz_var(chunk); fz_var(pos); fz_var(changed); fz_var(bad); fz_var(expanded);

    fz_try(ctx) {
        kz_sec sc;
        out = fz_new_buffer(ctx, len + 256);
        chunk = fz_new_buffer(ctx, 4096);
        sc.out = out; sc.chunk = chunk; sc.cnt = 0; sc.is_range = 0;

        while (!bad) {
            int is_range = 0;
            size_t idx = kz_find_begin(d, len, pos, &is_range);
            size_t cstart, q, q2, p, kwlen, s, n;
            int t;
            if (idx == (size_t)-1) {
                fz_append_data(ctx, out, d + pos, len - pos);
                pos = len;
                break;
            }
            /* 直前の項目数 (「12 beginbfchar」の 12) は書き直すので除く */
            cstart = idx;
            q = idx;
            while (q > pos && kz_is_ws(d[q - 1])) q--;
            q2 = q;
            while (q2 > pos && d[q2 - 1] >= '0' && d[q2 - 1] <= '9') q2--;
            if (q2 < q) cstart = q2;
            fz_append_data(ctx, out, d + pos, cstart - pos);

            kwlen = is_range ? 12 : 11;
            p = idx + kwlen;
            sc.is_range = is_range;
            sc.cnt = 0;
            fz_clear_buffer(ctx, chunk);

            for (;;) {
                size_t as, an, bs, bn, cs, cn;
                t = kz_next(d, len, &p, &s, &n);
                if (t == KZ_WORD && kz_word_is(d, s, n, is_range ? "endbfrange" : "endbfchar")) break;
                if (t != KZ_HEX) { bad = 1; break; }
                as = s; an = n;

                if (!is_range) {
                    kz_dst x;
                    t = kz_next(d, len, &p, &bs, &bn);
                    if (t != KZ_HEX) { bad = 1; break; }
                    kz_emit_hex(ctx, chunk, d, as, an);
                    fz_append_byte(ctx, chunk, ' ');
                    if (kz_parse_dst(d, bs, bn, &x)) {
                        if (kz_dst_affected(&x, 0)) changed = 1;
                        kz_emit_dst(ctx, chunk, &x, 0);
                    } else {
                        kz_emit_hex(ctx, chunk, d, bs, bn);
                    }
                    fz_append_byte(ctx, chunk, '\n');
                    kz_item_done(ctx, &sc);
                } else {
                    unsigned long lo, hi;
                    t = kz_next(d, len, &p, &bs, &bn);
                    if (t != KZ_HEX) { bad = 1; break; }
                    if (!kz_hexval(d, as, an, &lo) || !kz_hexval(d, bs, bn, &hi) || hi < lo) { bad = 1; break; }
                    t = kz_next(d, len, &p, &cs, &cn);
                    if (t == KZ_HEX) {
                        kz_dst x;
                        if (!kz_parse_dst(d, cs, cn, &x)) {
                            /* 想定外の形式はそのまま */
                            kz_emit_hex(ctx, chunk, d, as, an); fz_append_byte(ctx, chunk, ' ');
                            kz_emit_hex(ctx, chunk, d, bs, bn); fz_append_byte(ctx, chunk, ' ');
                            kz_emit_hex(ctx, chunk, d, cs, cn); fz_append_byte(ctx, chunk, '\n');
                            kz_item_done(ctx, &sc);
                        } else {
                            /* 変換対象を含まない区間はそのまま範囲で、
                             * 含む要素だけを1件ずつの範囲に展開する */
                            unsigned long L = hi - lo + 1, k = 0;
                            while (k < L) {
                                unsigned long k2 = k + 1;
                                if (!kz_dst_affected(&x, k)) {
                                    while (k2 < L && !kz_dst_affected(&x, k2)) k2++;
                                    fz_append_byte(ctx, chunk, '<'); kz_append_hex(ctx, chunk, lo + k, (int)an);
                                    fz_append_string(ctx, chunk, "> <"); kz_append_hex(ctx, chunk, lo + k2 - 1, (int)an);
                                    fz_append_string(ctx, chunk, "> ");
                                    kz_emit_dst(ctx, chunk, &x, k);
                                } else {
                                    if (++expanded > 4096) { bad = 1; break; }
                                    changed = 1;
                                    fz_append_byte(ctx, chunk, '<'); kz_append_hex(ctx, chunk, lo + k, (int)an);
                                    fz_append_string(ctx, chunk, "> <"); kz_append_hex(ctx, chunk, lo + k, (int)an);
                                    fz_append_string(ctx, chunk, "> ");
                                    kz_emit_dst(ctx, chunk, &x, k);
                                }
                                fz_append_byte(ctx, chunk, '\n');
                                kz_item_done(ctx, &sc);
                                k = k2;
                            }
                            if (bad) break;
                        }
                    } else if (t == KZ_LB) {
                        kz_emit_hex(ctx, chunk, d, as, an); fz_append_byte(ctx, chunk, ' ');
                        kz_emit_hex(ctx, chunk, d, bs, bn); fz_append_string(ctx, chunk, " [");
                        for (;;) {
                            kz_dst x;
                            t = kz_next(d, len, &p, &cs, &cn);
                            if (t == KZ_RB) break;
                            if (t != KZ_HEX) { bad = 1; break; }
                            fz_append_byte(ctx, chunk, ' ');
                            if (kz_parse_dst(d, cs, cn, &x)) {
                                if (kz_dst_affected(&x, 0)) changed = 1;
                                kz_emit_dst(ctx, chunk, &x, 0);
                            } else {
                                kz_emit_hex(ctx, chunk, d, cs, cn);
                            }
                        }
                        if (bad) break;
                        fz_append_string(ctx, chunk, " ]\n");
                        kz_item_done(ctx, &sc);
                    } else {
                        bad = 1; break;
                    }
                }
            }
            if (bad) break;
            kz_flush(ctx, &sc);
            pos = p;
        }
    }
    fz_always(ctx) {
        if (chunk) fz_drop_buffer(ctx, chunk);
    }
    fz_catch(ctx) {
        if (out) fz_drop_buffer(ctx, out);
        fz_rethrow(ctx);
    }
    if (bad || !changed) {
        fz_drop_buffer(ctx, out);
        return NULL;
    }
    return out;
}

/* 文書内の全フォントの ToUnicode のうち、部首文字を含むものを差し替える */
static void kozou_keeptext_fix_tounicode_radicals(fz_context *ctx, pdf_document *doc)
{
    int n, i;
    unsigned char *done = NULL;
    pdf_obj **repl = NULL;
    if (!doc) return;
    n = pdf_count_objects(ctx, doc);
    if (n <= 1) return;
    done = (unsigned char *)calloc((size_t)n, 1);
    repl = (pdf_obj **)calloc((size_t)n, sizeof(pdf_obj *));
    if (!done || !repl) { free(done); free(repl); return; }

    for (i = 1; i < n; i++) {
        pdf_obj *obj = NULL;
        int tn = 0;
        fz_var(obj); fz_var(tn);
        fz_try(ctx) {
            obj = pdf_load_object(ctx, doc, i);
            if (pdf_is_dict(ctx, obj)) {
                pdf_obj *tu = pdf_dict_get(ctx, obj, PDF_NAME(ToUnicode));
                if (tu && pdf_is_indirect(ctx, tu)) {
                    tn = pdf_to_num(ctx, tu);
                    if (tn > 0 && tn < n) {
                        if (!done[tn]) {
                            fz_buffer *src = NULL, *nb = NULL;
                            fz_var(src); fz_var(nb);
                            done[tn] = 1;
                            fz_try(ctx) {
                                if (pdf_is_stream(ctx, tu)) {
                                    const unsigned char *data = NULL;
                                    size_t dl;
                                    src = pdf_load_stream(ctx, tu);
                                    dl = fz_buffer_storage(ctx, src, (unsigned char **)&data);
                                    if (dl > 0 && dl <= (size_t)4 * 1024 * 1024)
                                        nb = kz_fix_cmap(ctx, data, dl);
                                }
                                if (nb) {
                                    repl[tn] = pdf_add_stream(ctx, doc, nb, NULL, 0);
                                }
                            }
                            fz_always(ctx) {
                                if (src) fz_drop_buffer(ctx, src);
                                if (nb) fz_drop_buffer(ctx, nb);
                            }
                            fz_catch(ctx) {
                                fz_warn(ctx, "kozou_keeptext_fix_tounicode_radicals: ToUnicode %d: %s",
                                        tn, fz_caught_message(ctx));
                            }
                        }
                        if (repl[tn])
                            pdf_dict_put(ctx, obj, PDF_NAME(ToUnicode), repl[tn]);
                    }
                }
            }
        }
        fz_always(ctx) { pdf_drop_obj(ctx, obj); }
        fz_catch(ctx) {
            fz_warn(ctx, "kozou_keeptext_fix_tounicode_radicals: object %d: %s", i, fz_caught_message(ctx));
        }
    }
    for (i = 1; i < n; i++) if (repl[i]) pdf_drop_obj(ctx, repl[i]);
    free(done);
    free(repl);
}

/* ------------------------------------------------------------------ */
/* kozou_compose_image_pdf_keep_text                                   */
/*                                                                     */
/* 画像PDF化(フォント保持版) Stage 2。                                  */
/* 各ページを以下の手順で合成する:                                      */
/*   1. 元ページをテキスト(Type3含む)除外でラスタライズし背景画像化    */
/*      (Stage 1 の kozou_rasterize_no_text と同じ手法:                */
/*       draw device のテキスト系コールバックを NULL にする)。          */
/*   2. pdf_graft_mapped_object で元ページをそのまま新規PDFへ複製      */
/*      (Resources/Font/Type3 CharProcs は完全に無変更のまま持ち込む   */
/*       — フォントの再埋め込みは一切発生しない)。                     */
/*   3. 複製後のページのコンテンツストリームから、非テキストの         */
/*      描画命令(パスの塗り/線, sh, Do, インライン画像)だけを除去し、   */
/*      先頭に背景画像の描画命令を挿入する。BT/ET・Tf/Tj 等のテキスト  */
/*      演算子とq/Q/cm/gs/色設定等の状態管理演算子はそのまま残す。     */
/*   4. ページが参照する Form XObject(Do で描画される部品)のうち       */
/*      テキストを含むものは、グラフト済みの複製を直接書き換えるの     */
/*      ではなく、常に src (無変更・確実に読める) 側から               */
/*      kozou_build_text_only_form で「テキストだけを残した新規        */
/*      Form XObject」を作り、xobj 辞書のエントリをそれに差し替える。  */
/*      (グラフト済みFormを pdf_update_stream で直接書き換える旧方式   */
/*       は、実機検証でこの手のPDF構造に対して信頼できないことが       */
/*       判明したため撤廃した。) 画像を指す Do は除去する               */
/*      (既に背景画像に焼き込まれている)。                             */
/*                                                                     */
/*   5. 一部だけオブジェクトに隠れていたテキストは、隠れていた部分だけ */
/*      を覆う小さなパッチ画像を最前面に重ねて隠し直す                 */
/*      (kozou_keeptext_add_partial_covers)。完全に(80%以上)隠れて    */
/*      いたテキストは、呼び出し側(Rust)が事前に除去している。        */
/*                                                                     */
/* 既知の制限:                                                         */
/*  - 隠し直しは、描画順を記録するデバイスが捉えられる塗り            */
/*    (パス/画像。不透明・半透明とも)による隠蔽が対象。シェーディング */
/*    (グラデーション)やテキストのクリップ等による見えなさは対象外。  */
/*  - 半透明の物越しに薄く見えていた文字は、その部分だけパッチの       */
/*    ラスタ画素 (背景と同じ解像度) で描かれるため、拡大すると        */
/*    ベクターの文字より粗く見える。                                   */
/*  - /Rotate が 0 以外のページは今回未対応。安全のため、そのページ    */
/*    だけ kozou_rasterize_no_text 相当(テキストも含めた通常の         */
/*    全面ラスタライズ)にフォールバックする。                          */

/* font_obj (src) を dst にグラフトする。Type3 フォントであり、
 * usage(このFormで実際に使われた1バイトコードの集合)が判明している
 * 場合は、/CharProcs を実際に使われているグリフだけに絞り込んだ
 * 新規フォント辞書を作って返す。
 *
 * 注意: 絞り込んだフォント辞書自体は pdf_graft_map の共有キャッシュ
 * には乗せず、Form ごとに新規オブジェクトとして作る。同じ元フォント
 * が別の Form では異なるグリフ集合を必要とする場合があり、グラフト
 * マップで共有すると片方の Form 用にサブセット化した結果がもう片方
 * の Form でも使われてしまい、必要なグリフが欠落する(表示崩れ)ため。
 * 一方、個々の /CharProcs グリフストリームや /Widths 等の補助オブジェ
 * クトは内容を変更しないので、pdf_graft_mapped_object で通常通り
 * 共有grafする(同じグリフが複数Formで使われる場合の重複を避ける)。
 *
 * Type3以外のフォント、または usage が NULL (フォールバック経路等で
 * 使用実績が取れていない)場合は、従来通り丸ごとグラフトする。 */
static pdf_obj *kozou_graft_font_maybe_subset(
    fz_context *ctx, pdf_document *dst, pdf_graft_map *gmap,
    pdf_obj *font_obj, const KozouFontUsageEntry *usage)
{
    pdf_obj *subtype = pdf_dict_get(ctx, font_obj, PDF_NAME(Subtype));
    if (!usage || !subtype || !pdf_name_eq(ctx, subtype, PDF_NAME(Type3)))
        return pdf_graft_mapped_object(ctx, gmap, font_obj);

    pdf_obj *src_charprocs = pdf_dict_get(ctx, font_obj, PDF_NAME(CharProcs));
    pdf_obj *src_encoding  = pdf_dict_get(ctx, font_obj, PDF_NAME(Encoding));
    pdf_obj *diffs = src_encoding ? pdf_dict_get(ctx, src_encoding, PDF_NAME(Differences)) : NULL;
    if (!src_charprocs || !diffs || !pdf_is_array(ctx, diffs)) {
        /* 想定外の構造(独自 Encoding が無い等)は安全側で丸ごとグラフト。 */
        return pdf_graft_mapped_object(ctx, gmap, font_obj);
    }

    /* /Differences 配列 [code0 name0 name1 ... code1 name2 ...] を
     * たどり、実際に使われているコードに対応するグリフ名を集める。 */
    KozouNameSet used_glyph_names;
    kozou_nameset_init(&used_glyph_names);
    {
        int n = pdf_array_len(ctx, diffs);
        int cur_code = -1;
        for (int i = 0; i < n; i++) {
            pdf_obj *item = pdf_array_get(ctx, diffs, i);
            if (pdf_is_int(ctx, item)) {
                cur_code = pdf_to_int(ctx, item);
            } else if (pdf_is_name(ctx, item) && cur_code >= 0) {
                if (kozou_fontusage_code_used(usage, cur_code)) {
                    const char *gname = pdf_to_name(ctx, item);
                    if (gname) kozou_nameset_add(&used_glyph_names, gname, strlen(gname));
                }
                cur_code++;
            }
        }
    }

    /* 実際に使われているグリフだけを含む /CharProcs を新規作成する。
     * 1つも使われていない場合(Tfされたが後段でTj/TJが全て消えた等)は
     * 空の /CharProcs になる(何も描画しないだけで、フォントリソース
     * 名自体は有効なオブジェクトとして残るため、未定義リソース参照に
     * はならない)。 */
    pdf_obj *new_charprocs = pdf_new_dict(ctx, dst,
        used_glyph_names.count > 0 ? (int)used_glyph_names.count : 1);
    {
        int n = pdf_dict_len(ctx, src_charprocs);
        for (int i = 0; i < n; i++) {
            pdf_obj *key = pdf_dict_get_key(ctx, src_charprocs, i);
            const char *keystr = pdf_is_name(ctx, key) ? pdf_to_name(ctx, key) : NULL;
            if (!keystr) continue;
            if (!kozou_nameset_contains(&used_glyph_names, keystr, strlen(keystr))) continue;
            pdf_obj *proc = pdf_dict_get_val(ctx, src_charprocs, i);
            if (proc) {
                pdf_dict_puts(ctx, new_charprocs, keystr, pdf_graft_mapped_object(ctx, gmap, proc));
            }
        }
    }
    kozou_nameset_free(&used_glyph_names);

    pdf_obj *new_font = pdf_add_object(ctx, dst, pdf_new_dict(ctx, dst, 8));
    pdf_dict_put(ctx, new_font, PDF_NAME(Type), PDF_NAME(Font));
    pdf_dict_put(ctx, new_font, PDF_NAME(Subtype), PDF_NAME(Type3));
    {
        pdf_obj *v;
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(FontBBox))))
            pdf_dict_put(ctx, new_font, PDF_NAME(FontBBox), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(FontMatrix))))
            pdf_dict_put(ctx, new_font, PDF_NAME(FontMatrix), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(Resources))))
            pdf_dict_put(ctx, new_font, PDF_NAME(Resources), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(Encoding))))
            pdf_dict_put(ctx, new_font, PDF_NAME(Encoding), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(FirstChar))))
            pdf_dict_put(ctx, new_font, PDF_NAME(FirstChar), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(LastChar))))
            pdf_dict_put(ctx, new_font, PDF_NAME(LastChar), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(Widths))))
            pdf_dict_put(ctx, new_font, PDF_NAME(Widths), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(ToUnicode))))
            pdf_dict_put(ctx, new_font, PDF_NAME(ToUnicode), pdf_graft_mapped_object(ctx, gmap, v));
        if ((v = pdf_dict_get(ctx, font_obj, PDF_NAME(Name))))
            pdf_dict_put(ctx, new_font, PDF_NAME(Name), pdf_graft_mapped_object(ctx, gmap, v));
    }
    pdf_dict_put_drop(ctx, new_font, PDF_NAME(CharProcs), new_charprocs);

    return new_font;
}

/* src 側の Form XObject (グラフトしていない、常に確実に読める) から、
 * テキストだけを残した新規 Form XObject を dst に新規作成して返す。
 * 既存のグラフト済みオブジェクトを書き換えるのではなく、常に新規に
 * ストリームを作成するアプローチ — 実機検証で「グラフト済みFormを
 * pdf_update_stream で書き換える」操作がこのPDF構造に対して信頼
 * できないことが判明したため。
 *
 * ネストした Form XObject を Do で参照している場合は、対応する src
 * 側の Form XObject を再帰的に同じ方法で新規作成し、この Form 専用の
 * 新しい /Resources/XObject 辞書で元の名前に差し替える。
 * Image XObject への Do は除去する(背景画像に既に焼き込み済み)。
 * 深さ制限で循環参照を防ぐ。失敗した場合は NULL を返す
 * (呼び出し側で、対応する Do を安全側に倒して除去する)。 */
static pdf_obj *kozou_build_text_only_form(
    fz_context *ctx, pdf_document *dst, pdf_graft_map *gmap,
    pdf_obj *src_xobj, int depth)
{
    if (!src_xobj || depth > 12) return NULL;
    if (!pdf_is_stream(ctx, src_xobj)) return NULL;

    pdf_obj *new_form = NULL;
    fz_buffer *orig = NULL, *ni = NULL, *stripped = NULL;
    pdf_obj *new_xobj_dict = NULL;
    fz_var(new_form); fz_var(orig); fz_var(ni); fz_var(stripped); fz_var(new_xobj_dict);

    fz_try(ctx) {
        pdf_obj *src_res      = pdf_dict_get(ctx, src_xobj, PDF_NAME(Resources));
        pdf_obj *src_own_xobj = src_res ? pdf_dict_get(ctx, src_res, PDF_NAME(XObject)) : NULL;

        /* ネストした Form XObject を先に再帰的に新規作成し、
         * 名前→新規Formの対応表を作る(Image はここに含めない
         * = 対応するDoは名前解決できず除去される)。 */
        if (src_own_xobj) {
            int n = pdf_dict_len(ctx, src_own_xobj);
            for (int k = 0; k < n; k++) {
                pdf_obj *key = pdf_dict_get_key(ctx, src_own_xobj, k);
                const char *keystr = pdf_to_name(ctx, key);
                if (!keystr || !keystr[0]) continue;
                pdf_obj *child_src = pdf_dict_gets(ctx, src_own_xobj, keystr);
                pdf_obj *child_subtype = child_src ? pdf_dict_get(ctx, child_src, PDF_NAME(Subtype)) : NULL;
                if (!child_subtype || !pdf_name_eq(ctx, child_subtype, PDF_NAME(Form))) continue;

                pdf_obj *child_new = kozou_build_text_only_form(ctx, dst, gmap, child_src, depth + 1);
                if (child_new) {
                    if (!new_xobj_dict) new_xobj_dict = pdf_new_dict(ctx, dst, 4);
                    pdf_dict_puts(ctx, new_xobj_dict, keystr, child_new);
                }
            }
        }

        orig     = pdf_load_stream(ctx, src_xobj);
        ni       = kozou_strip_inline_images(ctx, orig);
        stripped = kozou_strip_nontext_paint_ops(ctx, ni, new_xobj_dict);

        /* この Form 専用の新しい /Resources を作る:
         * テキスト描画に必要なリソースをグラフトする。
         * Font/ExtGState に加え、Pattern(グラデーション等の塗りに
         * テキストが Pattern を参照するケースがあるため必須。
         * 実機で "cannot find Pattern resource" エラーが発生し
         * 判明した)、Shading、Pattern が使う ColorSpace、マーク付き
         * コンテンツ(BDC等)が参照する Properties も持ち込む。
         * 通常の画像・写真等(/XObject 配下の Image)は一切持ち込まない
         * (焼き込み済みの背景画像との重複や、プライバシー保護対象の
         *  再露出を防ぐ)。 */
        pdf_obj *new_res = pdf_new_dict(ctx, dst, 2);
        if (src_res) {
            /* /Font は丸ごとグラフトせず、この Form の stripped
             * コンテンツで実際に Tf された名前だけに絞り込んでグラフト
             * する (見た目に影響しない範囲でのみファイルサイズを削減。
             * 詳細は kozou_collect_used_fonts のコメント参照)。 */
            pdf_obj *src_font = pdf_dict_get(ctx, src_res, PDF_NAME(Font));
            if (src_font) {
                KozouNameSet used_fonts;
                KozouFontUsage font_usage;
                unsigned char any_used[32];
                memset(any_used, 0, sizeof(any_used)); /* データ長0等の早期returnでも未初期化にならないように */
                kozou_nameset_init(&used_fonts);
                kozou_fontusage_init(&font_usage);
                kozou_collect_used_fonts(ctx, stripped, &used_fonts, &font_usage, any_used);
                if (used_fonts.count > 0) {
                    pdf_obj *new_font = pdf_new_dict(ctx, dst, (int)used_fonts.count);
                    for (size_t fi = 0; fi < used_fonts.count; fi++) {
                        pdf_obj *font_obj = pdf_dict_gets(ctx, src_font, used_fonts.names[fi]);
                        if (font_obj) {
                            const KozouFontUsageEntry *usage = kozou_fontusage_find(
                                &font_usage, used_fonts.names[fi], strlen(used_fonts.names[fi]));
                            pdf_dict_puts(ctx, new_font, used_fonts.names[fi],
                                          kozou_graft_font_maybe_subset(ctx, dst, gmap, font_obj, usage));
                        }
                    }
                    pdf_dict_put_drop(ctx, new_res, PDF_NAME(Font), new_font);
                } else if (kozou_has_text_show_ops(ctx, stripped)) {
                    /* このFormにテキスト表示演算子はあるのに、その
                     * フォントを選ぶ Tf がローカルに1つも見つからない
                     * (親Formから継承したフォント状態のままTj/TJだけ
                     * 呼んでいる、ネストしたFormで非常に多いケース)。
                     * どのフォント名が実際に有効かはこのFormだけからは
                     * 判定できないため、src_font に列挙されている
                     * 各フォントに対し、このForm内で(フォントを問わず)
                     * 実際に表示された全コードの和集合(any_used)を
                     * 使用状況として適用し、Type3ならサブセット化する。
                     * 複数フォントが候補にある場合、たまたま同じコード
                     * 値を使う無関係なグリフまで残ってしまうことはある
                     * (安全側の近似であり、必要なグリフを誤って消す
                     * ことは無い)。 */
                    int n = pdf_dict_len(ctx, src_font);
                    pdf_obj *new_font = pdf_new_dict(ctx, dst, n > 0 ? n : 1);
                    KozouFontUsageEntry any_entry;
                    any_entry.name = NULL;
                    memcpy(any_entry.used, any_used, sizeof(any_entry.used));
                    for (int fi = 0; fi < n; fi++) {
                        pdf_obj *key = pdf_dict_get_key(ctx, src_font, fi);
                        const char *keystr = pdf_is_name(ctx, key) ? pdf_to_name(ctx, key) : NULL;
                        pdf_obj *font_obj = keystr ? pdf_dict_get_val(ctx, src_font, fi) : NULL;
                        if (keystr && font_obj) {
                            pdf_dict_puts(ctx, new_font, keystr,
                                          kozou_graft_font_maybe_subset(ctx, dst, gmap, font_obj, &any_entry));
                        }
                    }
                    pdf_dict_put_drop(ctx, new_res, PDF_NAME(Font), new_font);
                }
                kozou_fontusage_free(&font_usage);
                kozou_nameset_free(&used_fonts);
            }
            pdf_obj *src_gs = pdf_dict_get(ctx, src_res, PDF_NAME(ExtGState));
            if (src_gs) {
                pdf_dict_put(ctx, new_res, PDF_NAME(ExtGState),
                             pdf_graft_mapped_object(ctx, gmap, src_gs));
            }
            pdf_obj *src_pattern = pdf_dict_get(ctx, src_res, PDF_NAME(Pattern));
            if (src_pattern) {
                pdf_dict_put(ctx, new_res, PDF_NAME(Pattern),
                             pdf_graft_mapped_object(ctx, gmap, src_pattern));
            }
            pdf_obj *src_shading = pdf_dict_get(ctx, src_res, PDF_NAME(Shading));
            if (src_shading) {
                pdf_dict_put(ctx, new_res, PDF_NAME(Shading),
                             pdf_graft_mapped_object(ctx, gmap, src_shading));
            }
            pdf_obj *src_cs = pdf_dict_get(ctx, src_res, PDF_NAME(ColorSpace));
            if (src_cs) {
                pdf_dict_put(ctx, new_res, PDF_NAME(ColorSpace),
                             pdf_graft_mapped_object(ctx, gmap, src_cs));
            }
            pdf_obj *src_props = pdf_dict_get(ctx, src_res, PDF_NAME(Properties));
            if (src_props) {
                pdf_dict_put(ctx, new_res, PDF_NAME(Properties),
                             pdf_graft_mapped_object(ctx, gmap, src_props));
            }
        }
        if (new_xobj_dict) {
            pdf_dict_put(ctx, new_res, PDF_NAME(XObject), new_xobj_dict);
        }

        pdf_obj *form_dict = pdf_new_dict(ctx, dst, 6);
        pdf_dict_put(ctx, form_dict, PDF_NAME(Type), PDF_NAME(XObject));
        pdf_dict_put(ctx, form_dict, PDF_NAME(Subtype), PDF_NAME(Form));
        pdf_obj *src_bbox = pdf_dict_get(ctx, src_xobj, PDF_NAME(BBox));
        if (src_bbox) {
            pdf_dict_put(ctx, form_dict, PDF_NAME(BBox),
                         pdf_graft_mapped_object(ctx, gmap, src_bbox));
        }
        pdf_obj *src_matrix = pdf_dict_get(ctx, src_xobj, PDF_NAME(Matrix));
        if (src_matrix) {
            pdf_dict_put(ctx, form_dict, PDF_NAME(Matrix),
                         pdf_graft_mapped_object(ctx, gmap, src_matrix));
        }
        pdf_dict_put(ctx, form_dict, PDF_NAME(Resources), new_res);

        new_form = pdf_add_stream(ctx, dst, stripped, form_dict, 0);
    }
    fz_always(ctx) {
        fz_drop_buffer(ctx, stripped);
        fz_drop_buffer(ctx, ni);
        fz_drop_buffer(ctx, orig);
    }
    fz_catch(ctx) {
        fz_warn(ctx, "kozou_build_text_only_form: failed at depth %d: %s",
                depth, fz_caught_message(ctx));
        new_form = NULL;
    }

    return new_form;
}

/* ------------------------------------------------------------------ */
/* kozou_get_doc_info                                                  */
/*                                                                     */
/* ドキュメントの基本情報を取得する（Rust バインディングを使わない）。 */
/* fz_open_document → fz_layout_document（reflowable のみ）           */
/* → ページ数・各ページの bounds を取得する。                         */
/*                                                                     */
/* page_rects: 呼び出し側が確保した fz_rect の配列                   */
/*             (max_pages 個分のスペースが必要)                        */
/* out_page_count: 実際のページ数を返す                               */

/* ------------------------------------------------------------------ */
/* kozou_render_page                                                   */
/*                                                                     */
/* 指定ページを DPI でレンダリングして JPEG または PNG バイト列を返す。 */
/* mupdf-rs の Document::open（グローバルコンテキスト）を使わないため  */
/* Windows での font_kit フリーズが発生しない。                        */
/*                                                                     */
/* out_buf: 呼び出し側で確保・解放不要。fz_buffer* を返す。           */
/*          使用後に kozou_drop_buffer で解放すること。               */
/* format: 0=JPEG, 1=PNG                                              */

void kozou_drop_buffer(fz_context *ctx, fz_buffer *buf)
{
    if (buf) fz_drop_buffer(ctx, buf);
}

/* fz_buffer の内容を取得するヘルパー */
size_t kozou_buffer_get_data(fz_context *ctx, fz_buffer *buf,
                              const unsigned char **data_out)
{
    if (!buf || !data_out) return 0;
    unsigned char *data = NULL;
    size_t len = fz_buffer_storage(ctx, buf, &data);
    *data_out = data;
    return len;
}

/* ================================================================== */
/* 隠しテキスト検出                                                     */
/* ================================================================== */

/* ── 共通 XObject 追跡コンポーネント ──────────────────────────────────────
 * 全検出デバイスに埋め込んで使用する。
 * stext ベースの検出では fz_run_page でこのデバイスを先に走らせ、
 * 文字座標 → (xobj_xref, internal_x, internal_y) のマップを構築する。
 * buried デバイスでは KozouBuriedDevice 内に直接埋め込む。
 * ─────────────────────────────────────────────────────────────────────── */

/* 1文字分のXObject情報 */
typedef struct {
    float page_x, page_y;    /* ページ座標 (MuPDF デバイス座標, Y下向き) */
    int   xobj_xref;         /* 所属 XObject xref (0=トップレベル) */
    float ix, iy;            /* XObject 内部座標 (Y上向き PDF 座標系) */
    int   ucs;               /* Unicode コードポイント (取り違え防止の識別子) */
    float size;              /* フォントサイズ pt (同上) */
} KozouCharXObj;

#define KOZOU_XOBJ_CHAR_MAX 65536

/* XObject スタックフレーム */
#define KOZOU_XOBJ_MAX_DEPTH 32
typedef struct {
    int       xref;          /* 現在の XObject xref (0=トップレベル) */
    fz_matrix ctm;           /* XObject → デバイス座標への変換行列 */
    fz_matrix inv_ctm;       /* デバイス → XObject 内部座標への逆変換行列 */
} KozouXObjFrame;

typedef struct {
    fz_device      base;
    KozouXObjFrame stack[KOZOU_XOBJ_MAX_DEPTH];
    int            depth;
    KozouCharXObj  chars[KOZOU_XOBJ_CHAR_MAX];
    int            char_count;
} KozouXObjDevice;

/* ------------------------------------------------------------------ */
/* kozou_detect_transparent_text                                       */
/*                                                                     */
/* ページ内の透明テキスト（alpha=0）を検出して JSON で返す。           */
/*                                                                     */
/* fz_stext_char.argb は上位8bit が alpha、残り24bit が RGB。          */
/* fz_stext_char.flags: FZ_STEXT_FILLED=16, FZ_STEXT_STROKED=32        */
/*   flags=0 → Tr=3/7 invisible, flags=16 → 通常描画                  */
/* alpha == 0 → 完全透明（不可視）。                                   */
/* alpha > 0 かつ alpha < threshold → 半透明（ほぼ不可視）。           */
/*                                                                     */
/* 出力 JSON 形式（fz_output *out に書き込む）:                        */
/* {                                                                   */
/*   "ok": true,                                                       */
/*   "page": <page_index>,                                             */
/*   "hits": [                                                         */
/*     {                                                               */
/*       "char": "<Unicode文字>",                                      */
/*       "alpha": <0-255>,       // 0=完全透明                        */
/*       "color_rgb": [R, G, B], // 0-255                             */
/*       "origin": [x, y],       // pt 単位                           */
/*       "quad": [ul.x,ul.y, ur.x,ur.y, ll.x,ll.y, lr.x,lr.y],       */
/*       "size": <float>         // フォントサイズ pt                  */
/*     }, ...                                                          */
/*   ]                                                                 */
/* }                                                                   */
/*                                                                     */
/* alpha_threshold: この値以下（0-255）を透明とみなす。                */
/*   0 = 完全透明のみ検出                                              */
/*  25 = alpha < 10% も検出                                            */
/* ------------------------------------------------------------------ */

/* 前方宣言: 定義は本ファイル後方(kozou_scan_xobjs_for_target のすぐ後)。
 * 各種検出処理(kozou_detect_transparent_text, kozou_detect_low_contrast_text,
 * kozou_detect_tiny_text, kozou_detect_buried_text)からも、無害化処理と
 * 全く同じ実装(実際の /Do 呼び出しを辿る、曖昧さのない探索)を使うために
 * 必要。座標的な近さ・サイズ許容だけに頼った取り違いを構造的に防ぐため、
 * 検出時点でXObject自身のcontent stream内でのTj/TJコマンド通し番号を
 * 1回だけ確定させ、無害化リクエストにそのまま引き継げるようにする
 * (is_buried検出での導入がオリジナル。詳細はkozou_detect_buried_text
 * 内のコメント、および kozou_blank_all_bt_blocks_hv_ctm 内の
 * xobj_tj_seq 関連コメントを参照)。 */
static void kozou_find_all_xobjs_by_tm(
    fz_context   *ctx,
    pdf_document *pdf,
    pdf_page     *ppage,
    float         ix,
    float         iy,
    float         tol,
    int           want_font_class,
    int          *out_xrefs,
    int          *out_tj_seqs,
    int          *n_out,
    int           max_out);

/* ================================================================== */
/* ③ 見えにくい色検出: 文字色と背景色のコントラスト比が低い文字を検出   */
/* ================================================================== */

/* ------------------------------------------------------------------ */
/* 内部: コントラスト比計算 (WCAG 2.1 相対輝度)                        */
/* 戻り値: 1.0(同色) 〜 21.0(白黒)                                    */

/* ------------------------------------------------------------------ */
/* 知覚色差: sRGB → CIELAB 変換と ΔE 計算                              */
/* グラデーション背景でも一貫した尺度で「肉眼で見える差」を測るため、    */
/* WCAG コントラスト比に加えて知覚均等色差 (ΔE) を用いる。              */
/* 第1レイヤーでは ΔE76 (CIE76, Lab ユークリッド距離) を使用。          */
/* 参考値: ΔE < 1 ほぼ区別不可 / 1-2 訓練された目で識別 /              */
/*         2-10 一見して分かる / 11-49 大きく異なる / 100 反対色       */

/* ------------------------------------------------------------------ */
/* 内部: 塗り矩形リスト（描画順に蓄積する）                             */
/* ------------------------------------------------------------------ */
#define KOZOU_MAX_FILLS 4096

typedef struct {
    float x0, y0, x1, y1;  /* pt 座標（PDF座標系: Y上向き）*/
    float r, g, b;
    int   draw_order;       /* 描画順インデックス */
} KozouFillRect;

#define KOZOU_MAX_TEXT_EVENTS 4096
typedef struct {
    float x, y;       /* テキスト原点 */
    int   draw_order; /* 描画順 */
} KozouTextEvent;

typedef struct {
    KozouFillRect  rects[KOZOU_MAX_FILLS];
    int            count;
    int            global_order;
    KozouTextEvent texts[KOZOU_MAX_TEXT_EVENTS];
    int            text_count;
} KozouFillList;

/* ------------------------------------------------------------------ */
/* 内部: カスタム fz_device — fill_path コールバックで塗り矩形を記録    */
/* ------------------------------------------------------------------ */
typedef struct {
    fz_device  base;    /* 必ず先頭に置く */
    KozouFillList *fills;
    fz_context *ctx;
} KozouFillDevice;

/* ------------------------------------------------------------------ */
/* 内部: 文字位置に最も近い（直前に描画された）塗り矩形の色を返す       */
/* 文字の原点(ox, oy)を包含する矩形のうち、リスト上で最後のものを選ぶ。 */
/* 見つからない場合は -1 を返す。                                       */

/* ------------------------------------------------------------------ */
/* kozou_detect_low_contrast_text                                      */
/*                                                                     */
/* 文字色と背景色のコントラスト比が contrast_threshold 以下の文字を    */
/* 検出して JSON で返す。                                              */
/*                                                                     */
/* contrast_threshold: 1.0〜21.0 (デフォルト: 1.2)                    */
/*   1.0 = 完全に同色のみ（最も厳格）                                  */
/*   1.2 = ほぼ同色（標準: 約5%の輝度差以下）                          */
/*   1.5 = わずかに見えにくい（緩め）                                  */
/*   3.0 = かなり見えにくい（WCAGの最低基準4.5:1の半分以下）            */
/*                                                                     */
/* 出力 JSON:                                                          */
/* {                                                                   */
/*   "ok": true, "page": N,                                           */
/*   "hits": [{                                                        */
/*     "char": "X",                                                    */
/*     "color_rgb": [R,G,B],       // 文字色 0-255                    */
/*     "bg_color_rgb": [R,G,B],    // 背景色 0-255                    */
/*     "contrast": 1.23,           // コントラスト比                   */
/*     "origin": [x,y],            // pt                              */
/*     "quad": [...],                                                  */
/*     "size": 12.0                                                    */
/*   }]                                                               */
/* }                                                                   */
/* ------------------------------------------------------------------ */
/* リング32点中、低コントラスト点がこの割合以上を占めたら「埋没」と判定する
 * デフォルトは0.75(32点中24点以上)。0.4(40%)では、輪郭のみ低コントラスト
 * になりがちなType3装飾フォント等での誤検出(false positive)が目立った
 * ため引き上げた経緯がある一方、0.75は行の高さに対して小さいハイライト
 * 矩形では縦長文字(ascender/cap高)だけ境界はみ出しで検出漏れしやすい
 * (test_color.pdfで実測)。用途(誤検出許容度 vs 見逃し許容度)に応じて
 * GUI等の呼び出し元から調整できるよう引数化した。 */
#define KOZOU_LC_RATIO_THRESHOLD_DEFAULT 0.75f

/* ------------------------------------------------------------------ */
/* kozou_lc_is_shadow_duplicate                                        */
/* ------------------------------------------------------------------ */
/* 同じstextページ内に、同じ文字コード・ほぼ同じ位置で、かつ有意に不透明な
 * (=はっきり見えている) 別の文字インスタンスが存在するかを調べる。
 *
 * Canva等のデザインツールは「白フチ取り/ドロップシャドウ+本体色」という、
 * 同一文字を色/不透明度違いで複数枚重ねる表現をよく使う。この場合、
 * 半透明フチ取り層(例: alpha=102)は本体の不透明層(alpha=255)にほぼ
 * 完全に隠れて描画されるため、コントラスト比だけを見ると「背景と同化
 * している」と判定されがちだが、実際には情報を隠す意図も効果もない
 * (読者が目にするのは常に上に重なる不透明な本体層であり、フチ取り層
 * 単体を「隠しテキスト」として無害化しても盗み見られる情報は増減
 * しない。むしろフチ取り効果の一部が欠けて見た目が乱れるだけの実害の
 * 方が大きい)。低コントラスト検出がこの種の装飾的重ね書きを拾わない
 * ようにするためのガード。 */

/* ------------------------------------------------------------------ */
/* kozou_json_escape_cp                                                */
/* ------------------------------------------------------------------ */
/* Unicodeコードポイント cp 1個分を、JSON文字列リテラルの内容として     */
/* そのまま埋め込める形に変換して escaped (呼び出し元が用意する char[32]) */
/* に書き込む。                                                         */
/*                                                                      */
/* kozou_detect_low_contrast_text / kozou_detect_tiny_text /            */
/* kozou_detect_buried_text は、以前は制御文字だけでなく cp > 0x7E の    */
/* 非ASCII文字全てを "\u%04X" 形式でエスケープしていた。%04X は「最小    */
/* 4桁」であって上限ではないため、U+10000以上(絵文字等の追加面文字、     */
/* 例: U+1F338 桜)を渡すと "\u1F338" という *5桁* の文字列を出力して     */
/* しまう。JSON仕様の \uXXXX は厳密に4桁でなければならず、これを読んだ   */
/* 標準的なJSONパーサは "\u1F33"(4桁, たまたま実在するギリシャ文字       */
/* U+1F33 "ἳ" になる)を1文字として確定させ、残る "8" を独立した次の      */
/* 文字として解釈してしまう(実機で確認: 桜の絵文字(U+1F338)を検出した    */
/* 際、GUI上の検出結果表示が「ἳ8」という無関係な2文字に化けた。これは    */
/* たまたまの表示崩れではなく、この時点でJSON自体が壊れて2文字に分裂     */
/* している)。                                                          */
/*                                                                      */
/* kozou_detect_transparent_text (本関数の少し前で定義) は当初から       */
/* 非ASCII文字を生のUTF-8バイト列としてJSON文字列にそのまま埋め込み      */
/* (JSON文字列はUTF-8を直接含められる)、\uXXXX エスケープは制御文字      */
/* (cp < 0x20、常に4桁に収まるため安全)専用にしていた。ここではその      */
/* 正しい実装を共通化し、低コントラスト/極小フォント/オブジェクト裏      */


/* ================================================================== */
/* ⑤ オブジェクト裏に隠されたテキストの検出（改訂版）                  */
/*                                                                     */
/* 設計:                                                               */
/*   Pass 1: fz_run_page で fill_path/fill_image/fill_text を          */
/*           event_index 付きで記録。                                  */
/*           fill_text は PDF座標(Y上向き)→デバイス座標(Y下向き)に変換。*/
/*   Pass 2: fz_stext_page で文字を取得し、                            */
/*           origin が最近傍の fill_text イベントと対応付け。           */
/*           その fill_text の event_index より大きい event_index を    */
/*           持ち、かつ文字 bbox を cover_ratio 以上覆う               */
/*           fill_path/fill_image があれば「隠蔽」と判定。             */
/* ================================================================== */

/* 内部: 塗りパスイベント (fill_path / fill_image) */
typedef struct {
    int   event_index;
    int   xobj_xref;         /* 所属 XObject の xref (0=トップレベル) */
    float x0, y0, x1, y1;   /* デバイス座標 (Y下向き) */

    /* SMask/Mask を持つ画像カバーの精査用 (fill_path 由来では is_image=0)。
     * 画像は矩形(bbox)が重なっていても実際には透明な部分があり得るため、
     * 後段でグリフと重なる領域だけをピクセル単位でサンプリングする
     * (kozou_cover_alpha_ok 参照)。fz_keep_image で参照を保持し、
     * 検出処理の終了時 (kozou_detect_buried_text の fz_always) に
     * fz_drop_image で解放する。 */
    int       is_image;
    fz_image *image;   /* NULL = 通常のパスカバー、またはマスク無し画像 */
    fz_matrix ctm;      /* この画像描画時の CTM (unit square → デバイス座標) */

    /* 1 = bbox の全面を不透明に塗りつぶす覆い (alpha>=0.99 で、パスなら塗り率が
     * ほぼ 1、画像ならマスク無しで軸に平行)。半透明・回転図形・マスク付き画像は 0。
     * 文字 bbox をこの覆いがほぼ完全に覆うなら、画素検証 (kozou_buried_pixels_show_ink)
     * を省いて埋没と確定できる。画素検証は元ページ全体とテキスト除外描画の差を見るため、
     * 隠れた文字の bbox に重なる「別の見えている文字」のインクまで数えてしまうので、
     * 覆いが確実に不透明な場合は使わない。 */
    int       solid_opaque;
} KozouCoverRect;

/* 内部: テキスト文字イベント (fill_text) */
typedef struct {
    int   event_index;
    int   xobj_xref;         /* 所属 XObject の xref (0=トップレベル) */
    int   ucs;               /* Unicode (取り違え防止: stext 文字との対応付け) */
    float ix, iy;            /* XObject 内部座標系での origin */
    float ox, oy;            /* デバイス座標 (Y下向き) */
    float x0, y0, x1, y1;   /* グリフ bbox (デバイス座標) */

    /* このテキストが描画された時点で有効だったクリップ矩形のスナップ
     * ショット。Tr=0(通常描画)の可視テキストであっても、その文字位置を
     * 含まない小さなクリップ矩形の内側に押し込めることで見た目上隠す
     * ことができる (覆うオブジェクトが無いため fill_path/fill_image側の
     * カバー判定では検出できない別系統の隠蔽手口)。
     * has_clip=0 の場合はクリップ無し (制限なし)。 */
    int     has_clip;
    fz_rect clip;
} KozouTextEvt;

#define KOZOU_MAX_COVERS 8192
#define KOZOU_MAX_TEXTS  32768
/* keep_text の層分割用に記録する「非テキストの塗り」の上限 (超えたら層分割を諦める) */
#define KOZOU_MAX_PAINTS 65536

/* 非テキストの塗り (fill_path/stroke_path/fill_shade/fill_image/fill_image_mask) の記録。
 * 配列の添字 = 通し番号 (seq)。kozou_filter_device が数える通し番号と一致する。 */
typedef struct {
    int           ev;                /* テキストイベントと共通の描画順 (event_counter) */
    float         x0, y0, x1, y1;   /* クリップ後の bbox (デバイス座標) */
    unsigned char bad;               /* 層に分けると見た目が変わる (非標準ブレンド/不透明度<1のグループ内 等) */
} KozouPaintRec;

typedef struct {
    KozouCoverRect covers[KOZOU_MAX_COVERS];
    int            cover_count;
    KozouTextEvt   texts[KOZOU_MAX_TEXTS];
    int            text_count;
    int            event_counter;
    float          page_h;   /* ページ高さ (pt) — Y 変換用 */
    /* 0(既定・ゼロ初期化) = 従来どおり alpha<0.5 の塗りは覆いとみなさない。
     * 1 = 半透明の塗り (alpha>=KOZOU_COVER_TRANSLUCENT_MIN_ALPHA) も覆いとして
     * 記録する。keep_text の隠し直しパッチ用 (kozou_collect_partial_cover_regions)
     * で、埋没テキストの検出/無害化 (kozou_detect_buried_text) には影響しない。 */
    int            accept_translucent;

    /* keep_text の層分割用 (既定は 0/NULL = 記録しない。検出/無害化には影響しない)。
     * record_paints=1 のとき、非テキストの塗りを全て paints[] に記録する
     * (フィルタデバイスと同じ数え方: ソフトマスクの定義中の塗りは数えない)。 */
    int            record_paints;
    KozouPaintRec *paints;
    int            paint_count, paint_cap, paint_overflow;
    int            lowfill_raster_count; /* 低塗り率パスの実形状判定を行った回数 (上限あり) */
    int            lowfill_cover_count;  /* 低塗り率パス由来で登録した覆いの数 (上限あり) */
    /* 1 = 探索 (cover_ratio < KOZOU_BURIED_PROBE_RATIO)。塗り率が低いパス (吊り紐の
     * 付いた星・月を 1 本にまとめた複合パス等) も、実際に塗られた部分を覆いとして記録する。
     * 通常の検出/無害化 (0) では従来どおり記録しない。 */
    int            probe_lowfill;
} KozouBuriedList;

/* accept_translucent 時に覆いとして記録する塗りの最小 alpha */
#define KOZOU_COVER_TRANSLUCENT_MIN_ALPHA 0.02f

/* cover_ratio がこの値未満の検出は「少しでも覆われた文字を拾う探索」(hayro 版キープ
 * テキストが、隠し直しパッチを試すページを選ぶ用途で 0.02 を渡す) とみなし、上の画素
 * 検証をしない。画素検証は「見えている文字を除去対象から外す」ためのものなので、探索で
 * 使うと、ほぼ全面が見えているが一部だけ星や線で覆われた文字 (タイトルの上に重ねた飾り
 * 等) まで外れて、パッチが必要なページが見つからなくなる。 */
#define KOZOU_BURIED_PROBE_RATIO 0.1f



/* ──────────────────────────────────────────────────────────────────
 * パスの実塗り面積を計算する (buried 誤検出防止)
 *
 * fz_bound_path はパスのバウンディングボックスを返すため、罫線・枠・グリッド
 * のように「細い線だが bbox は広い」パスを塗りつぶし矩形と誤認してしまう。
 * (例: カレンダーの罫線10本 → bbox はカレンダー全体 → 内側の可視テキストを
 *  すべて buried と誤判定し、無害化で可視テキストを破壊する)
 *
 * 各サブパスの符号付き面積 (シューレース公式) を積算し、デバイス座標系での
 * 実塗り面積を求める。曲線は終点で近似 (枠/線 vs 面塗りの判別には十分)。
 * 塗り面積 / bbox面積 が小さいパスは「枠・線」とみなし被覆対象から除外する。
 * ───────────────────────────────────────────────────────────────── */
typedef struct {
    fz_matrix ctm;
    fz_point  start;   /* サブパス始点 (デバイス座標) */
    fz_point  cur;     /* 現在点 (デバイス座標) */
    double    area2;   /* 符号付き面積の2倍を積算 */
    int       has_sub; /* サブパス開始済みか */
} KozouAreaWalk;

static void kozou_area_close_sub(KozouAreaWalk *w)
{
    if (w->has_sub)
        w->area2 += (double)w->cur.x * w->start.y - (double)w->start.x * w->cur.y;
}
static void kozou_area_edge(KozouAreaWalk *w, fz_point p)
{
    w->area2 += (double)w->cur.x * p.y - (double)p.x * w->cur.y;
    w->cur = p;
}
static void kozou_area_moveto(fz_context *ctx, void *arg, float x, float y)
{
    (void)ctx; KozouAreaWalk *w = (KozouAreaWalk *)arg;
    kozou_area_close_sub(w); /* 直前サブパスを暗黙クローズ (fill は暗黙閉路) */
    w->start = w->cur = fz_transform_point(fz_make_point(x, y), w->ctm);
    w->has_sub = 1;
}
static void kozou_area_lineto(fz_context *ctx, void *arg, float x, float y)
{
    (void)ctx; KozouAreaWalk *w = (KozouAreaWalk *)arg;
    kozou_area_edge(w, fz_transform_point(fz_make_point(x, y), w->ctm));
}
static void kozou_area_curveto(fz_context *ctx, void *arg,
    float x1, float y1, float x2, float y2, float x3, float y3)
{
    (void)ctx; (void)x1; (void)y1; (void)x2; (void)y2;
    KozouAreaWalk *w = (KozouAreaWalk *)arg;
    kozou_area_edge(w, fz_transform_point(fz_make_point(x3, y3), w->ctm));
}
static void kozou_area_quadto(fz_context *ctx, void *arg,
    float x1, float y1, float x2, float y2)
{
    (void)ctx; (void)x1; (void)y1;
    KozouAreaWalk *w = (KozouAreaWalk *)arg;
    kozou_area_edge(w, fz_transform_point(fz_make_point(x2, y2), w->ctm));
}
static void kozou_area_curvetov(fz_context *ctx, void *arg,
    float x2, float y2, float x3, float y3)
{
    (void)ctx; (void)x2; (void)y2;
    KozouAreaWalk *w = (KozouAreaWalk *)arg;
    kozou_area_edge(w, fz_transform_point(fz_make_point(x3, y3), w->ctm));
}
static void kozou_area_curvetoy(fz_context *ctx, void *arg,
    float x1, float y1, float x3, float y3)
{
    (void)ctx; (void)x1; (void)y1;
    KozouAreaWalk *w = (KozouAreaWalk *)arg;
    kozou_area_edge(w, fz_transform_point(fz_make_point(x3, y3), w->ctm));
}
static void kozou_area_closepath(fz_context *ctx, void *arg)
{
    (void)ctx; KozouAreaWalk *w = (KozouAreaWalk *)arg;
    w->cur = w->start; /* 始点に戻る (面積寄与は close_sub でまとめて計上) */
}

/* パスの「実塗り面積 / bbox面積」比を返す (0.0〜約1.0)。
 * bbox が退化している場合は 0。曲線終点近似のため面塗りは過小評価され得るが、
 * 枠・線 (比≈0) と面塗り (比が大) の判別には十分。 */
static float kozou_path_fill_ratio(
    fz_context *ctx, const fz_path *path, fz_matrix ctm, fz_rect bbox)
{
    float bw = bbox.x1 - bbox.x0, bh = bbox.y1 - bbox.y0;
    float barea = bw * bh;
    if (barea <= 0.0f) return 0.0f;
    fz_path_walker walker = {
        kozou_area_moveto, kozou_area_lineto, kozou_area_curveto,
        kozou_area_closepath, kozou_area_quadto,
        kozou_area_curvetov, kozou_area_curvetoy
    };
    KozouAreaWalk w;
    memset(&w, 0, sizeof(w));
    w.ctm = ctm;
    fz_walk_path(ctx, path, &walker, &w);
    kozou_area_close_sub(&w); /* 最終サブパスを暗黙クローズ */
    double filled = fabs(w.area2) * 0.5;
    return (float)(filled / (double)barea);
}

/* 細い線・枠とみなす実塗り面積比の下限。
 * これ未満のパスは「面塗りで覆っている」のではなく罫線/枠なので被覆対象外。
 * 罫線グリッドは比≈0、面塗り矩形は≈1、円/角丸も終点近似で 0.5 前後を確保。 */
#define KOZOU_BURIED_MIN_FILL_RATIO 0.20f

/* クリップ矩形の深さ上限。実務上のPDFでこれを超える深さの入れ子クリップは
 * ほぼ無いが、超過した場合は "現状維持" のまま対応する pop を待つ
 * (clip_over_depth で push/pop の対応を崩さない)。 */
#define KOZOU_MAX_CLIP_DEPTH 256

/* ---- デバイス ---- */
typedef struct {
    fz_device      base;
    KozouBuriedList *list;
    KozouXObjFrame  xobj_stack[KOZOU_XOBJ_MAX_DEPTH];
    int             xobj_depth; /* 現在のスタック深さ (0=トップレベル) */

    /* アクティブなクリップ矩形のスタック (bbox近似)。
     * fill_path/fill_image が実際に見える範囲を正しく評価するため、
     * clip_path 等で押し込まれた scissor (MuPDFが既に親クリップと
     * 交差計算済みの矩形) をそのまま積む。 */
    fz_rect         clip_stack[KOZOU_MAX_CLIP_DEPTH];
    int             clip_depth;      /* 実際にスタックされている深さ */
    int             clip_over_depth; /* 上限超過分の push 回数 (対応する pop で相殺) */

    /* 層分割用の記録 (list->record_paints のときだけ使う) */
    int             depth_mask;      /* ソフトマスク定義中の入れ子の深さ (中の塗りは数えない) */
    fz_rect         mask_area;       /* begin_mask の area (end_mask でクリップとして積む) */
    int             group_bad;       /* 非標準ブレンド/不透明度<1/knockout のグループの入れ子の数 */
    unsigned char   group_bad_stack[64];
    int             group_sp;

    /* 透明グループ (Form XObject に ca<1 を掛けて Do した場合など) の不透明度の積。
     * グループ内の塗りは alpha=1 で通知されるが、実際の見た目はグループ全体の不透明度で
     * 薄まる。これを掛けないと、半透明の白い円などを「完全に不透明な覆い」と誤認し、
     * 透けて見えている文字を埋没テキストとして除去してしまう。 */
    float           group_alpha;            /* 現在の積 (初期値 1.0) */
    float           group_alpha_stack[64];  /* begin_group 直前の積 */
    int             group_alpha_sp;
    int             group_alpha_over;       /* 深すぎる入れ子 (積は変えずに対応だけ取る) */
} KozouBuriedDevice;

/* 塗りの alpha に、囲んでいる透明グループの不透明度を掛けた実効 alpha */
static float kozou_buried_eff_alpha(const KozouBuriedDevice *dev, float alpha)
{
    return alpha * dev->group_alpha;
}

/* 現在有効なクリップ矩形との交差を返す。clip_depth==0 (クリップ無し) の
 * 場合は bbox をそのまま返す。fz_infinite_rect 等の特別な番兵値の解釈に
 *依存したくないため、素朴な軸並行矩形の交差計算を自前で行う。 */
static fz_rect kozou_buried_clip_intersect(const KozouBuriedDevice *dev, fz_rect bbox)
{
    if (dev->clip_depth <= 0) return bbox;
    fz_rect c = dev->clip_stack[dev->clip_depth - 1];
    fz_rect r;
    r.x0 = bbox.x0 > c.x0 ? bbox.x0 : c.x0;
    r.y0 = bbox.y0 > c.y0 ? bbox.y0 : c.y0;
    r.x1 = bbox.x1 < c.x1 ? bbox.x1 : c.x1;
    r.y1 = bbox.y1 < c.y1 ? bbox.y1 : c.y1;
    return r;
}

static int kozou_buried_rect_is_empty(fz_rect r)
{
    return r.x0 >= r.x1 || r.y0 >= r.y1;
}

static void kozou_buried_push_clip(KozouBuriedDevice *dev, fz_rect scissor)
{
    if (dev->clip_depth < KOZOU_MAX_CLIP_DEPTH) {
        dev->clip_stack[dev->clip_depth] = kozou_buried_clip_intersect(dev, scissor);
        dev->clip_depth++;
    } else {
        dev->clip_over_depth++;
    }
}

static void kozou_buried_pop_clip(fz_context *ctx, fz_device *dev_)
{
    (void)ctx;
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->clip_over_depth > 0) dev->clip_over_depth--;
    else if (dev->clip_depth > 0) dev->clip_depth--;
}

/* clip_path/clip_stroke_path/clip_image_mask は「これから描画される内容が
 * この矩形(scissor)でクリップされる」ことをデバイスに通知するコールバック。
 * scissor はMuPDF側で既に親クリップと交差計算済みのデバイス空間bboxなので、
 * そのままスタックに積むだけでよい (パス形状そのものの精密なクリップ形状
 * までは追わず、外接矩形近似で扱う。fill_path/fill_image のカバー判定自体
 * が既にbbox近似のため一貫している)。
 *
 * clip_text/clip_stroke_text は意図的に実装しない: Tr=7 (クリップのみ・
 * 不可視) の文字はこれらのコールバックが未設定 (NULL) の場合に限って
 * MuPDF が fill_text 経由でも通知してくれる (invisible_mode/clip_only 検出
 * が fill_text 側に依存している既存の挙動、下のコメント参照)。ここで
 * clip_text を実装してしまうと Tr=7 の文字が fill_text に来なくなり、
 * 別機能である不可視テキスト検出を壊してしまうため、テキスト系クリップは
 * 対象外のままにする (今回の誤検出はパスのクリップ (re → W* → n) が原因であり
 * テキストクリップ由来ではないため、この範囲で実害はない)。 */
static void kozou_buried_clip_path(
    fz_context *ctx, fz_device *dev_, const fz_path *path,
    int even_odd, fz_matrix ctm, fz_rect scissor)
{
    (void)ctx; (void)path; (void)even_odd; (void)ctm;
    kozou_buried_push_clip((KozouBuriedDevice *)dev_, scissor);
}
static void kozou_buried_clip_stroke_path(
    fz_context *ctx, fz_device *dev_, const fz_path *path,
    const fz_stroke_state *stroke, fz_matrix ctm, fz_rect scissor)
{
    (void)ctx; (void)path; (void)stroke; (void)ctm;
    kozou_buried_push_clip((KozouBuriedDevice *)dev_, scissor);
}
static void kozou_buried_clip_image_mask(
    fz_context *ctx, fz_device *dev_, fz_image *image,
    fz_matrix ctm, fz_rect scissor)
{
    (void)ctx; (void)image; (void)ctm;
    kozou_buried_push_clip((KozouBuriedDevice *)dev_, scissor);
}

/* 非テキストの塗り1件を paints[] に記録し、その描画順 (ev) を返す。記録しない
 * 場合 (無効・ソフトマスク定義中・上限超過) は -1。 */
static int kozou_paint_record(KozouBuriedDevice *dev, fz_rect bbox)
{
    KozouBuriedList *L = dev->list;
    if (!L || !L->record_paints || dev->depth_mask > 0) return -1;
    if (L->paint_count >= KOZOU_MAX_PAINTS) { L->paint_overflow = 1; return -1; }
    if (L->paint_count == L->paint_cap) {
        int nc = L->paint_cap ? L->paint_cap * 2 : 256;
        KozouPaintRec *np = (KozouPaintRec *)realloc(L->paints, sizeof(KozouPaintRec) * (size_t)nc);
        if (!np) { L->paint_overflow = 1; return -1; }
        L->paints = np;
        L->paint_cap = nc;
    }
    fz_rect nb = bbox;
    if (nb.x0 > nb.x1) { float t = nb.x0; nb.x0 = nb.x1; nb.x1 = t; }
    if (nb.y0 > nb.y1) { float t = nb.y0; nb.y0 = nb.y1; nb.y1 = t; }
    fz_rect cb = kozou_buried_clip_intersect(dev, nb);
    KozouPaintRec *pr = &L->paints[L->paint_count++];
    pr->ev  = L->event_counter++;
    pr->x0 = cb.x0; pr->y0 = cb.y0; pr->x1 = cb.x1; pr->y1 = cb.y1;
    pr->bad = dev->group_bad > 0 ? 1 : 0;
    return pr->ev;
}

static void kozou_buried_stroke_path(
    fz_context *ctx, fz_device *dev_, const fz_path *path,
    const fz_stroke_state *stroke, fz_matrix ctm, fz_colorspace *cs,
    const float *color, float alpha, fz_color_params cp)
{
    (void)cs; (void)color; (void)alpha; (void)cp;
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->list && dev->list->record_paints && dev->depth_mask == 0)
        kozou_paint_record(dev, fz_bound_path(ctx, path, stroke, ctm));
}
static void kozou_buried_fill_shade(
    fz_context *ctx, fz_device *dev_, fz_shade *shade, fz_matrix ctm,
    float alpha, fz_color_params cp)
{
    (void)alpha; (void)cp;
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->list && dev->list->record_paints && dev->depth_mask == 0)
        kozou_paint_record(dev, fz_bound_shade(ctx, shade, ctm));
}
static void kozou_buried_fill_image_mask(
    fz_context *ctx, fz_device *dev_, fz_image *image, fz_matrix ctm,
    fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    (void)ctx; (void)image; (void)cs; (void)color; (void)alpha; (void)cp;
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->list && dev->list->record_paints && dev->depth_mask == 0)
        kozou_paint_record(dev, fz_transform_rect(fz_unit_rect, ctm));
}
/* ソフトマスク: 定義中 (begin_mask〜end_mask) の塗りは数えない。end_mask 以降、
 * マスクはクリップとして扱われ pop_clip で外れるので、clip を1つ積んで対応を取る。
 * (層分割の記録時だけ。従来の検出の挙動は変えない) */
static void kozou_buried_begin_mask(
    fz_context *ctx, fz_device *dev_, fz_rect area, int luminosity,
    fz_colorspace *cs, const float *bc, fz_color_params cp)
{
    (void)ctx; (void)luminosity; (void)cs; (void)bc; (void)cp;
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->list && dev->list->record_paints) {
        dev->depth_mask++;
        dev->mask_area = area;
    }
}
static void kozou_buried_end_mask(fz_context *ctx, fz_device *dev_, fz_function *fn)
{
    (void)ctx; (void)fn;
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->list && dev->list->record_paints) {
        if (dev->depth_mask > 0) dev->depth_mask--;
        kozou_buried_push_clip(dev, dev->mask_area);
    }
}

/* 実塗り面積/bbox が小さいパス (細い吊り紐が付いた星や月を1つのパスで描いた
 * Canva 等の飾り) を、bbox 全体ではなく「実際に塗られている部分」だけで覆いとして
 * 登録するための実形状判定。パスを 1pt 格子 (大きいときは最大512格子) の
 * グレー画素に描き、十分に塗られた厚みのある格子だけを、行ごとの横連続矩形として
 * 返す。細い線 (罫線・枠・吊り紐) は厚みが無いので落ちる。 */
#define KOZOU_LOWFILL_MAX_GRID  512
#define KOZOU_LOWFILL_MAX_RECTS 2048
/* 低塗り率パス由来の覆いの合計上限 (KOZOU_MAX_COVERS=8192 の一部)。
 * 通常の覆い(画像・矩形)の枠を食い潰さないため、残りは必ず確保する。 */
#define KOZOU_LOWFILL_MAX_COVERS_PER_PAGE 3000
#define KOZOU_LOWFILL_MAX_PER_PAGE 2000
#define KOZOU_LOWFILL_MIN_DIM   6.0f

static int kozou_lowfill_solid_rects(
    fz_context *ctx, const fz_path *path, int even_odd, fz_matrix ctm,
    fz_rect bbox, fz_rect *out, int max_out)
{
    int n = 0;
    float bw = bbox.x1 - bbox.x0, bh = bbox.y1 - bbox.y0;
    if (bw < KOZOU_LOWFILL_MIN_DIM || bh < KOZOU_LOWFILL_MIN_DIM) return 0;
    float md = bw > bh ? bw : bh;
    float sc = md > (float)KOZOU_LOWFILL_MAX_GRID ? (float)KOZOU_LOWFILL_MAX_GRID / md : 1.0f;
    int pw = (int)ceilf(bw * sc) + 1, ph = (int)ceilf(bh * sc) + 1;
    fz_pixmap *pix = NULL;
    fz_device *dd = NULL;
    unsigned char *keep = NULL;
    int *queue = NULL, *open_prev = NULL, *open_cur = NULL;
    fz_var(pix); fz_var(dd); fz_var(keep); fz_var(queue); fz_var(n);
    fz_var(open_prev); fz_var(open_cur);
    fz_try(ctx) {
        pix = fz_new_pixmap(ctx, fz_device_gray(ctx), pw, ph, NULL, 0);
        fz_clear_pixmap(ctx, pix);
        fz_matrix m = fz_concat(ctm, fz_translate(-bbox.x0, -bbox.y0));
        m = fz_concat(m, fz_scale(sc, sc));
        dd = fz_new_draw_device(ctx, fz_identity, pix);
        float white = 1.0f;
        fz_fill_path(ctx, dd, path, even_odd, m, fz_device_gray(ctx), &white, 1.0f,
                     fz_default_color_params);
        fz_close_device(ctx, dd);
        const unsigned char *sp = pix->samples;
        int stride = (int)pix->stride;
        size_t cells = (size_t)pw * (size_t)ph;
        keep  = (unsigned char *)fz_calloc(ctx, cells, 1);
        queue = (int *)fz_malloc(ctx, sizeof(int) * cells);
        #define KZ_ON(x, y) ((x) >= 0 && (x) < pw && (y) >= 0 && (y) < ph && sp[(y) * stride + (x)] >= 128)
        #define KZ_THIN(x, y) ((x) >= 0 && (x) < pw && (y) >= 0 && (y) < ph && sp[(y) * stride + (x)] >= 48)
        /* 厚みのある格子: 周囲 (半径 R 格子 ≒ 1pt) がすべて塗られている = 厚み 3pt 以上。
         * 表の罫線 (1〜2pt 幅) は厚みが足りず、ここで落ちる。 */
        int R = (int)ceilf(1.0f * sc);
        if (R < 1) R = 1;
        int qh = 0, qt = 0;
        for (int y = 0; y < ph; y++)
            for (int x = 0; x < pw; x++) {
                int all = 1;
                for (int dy = -R; dy <= R && all; dy++)
                    for (int dx = -R; dx <= R; dx++)
                        if (!KZ_ON(x + dx, y + dy)) { all = 0; break; }
                if (all) {
                    keep[(size_t)y * pw + x] = 1;
                    queue[qt++] = y * pw + x;
                }
            }
        if (qt == 0) goto lowfill_done;   /* 厚みのある部分が無い (罫線・枠だけ) → 覆いにしない */
        /* 厚みのある部分につながった細い線 (吊り紐など) も同じ塗りの一部として含める。
         * 厚い部分を持たない線パスは上で除外済みなので、罫線グリッドは影響を受けない。 */
        while (qh < qt) {
            int c = queue[qh++], cx = c % pw, cy = c / pw;
            for (int dy = -1; dy <= 1; dy++)
                for (int dx = -1; dx <= 1; dx++) {
                    int nx = cx + dx, ny = cy + dy;
                    if (!KZ_THIN(nx, ny) || keep[(size_t)ny * pw + nx]) continue;
                    keep[(size_t)ny * pw + nx] = 1;
                    queue[qt++] = ny * pw + nx;
                }
        }
        /* 行ごとの横連続矩形にし、同じ x 範囲が連続する行は縦に結合する */
        open_prev = (int *)fz_malloc(ctx, sizeof(int) * (size_t)max_out);
        open_cur  = (int *)fz_malloc(ctx, sizeof(int) * (size_t)max_out);
        int np_prev = 0;
        for (int y = 0; y < ph; y++) {
            int nc = 0;
            int x = 0;
            while (x < pw) {
                if (!keep[(size_t)y * pw + x]) { x++; continue; }
                int x0 = x;
                while (x < pw && keep[(size_t)y * pw + x]) x++;
                float rx0 = bbox.x0 + (float)x0 / sc, rx1 = bbox.x0 + (float)x / sc;
                float ry1 = bbox.y0 + (float)(y + 1) / sc;
                int idx = -1;
                for (int k = 0; k < np_prev; k++) {
                    int o = open_prev[k];
                    if (out[o].x0 == rx0 && out[o].x1 == rx1) { idx = o; break; }
                }
                if (idx >= 0) {
                    out[idx].y1 = ry1;
                } else {
                    if (n >= max_out) break;
                    out[n].x0 = rx0; out[n].x1 = rx1;
                    out[n].y0 = bbox.y0 + (float)y / sc; out[n].y1 = ry1;
                    idx = n++;
                }
                if (nc < max_out) open_cur[nc++] = idx;
            }
            int *t = open_prev; open_prev = open_cur; open_cur = t;
            np_prev = nc;
            if (n >= max_out && nc == 0) break;
        }
        lowfill_done:
        #undef KZ_ON
        #undef KZ_THIN
    }
    fz_always(ctx) {
        fz_drop_device(ctx, dd);
        fz_drop_pixmap(ctx, pix);
        fz_free(ctx, keep);
        fz_free(ctx, queue);
        fz_free(ctx, open_prev);
        fz_free(ctx, open_cur);
    }
    fz_catch(ctx) {
        return 0;
    }
    return n;
}

static void kozou_buried_fill_path(
    fz_context *ctx, fz_device *dev_,
    const fz_path *path, int even_odd, fz_matrix ctm,
    fz_colorspace *cs, const float *color, float alpha,
    fz_color_params cp)
{
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    int prec_ev = -1;
    if (dev->list && dev->list->record_paints && dev->depth_mask == 0)
        prec_ev = kozou_paint_record(dev, fz_bound_path(ctx, path, NULL, ctm));
    if (!dev->list || dev->list->cover_count >= KOZOU_MAX_COVERS) return;
    alpha = kozou_buried_eff_alpha(dev, alpha);
    if (alpha < (dev->list->accept_translucent
                     ? KOZOU_COVER_TRANSLUCENT_MIN_ALPHA : 0.5f)) return;

    fz_rect bbox = fz_bound_path(ctx, path, NULL, ctm);
    if (bbox.x0 >= bbox.x1 || bbox.y0 >= bbox.y1) return;

    /* 罫線・枠・グリッドの誤検出防止 (buried 取り違えの主因):
     * パスの実塗り面積が bbox に対して小さい場合、それは「面で覆う塗り」では
     * なく細い線なので被覆対象にしない。これを怠ると、カレンダー罫線等の
     * 広い bbox を持つ線パスが内側の可視テキストを buried と誤判定し、
     * 無害化で可視テキストを破壊してしまう。
     * (fill_ratio はクリップ前の本来のパス面積比で判定する) */
    float fill_ratio = kozou_path_fill_ratio(ctx, path, ctm, bbox);
    if (fill_ratio < KOZOU_BURIED_MIN_FILL_RATIO) {
        /* 隠し直しパッチ用の収集 (accept_translucent=1) に限り、塗り率が低くても
         * 実際に塗られた部分だけを覆いとして登録する (細い吊り紐の付いた星・月など)。
         * 埋没テキストの検出/無害化 (accept_translucent=0) の挙動は変えない。 */
        if (!(dev->list->accept_translucent || dev->list->probe_lowfill) ||
            dev->list->lowfill_raster_count >= KOZOU_LOWFILL_MAX_PER_PAGE) return;
        fz_rect cb = kozou_buried_clip_intersect(dev, bbox);
        if (kozou_buried_rect_is_empty(cb)) return;
        dev->list->lowfill_raster_count++;
        fz_rect *rects = (fz_rect *)fz_malloc(ctx, sizeof(fz_rect) * KOZOU_LOWFILL_MAX_RECTS);
        int nr = 0;
        fz_try(ctx) {
            nr = kozou_lowfill_solid_rects(ctx, path, even_odd, ctm, bbox, rects,
                                           KOZOU_LOWFILL_MAX_RECTS);
            int ev = prec_ev >= 0 ? prec_ev : dev->list->event_counter++;
            /* 枠を超えるパスは一部だけ登録せず、従来どおり覆いなしにする */
            if (dev->list->lowfill_cover_count + nr > KOZOU_LOWFILL_MAX_COVERS_PER_PAGE) nr = 0;
            for (int i = 0; i < nr && dev->list->cover_count < KOZOU_MAX_COVERS; i++) {
                fz_rect r = fz_intersect_rect(rects[i], cb);
                if (kozou_buried_rect_is_empty(r)) continue;
                KozouCoverRect *cr = &dev->list->covers[dev->list->cover_count++];
                cr->event_index = ev;
                cr->xobj_xref   = dev->xobj_stack[dev->xobj_depth].xref;
                cr->x0 = r.x0; cr->y0 = r.y0; cr->x1 = r.x1; cr->y1 = r.y1;
                dev->list->lowfill_cover_count++;
            }
            if (getenv("KOZOU_KEEPTEXT_DEBUG") && (bbox.x1 - bbox.x0) * (bbox.y1 - bbox.y0) > 3000.0f)
                fprintf(stderr, "[kozou cover-src] route=lowfill ev=%d bbox=(%.1f,%.1f)-(%.1f,%.1f) ratio=%.3f alpha=%.2f even_odd=%d rects=%d\n",
                        ev, bbox.x0, bbox.y0, bbox.x1, bbox.y1, fill_ratio, alpha, even_odd, nr);
        }
        fz_always(ctx) { fz_free(ctx, rects); }
        fz_catch(ctx) { /* 失敗しても従来どおり覆いなしとして続行 */ }
        return;
    }

    /* アクティブなクリップ矩形と交差させる。クリップの外側は実際には
     * 描画されない (見えない) ので、その部分をカバーとして扱ってしまうと
     * クリップの外にあるテキストまで誤って埋没扱いしてしまう。 */
    fz_rect clipped_bbox = kozou_buried_clip_intersect(dev, bbox);
    if (kozou_buried_rect_is_empty(clipped_bbox)) return;

    KozouCoverRect *cr = &dev->list->covers[dev->list->cover_count++];
    cr->event_index = prec_ev >= 0 ? prec_ev : dev->list->event_counter++;
    cr->xobj_xref   = dev->xobj_stack[dev->xobj_depth].xref;
    cr->x0 = clipped_bbox.x0; cr->y0 = clipped_bbox.y0;
    cr->x1 = clipped_bbox.x1; cr->y1 = clipped_bbox.y1;
    cr->solid_opaque = (alpha >= 0.99f && fill_ratio >= 0.98f) ? 1 : 0;
    if (getenv("KOZOU_KEEPTEXT_DEBUG") && (bbox.x1 - bbox.x0) * (bbox.y1 - bbox.y0) > 3000.0f)
        fprintf(stderr, "[kozou cover-src] route=normal ev=%d bbox=(%.1f,%.1f)-(%.1f,%.1f) ratio=%.3f alpha=%.2f even_odd=%d\n",
                cr->event_index, bbox.x0, bbox.y0, bbox.x1, bbox.y1, fill_ratio, alpha, even_odd);
}

static void kozou_buried_fill_image(
    fz_context *ctx, fz_device *dev_,
    fz_image *image, fz_matrix ctm, float alpha,
    fz_color_params cp)
{
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    int prec_ev = -1;
    if (dev->list && dev->list->record_paints && dev->depth_mask == 0)
        prec_ev = kozou_paint_record(dev, fz_transform_rect(fz_unit_rect, ctm));
    if (!dev->list || dev->list->cover_count >= KOZOU_MAX_COVERS) return;
    alpha = kozou_buried_eff_alpha(dev, alpha);
    if (alpha < (dev->list->accept_translucent
                     ? KOZOU_COVER_TRANSLUCENT_MIN_ALPHA : 0.5f)) return;

    fz_rect bbox = fz_transform_rect(fz_unit_rect, ctm);
    if (bbox.x0 > bbox.x1) { float t = bbox.x0; bbox.x0 = bbox.x1; bbox.x1 = t; }
    if (bbox.y0 > bbox.y1) { float t = bbox.y0; bbox.y0 = bbox.y1; bbox.y1 = t; }

    /* アクティブなクリップ矩形と交差させる。クリップの外側は実際には
     * 描画されない (見えない) ので、その部分をカバーとして扱ってしまうと
     * クリップの外にあるテキストまで誤って埋没扱いしてしまう。
     * (画像の bbox は元々巨大でも、クリップで小さな帯状にしか見えていない
     * ケースが実際にある。ベース画像とSMaskのunit square対応付けに使う
     * cr->ctm は元の ctm のまま保持する = クリップ後の bbox とは独立) */
    fz_rect clipped_bbox = kozou_buried_clip_intersect(dev, bbox);
    if (kozou_buried_rect_is_empty(clipped_bbox)) return;

    KozouCoverRect *cr = &dev->list->covers[dev->list->cover_count++];
    cr->event_index = prec_ev >= 0 ? prec_ev : dev->list->event_counter++;
    cr->xobj_xref   = dev->xobj_stack[dev->xobj_depth].xref;
    cr->x0 = clipped_bbox.x0; cr->y0 = clipped_bbox.y0;
    cr->x1 = clipped_bbox.x1; cr->y1 = clipped_bbox.y1;

    /* マスク無しで、軸に平行 (回転・斜めでない) な不透明画像は、bbox 全面を塗る。 */
    cr->solid_opaque = (alpha >= 0.99f && !(image && image->mask) &&
                        fabsf(ctm.b) < 0.01f && fabsf(ctm.c) < 0.01f) ? 1 : 0;

    /* SMask/Mask (PDFの /SMask, /Mask) を持つ画像だけ参照を保持する。
     * マスク無し画像は矩形全体が一様に不透明とみなしてよく、ピクセル
     * サンプリングの負荷をかける必要が無いため is_image=0 のままにする。 */
    if (image && image->mask) {
        cr->is_image = 1;
        cr->image    = fz_keep_image(ctx, image);
        cr->ctm      = ctm; /* unit square→デバイスの対応付けは元のctmを使う */
    }
}

static void kozou_buried_fill_text(
    fz_context *ctx, fz_device *dev_,
    const fz_text *text, fz_matrix ctm,
    fz_colorspace *cs, const float *color,
    float alpha, fz_color_params cp)
{
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (!dev->list) return;
    float ph = dev->list->page_h;

    for (fz_text_span *span = text->head; span; span = span->next) {
        for (int i = 0; i < span->len; i++) {
            if (dev->list->text_count >= KOZOU_MAX_TEXTS) return;
            fz_text_item *item = &span->items[i];

            /* item->x, item->y は PDF 座標 (Y 上向き、変換前) */
            /* CTM を適用してデバイス座標に変換 */
            fz_point pt = fz_transform_point(fz_make_point(item->x, item->y), ctm);
            /* デバイス座標は Y 下向き: y_dev = page_h - y_pdf_transformed
             * ただし ctm に Y 反転が含まれている場合はそのまま使う。
             * MuPDF の draw_device は page_h を反映した CTM を受け取るので
             * fz_transform_point の結果がすでに Y 下向きデバイス座標になっている */
            float ox = pt.x;
            float oy = pt.y;

            /* グリフのデバイス空間 bbox */
            fz_rect gr = fz_bound_glyph(ctx, span->font, item->gid, ctm);
            /* bound_glyph は CTM 込みのデバイス座標を返す
             * ただしグリフのローカル座標 (0,0) 基準なので item->x,y を加算 */
            fz_rect glyph_bbox;
            glyph_bbox.x0 = gr.x0 + ox;
            glyph_bbox.x1 = gr.x1 + ox;
            glyph_bbox.y0 = gr.y0 + oy;
            glyph_bbox.y1 = gr.y1 + oy;

            /* 正規化 */
            if (glyph_bbox.x0 > glyph_bbox.x1) {
                float t = glyph_bbox.x0; glyph_bbox.x0 = glyph_bbox.x1; glyph_bbox.x1 = t;
            }
            if (glyph_bbox.y0 > glyph_bbox.y1) {
                float t = glyph_bbox.y0; glyph_bbox.y0 = glyph_bbox.y1; glyph_bbox.y1 = t;
            }

            KozouTextEvt *te = &dev->list->texts[dev->list->text_count++];
            te->event_index = dev->list->event_counter++;
            te->ucs = item->ucs;  /* 取り違え防止用の文字識別子 */
            /* XObject 情報を記録 */
            te->xobj_xref = dev->xobj_stack[dev->xobj_depth].xref;
            {
                /* デバイス座標 → XObject 内部座標に逆変換 */
                /* internal_origin: item->x, item->y = テキストスペース座標
                 * (Tm の tx/ty を含む完全な平行移動成分)
                 * kozou_rewrite_stream_for_xobj の tm[4]/tm[5] と同じ座標系 */
                te->ix = item->x;
                te->iy = item->y;
            }
            te->ox = ox;
            te->oy = oy;
            te->x0 = glyph_bbox.x0; te->y0 = glyph_bbox.y0;
            te->x1 = glyph_bbox.x1; te->y1 = glyph_bbox.y1;

            /* 描画時点のクリップ矩形をスナップショットしておく
             * (クリップで実質的に見えなくされているテキストを、後段の
             * kozou_char_is_clipped_out で検出するため)。 */
            if (dev->clip_depth > 0) {
                te->has_clip = 1;
                te->clip = dev->clip_stack[dev->clip_depth - 1];
            } else {
                te->has_clip = 0;
            }
        }
    }
}

/* XObject 入場: スタックに push */
static void kozou_buried_begin_group(
    fz_context *ctx, fz_device *dev_,
    fz_rect bbox, fz_colorspace *cs, int isolated, int knockout,
    int blendmode, float alpha)
{
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->list && dev->list->record_paints) {
        /* 標準以外のブレンド、不透明度<1、knockout のグループの中の塗りは、層に
         * 分けて描くと (グループ全体としての合成が変わり) 見た目が変わる。 */
        int bad = (blendmode != FZ_BLEND_NORMAL || knockout || alpha < 0.999f) ? 1 : 0;
        if (dev->group_sp < (int)sizeof(dev->group_bad_stack)) {
            dev->group_bad_stack[dev->group_sp++] = (unsigned char)bad;
            dev->group_bad += bad;
        } else {
            dev->group_bad++;            /* 深すぎる入れ子は安全側 (bad 扱い) */
            dev->group_sp++;
        }
    }
    /* グループの不透明度を積に反映する (xobj の深さ上限による早期 return より前に行い、
     * end_group 側の pop と必ず対応させる)。 */
    if (dev->group_alpha_sp < (int)(sizeof(dev->group_alpha_stack) / sizeof(float))) {
        dev->group_alpha_stack[dev->group_alpha_sp++] = dev->group_alpha;
        if (alpha >= 0.0f && alpha < 1.0f) dev->group_alpha *= alpha;
    } else {
        dev->group_alpha_over++;
    }
    if (dev->xobj_depth + 1 >= KOZOU_XOBJ_MAX_DEPTH) return;
    /* 深さを増やすが xref は変わらない（通常の透明グループ）*/
    dev->xobj_depth++;
    dev->xobj_stack[dev->xobj_depth] = dev->xobj_stack[dev->xobj_depth - 1];
}

/* XObject 退場: スタックから pop */
static void kozou_buried_end_group(
    fz_context *ctx, fz_device *dev_)
{
    KozouBuriedDevice *dev = (KozouBuriedDevice *)dev_;
    if (dev->list && dev->list->record_paints && dev->group_sp > 0) {
        dev->group_sp--;
        if (dev->group_sp < (int)sizeof(dev->group_bad_stack))
            dev->group_bad -= dev->group_bad_stack[dev->group_sp];
        else
            dev->group_bad--;
    }
    if (dev->group_alpha_over > 0) {
        dev->group_alpha_over--;
    } else if (dev->group_alpha_sp > 0) {
        dev->group_alpha = dev->group_alpha_stack[--dev->group_alpha_sp];
    }
    if (dev->xobj_depth > 0) dev->xobj_depth--;
}

static fz_device *kozou_new_buried_device(fz_context *ctx, KozouBuriedList *list)
{
    KozouBuriedDevice *dev = fz_new_derived_device(ctx, KozouBuriedDevice);
    dev->base.fill_path    = kozou_buried_fill_path;
    dev->base.fill_image   = kozou_buried_fill_image;
    dev->base.fill_text    = kozou_buried_fill_text;
    /* 以下は list->record_paints のときだけ働く (従来の検出の挙動は変えない) */
    dev->base.stroke_path      = kozou_buried_stroke_path;
    dev->base.fill_shade       = kozou_buried_fill_shade;
    dev->base.fill_image_mask  = kozou_buried_fill_image_mask;
    dev->base.begin_mask       = kozou_buried_begin_mask;
    dev->base.end_mask         = kozou_buried_end_mask;
    dev->base.begin_group  = kozou_buried_begin_group;
    dev->base.end_group    = kozou_buried_end_group;
    /* クリップ矩形の追跡: fill_path/fill_image が実際に見える範囲だけを
     * カバーとして登録するために必要 (詳細は各コールバックのコメント参照)。
     * clip_text/clip_stroke_text はあえて未設定 (下記コメント参照)。 */
    dev->base.clip_path         = kozou_buried_clip_path;
    dev->base.clip_stroke_path  = kozou_buried_clip_stroke_path;
    dev->base.clip_image_mask   = kozou_buried_clip_image_mask;
    dev->base.pop_clip          = kozou_buried_pop_clip;
    /* clip_text (Tr=7) はシグネチャがバージョンにより異なるため省略。
     * Tr=7 の文字は fill_text コールバックでも記録されるため問題なし。 */
    dev->list      = list;
    dev->xobj_depth = 0;
    dev->xobj_stack[0].xref    = 0; /* トップレベル */
    dev->xobj_stack[0].ctm     = fz_identity;
    dev->xobj_stack[0].inv_ctm = fz_identity;
    dev->clip_depth      = 0;
    dev->clip_over_depth = 0;
    dev->group_alpha     = 1.0f;
    dev->group_alpha_sp  = 0;
    dev->group_alpha_over = 0;
    return (fz_device *)dev;
}

/* ================================================================== */
/* keep_text の層分割用: 非テキストの塗りを「選んで」描くフィルタデバイス */
/*                                                                     */
/* 背景ラスタを「文字の下にあるべき物 (BG_below)」と「文字の上にあるべき  */
/* 物 (覆い層 C)」に分けて作るために、非テキストの塗りを通し番号 (seq) で */
/* 選んで内側の描画デバイスへ転送する。                                  */
/*   mode 0: S に含まれない塗りだけを描く   (= BG_below。テキストも描かない) */
/*   mode 1: S に含まれる塗りだけを描く     (= 覆い層 C。透明背景に描く)  */
/* seq の数え方は kozou_paint_record (描画順記録デバイス) と同じ:          */
/*   fill_path / stroke_path / fill_shade / fill_image / fill_image_mask    */
/* を1回ずつ数え、ソフトマスクの定義中の塗りは数えない (常に転送する)。    */
/* テキストは転送しない。クリップ・グループ・マスクは常に転送する。        */
/* (begin_tile は実装しない: 記録側と同様、インタプリタがタイルを展開して   */
/*  通常の塗りとして送るので、数え方が揃う)                                */
/* ================================================================== */
typedef struct {
    fz_device            base;
    fz_device           *inner;
    const unsigned char *sbits;
    int                  nseq;
    int                  mode;
    int                  seq;
    int                  depth_mask;
    unsigned char       *clip_fwd;   /* クリップ系コンテナ毎: 1=inner へ転送済み 0=転送していない(テキストクリップ) */
    int                  clip_n, clip_cap;
    /* inner が pdf_device のとき (ベクターの覆い層) に、正しく書き出せない描画を転送した印。
     * pdf_device は、画像マスク (ステンシル) の塗りに対応せず、画像マスクのクリップ・不透明度が 1
     * でない／ブレンドモードが通常でない透明グループを、再現できない (実測で確認)。
     * 通したい塗りが、そのクリップ・グループの内側にあるときだけ、印を立てる (無関係な箇所に
     * あるだけなら問題ない)。立っていれば、ベクターの覆いを諦めて、従来のラスタの覆いにする。 */
    int                  vec_unsupported;
    int                  unsup_open;                 /* 開いている「再現できない」クリップ・グループの数 */
    fz_image            *last_clip_mask;             /* 直前の画像マスクのクリップの画像 (SMask 付き画像の組を見分ける) */
    unsigned char       *grp_unsup;                  /* グループ毎: 1=再現できないグループ */
    int                  grp_n, grp_cap;
} KozouFilterDevice;

static int kozou_fd_pass(KozouFilterDevice *f)
{
    if (f->depth_mask > 0) return 1;
    int sq = f->seq++;
    int in = (f->sbits && sq < f->nseq && f->sbits[sq]) ? 1 : 0;
    return f->mode == 0 ? !in : in;
}
/* 塗りを通すか。通すとき、再現できないクリップ・グループの内側なら、ベクター覆いの不可の印を立てる */
static int kozou_fd_pass_paint(KozouFilterDevice *f)
{
    int pass = kozou_fd_pass(f);
    if (pass && f->unsup_open > 0) f->vec_unsupported = 1;
    return pass;
}
/* fwd: bit0 = inner へ転送済み, bit1 = 再現できないクリップ (画像マスク) */
static void kozou_fd_clip_push(fz_context *ctx, KozouFilterDevice *f, int fwd)
{
    if (f->clip_n == f->clip_cap) {
        int nc = f->clip_cap ? f->clip_cap * 2 : 32;
        f->clip_fwd = (unsigned char *)fz_realloc(ctx, f->clip_fwd, (size_t)nc);
        f->clip_cap = nc;
    }
    f->clip_fwd[f->clip_n++] = (unsigned char)fwd;
    if (fwd & 2) f->unsup_open++;
}

static void kozou_fd_fill_path(fz_context *ctx, fz_device *d, const fz_path *path, int eo,
    fz_matrix ctm, fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    if (kozou_fd_pass_paint(f)) fz_fill_path(ctx, f->inner, path, eo, ctm, cs, color, alpha, cp);
}
static void kozou_fd_stroke_path(fz_context *ctx, fz_device *d, const fz_path *path,
    const fz_stroke_state *st, fz_matrix ctm, fz_colorspace *cs, const float *color,
    float alpha, fz_color_params cp)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    if (kozou_fd_pass_paint(f)) fz_stroke_path(ctx, f->inner, path, st, ctm, cs, color, alpha, cp);
}
static void kozou_fd_fill_shade(fz_context *ctx, fz_device *d, fz_shade *shade,
    fz_matrix ctm, float alpha, fz_color_params cp)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    if (kozou_fd_pass_paint(f)) fz_fill_shade(ctx, f->inner, shade, ctm, alpha, cp);
}
static void kozou_fd_fill_image(fz_context *ctx, fz_device *d, fz_image *img,
    fz_matrix ctm, float alpha, fz_color_params cp)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    /* SMask 付き画像は、MuPDF のインタプリタが「画像の SMask でクリップ + 同じ画像を塗る」の 2 命令で出す
     * (pdf-op-run.c の pdf_show_image)。pdf_device は、クリップ (画像マスク) を無視するが、塗る画像
     * 自身が持つ SMask を /SMask として書き出すので、見た目は同じになる (実測で確認)。
     * 直前のクリップが、この画像自身の SMask なら、再現できるものとして印を外す。 */
    if (f->clip_n > 0 && (f->clip_fwd[f->clip_n - 1] & 2) && img && img->mask &&
        img->mask == f->last_clip_mask) {
        f->clip_fwd[f->clip_n - 1] = (unsigned char)(f->clip_fwd[f->clip_n - 1] & ~2);
        f->unsup_open--;
        f->last_clip_mask = NULL;
    }
    if (kozou_fd_pass_paint(f)) fz_fill_image(ctx, f->inner, img, ctm, alpha, cp);
}
static void kozou_fd_fill_image_mask(fz_context *ctx, fz_device *d, fz_image *img,
    fz_matrix ctm, fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    if (kozou_fd_pass(f)) {
        f->vec_unsupported = 1; /* pdf_device は画像マスクの塗りに対応しない */
        fz_fill_image_mask(ctx, f->inner, img, ctm, cs, color, alpha, cp);
    }
}
static void kozou_fd_clip_path(fz_context *ctx, fz_device *d, const fz_path *path,
    int eo, fz_matrix ctm, fz_rect scissor)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    fz_clip_path(ctx, f->inner, path, eo, ctm, scissor);
    kozou_fd_clip_push(ctx, f, 1);
}
static void kozou_fd_clip_stroke_path(fz_context *ctx, fz_device *d, const fz_path *path,
    const fz_stroke_state *st, fz_matrix ctm, fz_rect scissor)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    fz_clip_stroke_path(ctx, f->inner, path, st, ctm, scissor);
    kozou_fd_clip_push(ctx, f, 1);
}
static void kozou_fd_clip_image_mask(fz_context *ctx, fz_device *d, fz_image *img,
    fz_matrix ctm, fz_rect scissor)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    fz_clip_image_mask(ctx, f->inner, img, ctm, scissor);
    kozou_fd_clip_push(ctx, f, 1 | 2);
    f->last_clip_mask = img;
}
/* テキストのクリップは転送しない (背景のテキスト除外描画と同じ扱い)。ただし
 * 後の pop_clip との対応を取るため、転送していない印を積む。 */
static void kozou_fd_clip_text(fz_context *ctx, fz_device *d, const fz_text *t,
    fz_matrix ctm, fz_rect scissor)
{
    (void)t; (void)ctm; (void)scissor;
    kozou_fd_clip_push(ctx, (KozouFilterDevice *)d, 0);
}
static void kozou_fd_clip_stroke_text(fz_context *ctx, fz_device *d, const fz_text *t,
    const fz_stroke_state *st, fz_matrix ctm, fz_rect scissor)
{
    (void)t; (void)st; (void)ctm; (void)scissor;
    kozou_fd_clip_push(ctx, (KozouFilterDevice *)d, 0);
}
static void kozou_fd_pop_clip(fz_context *ctx, fz_device *d)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    int fwd = 1;
    if (f->clip_n > 0) fwd = f->clip_fwd[--f->clip_n];
    if (fwd & 2) f->unsup_open--;
    if (fwd & 1) fz_pop_clip(ctx, f->inner);
}
static void kozou_fd_begin_mask(fz_context *ctx, fz_device *d, fz_rect area, int lum,
    fz_colorspace *cs, const float *bc, fz_color_params cp)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    f->depth_mask++;
    fz_begin_mask(ctx, f->inner, area, lum, cs, bc, cp);
}
static void kozou_fd_end_mask(fz_context *ctx, fz_device *d, fz_function *fn)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    if (f->depth_mask > 0) f->depth_mask--;
    fz_end_mask_tr(ctx, f->inner, fn);
    kozou_fd_clip_push(ctx, f, 1); /* マスクはクリップとして pop_clip で外れる */
}
static void kozou_fd_begin_group(fz_context *ctx, fz_device *d, fz_rect area,
    fz_colorspace *cs, int isolated, int knockout, int blendmode, float alpha)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    int unsup = (blendmode != 0 || alpha < 1.0f) ? 1 : 0;
    if (f->grp_n == f->grp_cap) {
        int nc = f->grp_cap ? f->grp_cap * 2 : 16;
        f->grp_unsup = (unsigned char *)fz_realloc(ctx, f->grp_unsup, (size_t)nc);
        f->grp_cap = nc;
    }
    f->grp_unsup[f->grp_n++] = (unsigned char)unsup;
    if (unsup) f->unsup_open++;
    fz_begin_group(ctx, f->inner, area, cs, isolated, knockout, blendmode, alpha);
}
static void kozou_fd_end_group(fz_context *ctx, fz_device *d)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    if (f->grp_n > 0 && f->grp_unsup[--f->grp_n]) f->unsup_open--;
    fz_end_group(ctx, f->inner);
}
static void kozou_fd_set_default_cs(fz_context *ctx, fz_device *d, fz_default_colorspaces *dcs)
{
    fz_set_default_colorspaces(ctx, ((KozouFilterDevice *)d)->inner, dcs);
}
static void kozou_fd_render_flags(fz_context *ctx, fz_device *d, int set, int clear)
{
    fz_render_flags(ctx, ((KozouFilterDevice *)d)->inner, set, clear);
}
static void kozou_fd_begin_layer(fz_context *ctx, fz_device *d, const char *name)
{
    fz_begin_layer(ctx, ((KozouFilterDevice *)d)->inner, name);
}
static void kozou_fd_end_layer(fz_context *ctx, fz_device *d)
{
    fz_end_layer(ctx, ((KozouFilterDevice *)d)->inner);
}
static void kozou_fd_close(fz_context *ctx, fz_device *d)
{
    fz_close_device(ctx, ((KozouFilterDevice *)d)->inner);
}
static void kozou_fd_drop(fz_context *ctx, fz_device *d)
{
    KozouFilterDevice *f = (KozouFilterDevice *)d;
    fz_drop_device(ctx, f->inner);
    fz_free(ctx, f->clip_fwd);
    fz_free(ctx, f->grp_unsup);
}

/* inner の参照は、成功時にフィルタデバイスが引き取る (失敗時は呼び出し側が解放) */
static fz_device *kozou_new_filter_device(
    fz_context *ctx, fz_device *inner, const unsigned char *sbits, int nseq, int mode)
{
    KozouFilterDevice *f = fz_new_derived_device(ctx, KozouFilterDevice);
    f->inner = inner; f->sbits = sbits; f->nseq = nseq; f->mode = mode;
    f->base.fill_path = kozou_fd_fill_path;
    f->base.stroke_path = kozou_fd_stroke_path;
    f->base.fill_shade = kozou_fd_fill_shade;
    f->base.fill_image = kozou_fd_fill_image;
    f->base.fill_image_mask = kozou_fd_fill_image_mask;
    f->base.clip_path = kozou_fd_clip_path;
    f->base.clip_stroke_path = kozou_fd_clip_stroke_path;
    f->base.clip_image_mask = kozou_fd_clip_image_mask;
    f->base.clip_text = kozou_fd_clip_text;
    f->base.clip_stroke_text = kozou_fd_clip_stroke_text;
    f->base.pop_clip = kozou_fd_pop_clip;
    f->base.begin_mask = kozou_fd_begin_mask;
    f->base.end_mask = kozou_fd_end_mask;
    f->base.begin_group = kozou_fd_begin_group;
    f->base.end_group = kozou_fd_end_group;
    f->base.set_default_colorspaces = kozou_fd_set_default_cs;
    f->base.render_flags = kozou_fd_render_flags;
    f->base.begin_layer = kozou_fd_begin_layer;
    f->base.end_layer = kozou_fd_end_layer;
    f->base.close_device = kozou_fd_close;
    f->base.drop_device = kozou_fd_drop;
    return (fz_device *)f;
}

/* 整数倍 m の高解像度画素 (big: tw*m × th*m) を、m×m ブロックの面積平均で
 * tw×th に縮小する。fz_scale_pixmap の縮小フィルタ (simple) は 2 画素ほどにわたって
 * 縁をにじませる。覆い層は元のベクター図形の上に重ねるため、にじんだ縁は
 * 帯や図形が太く見える原因になる。面積平均なら縁の被覆率が正確に保たれる。
 * 前乗算アルファ (mode 1) でも各成分の平均で正しい。 */
static fz_pixmap *kozou_box_downscale(
    fz_context *ctx, const fz_pixmap *big, int m, int tw, int th)
{
    int n = big->n;
    fz_irect bb = { 0, 0, tw, th };
    fz_pixmap *out = fz_new_pixmap_with_bbox(ctx, big->colorspace, bb, NULL, big->alpha);
    int bstride = (int)big->stride, ostride = (int)out->stride;
    int area = m * m;
    for (int y = 0; y < th; y++) {
        unsigned char *op = out->samples + (size_t)y * ostride;
        for (int x = 0; x < tw; x++) {
            for (int c = 0; c < n; c++) {
                unsigned int sum = 0;
                for (int dy = 0; dy < m; dy++) {
                    const unsigned char *bp = big->samples +
                        (size_t)(y * m + dy) * bstride + (size_t)(x * m) * n + c;
                    for (int dx = 0; dx < m; dx++) sum += bp[(size_t)dx * n];
                }
                op[(size_t)x * n + c] = (unsigned char)((sum + (unsigned)area / 2) / (unsigned)area);
            }
        }
    }
    return out;
}

/* 背景と同じ画素格子 (同じ ctm・サイズ・スーパーサンプリング) で、フィルタ付きに
 * ページを描く。mode 0: RGB 不透明・白地 / mode 1: RGBA 透明地 (前乗算アルファ)。
 * *out_seq に数えた塗りの数を返す (記録側の paint_count と一致するはず)。 */
static fz_pixmap *kozou_render_page_filtered(
    fz_context *ctx, fz_page *page, fz_rect bounds, float dpi, int supersample_max,
    const unsigned char *sbits, int nseq, int mode, int *out_seq)
{
    KozouFit fit = kozou_fit_page_for_raster(bounds, dpi);
    fz_matrix ctm = fz_scale(fit.s.x, fit.s.y);
    int tw = fit.w, th = fit.h;
    int m = kozou_compute_supersample_mult(dpi, supersample_max, (float)tw, (float)th);
    if (m < 1) m = 1;
    fz_matrix big_ctm = fz_concat(ctm, fz_scale((float)m, (float)m));
    fz_irect  big_bbox = { 0, 0, tw * m, th * m };
    int alpha = (mode == 1);
    fz_pixmap *big = NULL, *out = NULL;
    fz_device *inner = NULL, *fdev = NULL;
    fz_var(big); fz_var(out); fz_var(inner); fz_var(fdev);

    fz_try(ctx) {
        big = fz_new_pixmap_with_bbox(ctx, fz_device_rgb(ctx), big_bbox, NULL, alpha);
        if (alpha) fz_clear_pixmap(ctx, big);
        else       fz_clear_pixmap_with_value(ctx, big, 0xff);
        inner = kozou_new_page_draw_device(ctx, big_ctm, big);
        fdev  = kozou_new_filter_device(ctx, inner, sbits, nseq, mode);
        inner = NULL; /* fdev が所有 */
        fz_run_page(ctx, page, fdev, fz_identity, NULL);
        fz_close_device(ctx, fdev);
        if (out_seq) *out_seq = ((KozouFilterDevice *)fdev)->seq;
        if (m > 1 && mode == 1) {
            /* 覆い層: 縁をにじませない面積平均で縮小する (上の説明を参照)。
             * 背景 (mode 0) は従来どおり fz_scale_pixmap で、背景の見た目は変えない。 */
            out = kozou_box_downscale(ctx, big, m, tw, th);
        } else if (m > 1) {
            out = fz_scale_pixmap(ctx, big, 0.0f, 0.0f, (float)tw, (float)th, NULL);
            if (!out) fz_throw(ctx, FZ_ERROR_GENERIC, "kozou: filtered downscale failed");
        } else {
            out = fz_keep_pixmap(ctx, big);
        }
        /* 背景 (kozou_render_page_to_pixmap_fit) と同じく、ページ範囲に半端にしか
         * 入っていない右端列・下端行を内側の複製にする (背景と画素が一致する)。 */
        kozou_replicate_partial_edges(out, &fit);
    }
    fz_always(ctx) {
        fz_drop_device(ctx, fdev);
        fz_drop_device(ctx, inner);
        fz_drop_pixmap(ctx, big);
    }
    fz_catch(ctx) {
        fz_drop_pixmap(ctx, out);
        fz_rethrow(ctx);
    }
    return out;
}

/* ──────────────────────────────────────────────────────────────────
 * SMask/Mask 付き画像カバーについて、グリフと重なる領域だけを
 * ピクセル単位でサンプリングし、平均アルファがしきい値以上かを判定する
 * (buried 誤検出防止・画像版)。
 *
 * kozou_path_fill_ratio が「bboxは広いが実際の塗りは細い罫線/枠」を
 * 除外するのと同じ狙いで、こちらは「bboxは広いが SMask によって
 * ほとんど透明な装飾画像」を除外する。
 *
 * デコードや変換に失敗した場合は安全側 (=覆っているとみなす、戻り値1)
 * に倒す。判定できないケースで可視テキストを誤って隠しテキスト扱い
 * から除外してしまう方が、誤検出のまま残るより実害が小さいため。
 * ───────────────────────────────────────────────────────────────── */
static int kozou_cover_alpha_ok(
    fz_context            *ctx,
    const KozouCoverRect  *cr,
    const fz_rect         *stext_bbox,
    float                  alpha_threshold)
{
    if (!cr->is_image || !cr->image || !cr->image->mask) return 1; /* 通常カバー: 従来通り */

    /* SMask/Mask (PDFの /SMask, /Mask) は、それ自体が独立した fz_image
     * (image->mask) として保持される。ベース画像 (cr->image) を
     * fz_get_pixmap_from_image でデコードしても、必ずしもマスクが
     * 自動合成されたアルファ付きピクスマップが返るとは限らないため
     * (実装依存)、マスク画像そのものを直接デコードしてグレー値=不透明度
     * をサンプリングする方が確実。マスク画像は常にベース画像と同じ
     * unit square [0,1]x[0,1] 上にマッピングされる(解像度は別で良い)ため、
     * unit square 座標の計算はベース画像と共通でよい。 */
    fz_image *mask = cr->image->mask;

    int ok = 1; /* デコード失敗時のフォールバック = 覆っているとみなす */

    fz_try(ctx) {
        fz_matrix inv = fz_invert_matrix(cr->ctm);

        /* stext_bbox (デバイス座標) の4隅を画像の unit square 座標系
         * (0..1 x 0..1) に逆変換する。CTM が回転/せん断を含む場合に
         * 備えて4隅すべてを変換してから軸並行な外接矩形を取る。 */
        fz_point p0 = fz_transform_point(fz_make_point(stext_bbox->x0, stext_bbox->y0), inv);
        fz_point p1 = fz_transform_point(fz_make_point(stext_bbox->x1, stext_bbox->y0), inv);
        fz_point p2 = fz_transform_point(fz_make_point(stext_bbox->x0, stext_bbox->y1), inv);
        fz_point p3 = fz_transform_point(fz_make_point(stext_bbox->x1, stext_bbox->y1), inv);

        float ux0 = fz_min(fz_min(p0.x, p1.x), fz_min(p2.x, p3.x));
        float ux1 = fz_max(fz_max(p0.x, p1.x), fz_max(p2.x, p3.x));
        float uy0 = fz_min(fz_min(p0.y, p1.y), fz_min(p2.y, p3.y));
        float uy1 = fz_max(fz_max(p0.y, p1.y), fz_max(p2.y, p3.y));

        /* unit square にクランプ (グリフがカバーのbboxからはみ出ている
         * 部分は判定対象外。呼び出し元で bbox 重なりを確認済みなので
         * 通常はクランプ後も非退化のはず) */
        ux0 = fz_clamp(ux0, 0.0f, 1.0f); ux1 = fz_clamp(ux1, 0.0f, 1.0f);
        uy0 = fz_clamp(uy0, 0.0f, 1.0f); uy1 = fz_clamp(uy1, 0.0f, 1.0f);

        if (ux1 <= ux0 || uy1 <= uy0) {
            ok = 1; /* 変換不能・退化 → 安全側 */
        } else if (mask->w <= 0 || mask->h <= 0) {
            ok = 1;
        } else {
            fz_irect subarea;
            subarea.x0 = (int)floorf(ux0 * (float)mask->w);
            subarea.y0 = (int)floorf(uy0 * (float)mask->h);
            subarea.x1 = (int)ceilf (ux1 * (float)mask->w);
            subarea.y1 = (int)ceilf (uy1 * (float)mask->h);
            if (subarea.x1 <= subarea.x0) subarea.x1 = subarea.x0 + 1;
            if (subarea.y1 <= subarea.y0) subarea.y1 = subarea.y0 + 1;
            if (subarea.x1 > mask->w) subarea.x1 = mask->w;
            if (subarea.y1 > mask->h) subarea.y1 = mask->h;

            /* ネイティブ解像度でデコードさせるため、unit square → 実ピクセル
             * サイズへのスケール行列を渡す (低解像度への間引きを避ける)。 */
            fz_matrix decode_ctm = fz_scale((float)mask->w, (float)mask->h);
            int dw = 0, dh = 0;
            fz_pixmap *pm = fz_get_pixmap_from_image(
                ctx, mask, &subarea, &decode_ctm, &dw, &dh);

            if (pm) {
                fz_try(ctx) {
                    if (pm->n > 0 && pm->w > 0 && pm->h > 0) {
                        long sum = 0;
                        long count = 0;
                        int n = pm->n;
                        unsigned char *base = pm->samples;
                        /* SMask/Mask はDeviceGray(1成分)が基本で、画素値
                         * そのものが不透明度(0=透明,255=不透明)を表す。
                         * 先頭成分を用いる(pm->alphaのようなアルファ合成
                         * 済みの値に依存しない)。 */
                        for (int y = 0; y < pm->h; y++) {
                            unsigned char *row = base + (size_t)y * pm->stride;
                            for (int x = 0; x < pm->w; x++) {
                                sum += row[x * n];
                                count++;
                            }
                        }
                        if (count > 0) {
                            float avg_alpha = (float)sum / (float)count / 255.0f;
                            ok = (avg_alpha >= alpha_threshold);
                        }
                    }
                }
                fz_always(ctx) { fz_drop_pixmap(ctx, pm); }
                fz_catch(ctx) { ok = 1; }
            }
        }
    }
    fz_catch(ctx) {
        ok = 1; /* サンプリング中の例外は安全側 (=覆っているとみなす) */
    }

    return ok;
}

/* ================================================================== */
/* keep_text 用: 部分的に隠れていたテキストの「隠し直し」パッチ          */
/*                                                                     */
/* 背景: kozou_compose_image_pdf_keep_text は「非テキスト要素を1枚の   */
/* 背景画像へ焼き込み、テキストは常にその上へベクターのまま重ねる」    */
/* 設計のため、元PDFで「後から描かれたオブジェクト(不透明・半透明)に  */
/* 隠されていた」文字は、隠されていた部分も含めて前面に現れてしまう。  */
/* 完全に(80%以上)隠れていた文字は事前に除去済み                      */
/* (compress.rs: strip_fully_buried_text_for_keep_text)だが、          */
/* 一部だけ隠れていた文字は残ったままになる。                          */
/*                                                                     */
/* 対策のレイヤー構成:                                                 */
/*   [下] 背景の1枚画像 (テキスト除外)                                  */
/*   [中] テキスト (ベクターのまま。選択・検索・コピーが可能)          */
/*   [上] 隠し直しパッチ: 「一部隠れていた文字」のうち、元の見た目と   */
/*        違って見えてしまう部分だけを覆う小さな画像                    */
/*                                                                     */
/* 「覆う部分」の決め方 (形状・透明度に依存しないピクセル差分方式):     */
/*   ・描画順を記録するデバイス (kozou_detect_buried_text と同じ) で    */
/*     文字より後に描かれた塗り(不透明・半透明とも)の bbox と、文字    */
/*     bbox の共通部分を候補領域にする。                                */
/*   ・出力PDFのページ (背景+テキスト) を実際に描いて「閲覧側で       */
/*     見える合成」を得る (テキストレイヤーだけをRGBAで描き、背景      */
/*     ラスタの上に重ねる)。元ページの全描画と同じ画素格子で比較し、    */
/*     テキストが描かれるのに元の見た目と違う画素を覆う。               */
/*       - 不透明な物に隠れていた部分: 元=背景 → 背景と同じ画素で覆う  */
/*       - 半透明の物越しに薄く見えていた部分: 元=薄まった文字 →       */
/*         その薄い見え方の画素で覆う (背景+元でテキストが与えた変化)  */
/*       - 見えていた不透明なインク: 合成と元が一致 → 覆わない          */
/*         (ベクターのまま残す)                                         */
/*     出力PDFのページを描けない場合は、不透明な覆いだけを対象とする    */
/*     フォールバック (元の全描画とテキスト除外描画が同じ画素を覆う)    */
/*     に切り替える。                                                   */
/*   ・パッチは必要最小限にする: 候補領域は文字bbox∩覆いbboxだけ、      */
/*     さらに覆う画素の外接矩形に切り詰める。隣接する領域は、結合しても */
/*     面積がほとんど増えない場合に限って1つにまとめる                   */
/*     (テキスト選択などを妨げる広い前面要素を作らないため)。           */
/*   ・パッチの画素は、実際に埋め込む背景画像 (JPEG/PNG) を復号した      */
/*     ものを土台にする。配置も背景画像と同じ画素格子に合わせる。       */
/*                                                                     */
/* 失敗しても変換全体は失敗させない (呼び出し側で握りつぶして警告のみ)。*/
/* 環境変数 KOZOU_KEEPTEXT_COVER=0 で無効化できる (切り分け用)。        */
/* ================================================================== */

/* 文字bboxの面積のうち、後から描かれた覆いと重なる割合の下限。
 * これ以上重なる文字を「部分的に隠れていた文字」とみなす。 */
#define KOZOU_COVER_MIN_OVERLAP_RATIO  0.02f
/* 全描画とテキスト除外描画の画素差(各チャンネル最大)がこれを超えたら
 * 「文字のインクが見えている画素」とみなす。同一描画系の差分なので
 * インクの無い画素は完全に一致する(0)。低コントラスト文字も拾えるよう
 * 小さく取る。 */
#ifndef KOZOU_COVER_INK_DIFF_THRESHOLD
#define KOZOU_COVER_INK_DIFF_THRESHOLD 3
#endif
/* 見えているインクの周囲この画素数までは、パッチで覆わない(既定 0)。
 * 差分の閾値が小さい(=インクの縁の淡いAA画素まで「見えている」側に
 * 入る)ため余白は不要で、余白を取ると、隠れていた文字の縁が
 * 「見えているインク」の周囲に1画素幅で残ってしまう (検証で、
 * 0 のほうが 1・2 より元のレンダリングとの差が小さかった)。 */
#ifndef KOZOU_COVER_INK_DILATE_PX
#define KOZOU_COVER_INK_DILATE_PX      0
#endif
/* (通常モード) 閲覧側で見える合成 (テキストレイヤー+背景) と、元の見た目との
 * 差 (各チャンネル最大) がこれを超える「テキストが描かれる画素」を覆う。
 * 同一のグリフを同じ画素格子で描き比べるので、一致する画素の差はほぼ0。 */
#ifndef KOZOU_COVER_DEVIATION_THRESHOLD
#define KOZOU_COVER_DEVIATION_THRESHOLD 6
#endif
/* (通常モード) 乖離した画素の周囲この画素数までを覆う。閲覧側がベクターの
 * テキストを高倍率で描くと、ラスタで得た文字の輪郭より少し外側まで
 * 文字が広がるため、その縁の取りこぼしを防ぐ。 */
#ifndef KOZOU_COVER_MASK_DILATE_PX
#define KOZOU_COVER_MASK_DILATE_PX      1
#endif
/* 上記の拡張幅は、文字の大きさ(em)に比例して広げる: フォントを埋め込んでいない
 * 文字は閲覧側が別の代用フォントで描くため、MuPDF が解決した字形との
 * 食い違いは、文字が大きいほど、また行が長いほど大きくなる。実測 (44pt の
 * Helvetica-Bold "HIDDEN half") で、MuPDF との最大のずれは pdf.js が約1.6pt
 * (em の3.7%)、pdfium が約0.4pt、poppler が約0.1pt。em の4% を目安に、
 * 拡張幅 (画素) = ceil(em[pt] * 画素/pt * 比率) とし、下限は上の値、上限は下の値。
 * 領域の余白 (KOZOU_COVER_REGION_PAD_PX) にも同じ幅を使う。 */
#ifndef KOZOU_COVER_DILATE_EM_RATIO
#define KOZOU_COVER_DILATE_EM_RATIO     0.04f
#endif
#ifndef KOZOU_COVER_MASK_DILATE_MAX_PX
#define KOZOU_COVER_MASK_DILATE_MAX_PX  8
#endif
/* 閲覧側の字形が MuPDF の解決結果と食い違い得るフォントか。
 * ft_substitute: MuPDF が代用フォントで解決した非埋め込みフォント (Arial 等)。
 * fz_lookup_base14_font: Base14 の名前 (Helvetica 等) で、非埋め込みなら
 * 内蔵の URW/Nimbus で解決される (このフラグは立たない)。埋め込みのサブセット
 * フォント ("ABCDEF+..." の名前) は該当しない。Type3 は字形がファイル内にある。 */
static int kozou_cover_font_may_differ(fz_context *ctx, fz_font *font)
{
    if (!font) return 0;
    if (fz_font_t3_procs(ctx, font)) return 0;
    if (fz_font_flags(font)->ft_substitute) return 1;
    const char *name = fz_font_name(ctx, font);
    int len = 0;
    if (name && fz_lookup_base14_font(ctx, name, &len)) return 1;
    return 0;
}

static int kozou_cover_dilate_px(float em_pt, float scale)
{
    int d = (int)ceilf(em_pt * scale * KOZOU_COVER_DILATE_EM_RATIO);
    if (d < KOZOU_COVER_MASK_DILATE_PX) d = KOZOU_COVER_MASK_DILATE_PX;
    if (d > KOZOU_COVER_MASK_DILATE_MAX_PX) d = KOZOU_COVER_MASK_DILATE_MAX_PX;
    return d;
}
/* 候補領域を文字bbox∩覆いbboxの周囲に広げる画素数 (AA縁の取りこぼし防止) */
#ifndef KOZOU_COVER_REGION_PAD_PX
#define KOZOU_COVER_REGION_PAD_PX 1
#endif
/* 隣接する領域を結合してよい面積比の上限 (結合後面積 / 元の面積合計)。 */
#define KOZOU_COVER_MERGE_AREA_RATIO   1.25
/* 1ページで扱う領域数の上限 (超過分は無視。オブジェクト数の暴走防止) */
#define KOZOU_COVER_MAX_REGIONS        4096
/* 全対全の結合パスを行う領域数の上限 (O(n^2) のため) */
#define KOZOU_COVER_MERGE_ALL_LIMIT    2048

typedef struct {
    fz_irect r;
    float    em;       /* この領域の、閲覧側で字形が食い違い得る文字の最大フォントサイズ (pt)。0=なし */
    int      min_ev;   /* この領域の隠れた文字の、最も若い描画順 (event_index) */
    int      max_ev;   /* この領域の隠れた文字の、最も遅い描画順 (event_index)。
                         * 「このpaintは本当にこの領域を覆っているか」の判定は、
                         * min_ev ではなく必ずこちら(max_ev)を基準にすること。
                         * 領域が複数行(複数の元文字)をまとめたものである場合、
                         * min_ev は先頭行の文字の描画順にしかならず、それより後・
                         * 領域内の後続行の文字よりは前に描かれた「後続行自身の
                         * 背景(帯など)」を、min_ev基準では誤って「覆い」と
                         * 判定してしまう(実例: mk_05.py のように、行ごとに
                         * 帯→その行の文字を交互に描くページで、1つの覆い矩形が
                         * 複数行にまたがって検出領域が結合された場合)。
                         * max_ev基準なら、領域内の全文字より後に描かれたpaintだけが
                         * 「覆い」と判定されるため、この誤判定を避けられる。 */
    int      elig;     /* 1=層分割 (背景の下層 + ベクター文字 + 覆い層) で再現する / 0=マスク付きパッチ */
} KozouCoverRegion;

typedef struct {
    KozouCoverRegion *v;
    int               n, cap;
    /* 層分割: 覆い層に回す塗りの通し番号の集合 (seq 添字のビット列)。層分割する領域が
     * 無ければ NULL。malloc で確保 (呼び出し側が free)。 */
    unsigned char    *sbits;
    int               nseq;
    /* sbits で選んだ塗り自体の外接矩形 (画素座標) を、近接するもの同士1つに
     * まとめたクラスタ。背景の穴・覆い層は、検出領域 (v[].r) ではなくこちらを
     * 単位にする。詳細は kozou_build_paint_clusters のコメント参照。
     * 層分割する領域が無ければ NULL/0。malloc で確保 (呼び出し側が free)。 */
    fz_irect         *paint_clusters;
    int               n_paint_clusters;
    /* sbits で選んだ塗りごとの外接矩形 (画素座標。添字 = seq。選ばれていない塗りは空)。
     * 覆いの下が平坦なクラスタを、覆いの図形全体へ広げるのに使う。malloc で確保 (呼び出し側が free)。 */
    fz_irect         *paint_rect;
} KozouCoverRegionList;

static double kozou_irect_area(fz_irect r)
{
    if (r.x1 <= r.x0 || r.y1 <= r.y0) return 0.0;
    return (double)(r.x1 - r.x0) * (double)(r.y1 - r.y0);
}

/* a と b が接している/重なっていて、結合しても面積がほとんど増えない
 * 場合だけ結合結果を *out に返して 1 を返す。 */
static int kozou_cover_try_merge(fz_irect a, fz_irect b, fz_irect *out)
{
    if (a.x0 > b.x1 || b.x0 > a.x1 || a.y0 > b.y1 || b.y0 > a.y1) return 0;
    fz_irect u;
    u.x0 = a.x0 < b.x0 ? a.x0 : b.x0;
    u.y0 = a.y0 < b.y0 ? a.y0 : b.y0;
    u.x1 = a.x1 > b.x1 ? a.x1 : b.x1;
    u.y1 = a.y1 > b.y1 ? a.y1 : b.y1;
    if (kozou_irect_area(u) >
        KOZOU_COVER_MERGE_AREA_RATIO * (kozou_irect_area(a) + kozou_irect_area(b)))
        return 0;
    *out = u;
    return 1;
}

/* 直近の数件とだけ結合を試み(同じ行で連続する文字は stext 上でも
 * 連続して現れる)、結合できなければ末尾に追加する。 */
static void kozou_cover_region_add(KozouCoverRegionList *L, fz_irect r, float em, int min_ev)
{
    int start = L->n > 8 ? L->n - 8 : 0;
    for (int k = L->n - 1; k >= start; k--) {
        fz_irect m;
        if (kozou_cover_try_merge(L->v[k].r, r, &m)) {
            L->v[k].r = m;
            if (em > L->v[k].em) L->v[k].em = em;
            if (min_ev < L->v[k].min_ev) L->v[k].min_ev = min_ev;
            if (min_ev > L->v[k].max_ev) L->v[k].max_ev = min_ev;
            return;
        }
    }
    if (L->n >= KOZOU_COVER_MAX_REGIONS) return;
    if (L->n == L->cap) {
        int nc = L->cap ? L->cap * 2 : 64;
        KozouCoverRegion *nv = (KozouCoverRegion *)realloc(L->v, sizeof(KozouCoverRegion) * (size_t)nc);
        if (!nv) return;
        L->v = nv;
        L->cap = nc;
    }
    L->v[L->n].r      = r;
    L->v[L->n].em     = em;
    L->v[L->n].min_ev = min_ev;
    L->v[L->n].max_ev = min_ev;
    L->v[L->n].elig   = 0;
    L->n++;
}

static void kozou_cover_regions_merge_all(KozouCoverRegionList *L)
{
    if (L->n > KOZOU_COVER_MERGE_ALL_LIMIT) return;
    for (int pass = 0; pass < 8; pass++) {
        int changed = 0;
        for (int i = 0; i < L->n; i++) {
            for (int j = i + 1; j < L->n; j++) {
                fz_irect m;
                if (kozou_cover_try_merge(L->v[i].r, L->v[j].r, &m)) {
                    L->v[i].r = m;
                    if (L->v[j].em > L->v[i].em) L->v[i].em = L->v[j].em;
                    if (L->v[j].min_ev < L->v[i].min_ev) L->v[i].min_ev = L->v[j].min_ev;
                    if (L->v[j].max_ev > L->v[i].max_ev) L->v[i].max_ev = L->v[j].max_ev;
                    L->v[j] = L->v[L->n - 1];
                    L->n--;
                    j--;
                    changed = 1;
                }
            }
        }
        if (!changed) break;
    }
}

/* テキストイベントの空間ハッシュ (kozou_detect_buried_text の
 * 「全イベントを線形走査して最近傍を探す」処理と同じ照合結果を、
 * 大量文字のページでも O(n^2) にならないよう近傍セルだけで求める)。 */
#define KOZOU_TEXT_GRID_CELL     4.0f   /* 照合半径 4pt と同じ */
#define KOZOU_TEXT_GRID_BUCKETS  16384

static unsigned int kozou_text_grid_slot(int cx, int cy)
{
    unsigned int h = ((unsigned int)cx * 73856093u) ^ ((unsigned int)cy * 19349663u);
    return h % (unsigned int)KOZOU_TEXT_GRID_BUCKETS;
}

/* kozou_detect_buried_text と同じ規則: 同じ Unicode のイベントの中から
 * 最近傍(4pt以内)を優先し、無ければ座標最近傍(4pt以内)。 */
static KozouTextEvt *kozou_text_grid_match(
    KozouBuriedList *list, const int *head, const int *next,
    fz_point o, int ucs)
{
    KozouTextEvt *matched = NULL, *matched_ucs = NULL;
    float best = 4.0f * 4.0f, best_ucs = 4.0f * 4.0f;
    int cx0 = (int)floorf(o.x / KOZOU_TEXT_GRID_CELL);
    int cy0 = (int)floorf(o.y / KOZOU_TEXT_GRID_CELL);
    for (int dy = -1; dy <= 1; dy++) {
        for (int dx = -1; dx <= 1; dx++) {
            for (int k = head[kozou_text_grid_slot(cx0 + dx, cy0 + dy)];
                 k >= 0; k = next[k]) {
                KozouTextEvt *te = &list->texts[k];
                float ex = te->ox - o.x;
                float ey = te->oy - o.y;
                float d2 = ex * ex + ey * ey;
                if (d2 < best) { best = d2; matched = te; }
                if (te->ucs == ucs && d2 < best_ucs) { best_ucs = d2; matched_ucs = te; }
            }
        }
    }
    return matched_ucs ? matched_ucs : matched;
}

/* ------------------------------------------------------------------ */
/* 層分割 (背景の下層 + ベクター文字 + 覆い層) が使える領域かの判定           */
/*                                                                     */
/* 領域 R (隠れていた文字の近く) について、文字より後に描かれた非テキストの  */
/* 塗りで R に重なるもの S_R を、覆い層に回す。背景の下層 (BG_below) は S を  */
/* 除いて描く。これが元と同じ見た目になるのは、次を満たすとき:              */
/*   (1) S_R の塗りが標準の合成 (ブレンド標準・不透明度1のグループ、      */
/*       knockout でない中) で描かれている                                  */
/*   (2) S_R の塗りより後に、R に重なるテキストが描かれていない            */
/*       (あれば、そのテキストは覆いの上に来るべきで、単純な3層では表せない) */
/*   (3) 他の領域の S が、この領域の隠れた文字より前に描かれた塗りを含まない */
/*       (全領域で1組の S を共有するため、矛盾があれば領域を外す)            */
/*   (4) 層分割する領域同士、および層分割しない領域 (パッチ) と重ならない     */
/* 満たさない領域は、従来のマスク付きパッチにする。                          */
/*                                                                     */
/* (2) と (3) は、次のように緩めてある (lopdf・hayro は、覆いを元の描画順のまま  */
/* 文字層に残すので、これらの制約が無い):                                   */
/*   - (3) の逆転 (覆いに回す p の後に描かれて p と重なる塗り q) は、q も覆い   */
/*     に加える (閉包。kozou_layer_close_s)。q が標準でない合成のときだけ、     */
/*     領域を層分割しない。                                                 */
/*   - (2) の文字との衝突は、外接矩形ではなく、覆い層の実際の不透明度で判定する */
/*     (kozou_layer_pixel_check)。半透明の画像 (キラキラ) は外接矩形が大きく、 */
/*     ほとんどが透明なので、矩形だけでは近くの文字を過剰に衝突と見なす。       */
/* ------------------------------------------------------------------ */
static int kozou_frect_overlap(float ax0, float ay0, float ax1, float ay1,
                               float bx0, float by0, float bx1, float by1)
{
    return ax0 < bx1 && bx0 < ax1 && ay0 < by1 && by0 < ay1;
}

/* R と重なる文字のうち、描画順が min_ev より後のものがあるか */
static int kozou_layer_has_text_after(
    KozouBuriedList *L, fz_stext_page *stext, const int *g_head, const int *g_next,
    float rx0, float ry0, float rx1, float ry1, int min_ev)
{
    for (fz_stext_block *block = stext->first_block; block; block = block->next) {
        if (block->type != FZ_STEXT_BLOCK_TEXT) continue;
        for (fz_stext_line *line = block->u.t.first_line; line; line = line->next) {
            for (fz_stext_char *ch = line->first_char; ch; ch = ch->next) {
                int cp = ch->c;
                if (cp == 0x20 || cp == 0x0A || kozou_is_whitespace_codepoint(cp)) continue;
                fz_quad q = ch->quad;
                float cx0 = q.ul.x < q.ll.x ? q.ul.x : q.ll.x;
                float cy0 = q.ul.y < q.ur.y ? q.ul.y : q.ur.y;
                float cx1 = q.ur.x > q.lr.x ? q.ur.x : q.lr.x;
                float cy1 = q.ll.y > q.lr.y ? q.ll.y : q.lr.y;
                if (!kozou_frect_overlap(cx0, cy0, cx1, cy1, rx0, ry0, rx1, ry1)) continue;
                const KozouTextEvt *te = kozou_text_grid_match(L, g_head, g_next, ch->origin, ch->c);
                if (te && te->event_index > min_ev) return 1;
            }
        }
    }
    return 0;
}

static int kozou_keeptext_vector_cover_enabled(void); /* 定義は後方 (ベクターの覆い層) */

/* 領域の矩形 (デバイス座標 pt) */
static void kozou_layer_region_rect(const KozouCoverRegion *g, KozouScale scale,
                                    float *rx0, float *ry0, float *rx1, float *ry1)
{
    *rx0 = g->r.x0 / scale.x; *ry0 = g->r.y0 / scale.y;
    *rx1 = g->r.x1 / scale.x; *ry1 = g->r.y1 / scale.y;
}

/* 領域 g の文字より後に描かれ、領域に重なる塗り (覆い層に回す塗りの種) を sb に加える */
static void kozou_layer_seed(const KozouBuriedList *L, const KozouCoverRegion *g,
                             KozouScale scale, int np, unsigned char *sb)
{
    float rx0, ry0, rx1, ry1;
    kozou_layer_region_rect(g, scale, &rx0, &ry0, &rx1, &ry1);
    for (int k = 0; k < np; k++) {
        const KozouPaintRec *p = &L->paints[k];
        if (p->ev > g->max_ev &&
            kozou_frect_overlap(p->x0, p->y0, p->x1, p->y1, rx0, ry0, rx1, ry1))
            sb[k] = 1;
    }
}

/* 覆い層に回す塗り S の閉包。S の塗り p より後に描かれて p と重なる塗り q は、背景 (文字の下) に
 * 残すと、合成したときに p の下になり描画順が逆転する (例: 赤い円の上に描かれた円形写真が、円の
 * 下に回り、赤い円盤だけが前面に出る)。そこで q も S に加える (q から先も、推移的に)。
 * 従来は、q が S に無ければ、その領域を層分割しなかった。lopdf・hayro の実装は、覆いを元の描画順のまま
 * 文字層に残すので、この逆転は起きない。
 * q が再現できない合成 (bad) の塗りのとき、または S が大きくなりすぎたときは、阻まれたとして 1 を返す
 * (その領域は層分割しない)。 */
#define KOZOU_LAYER_S_MAX 4096
static int kozou_layer_close_s(const KozouBuriedList *L, unsigned char *sb, int np, int grow)
{
    int count = 0, blocked = 0;
    long work = 0; /* 比較の回数の上限 (病的なページで時間がかからないように) */
    for (int k = 0; k < np; k++) if (sb[k]) count++;
    for (int pass = 0; pass < 64; pass++) {
        int changed = 0;
        for (int k = 0; k < np; k++) {
            if (!sb[k]) continue;
            const KozouPaintRec *p = &L->paints[k];
            work += np - k;
            if (work > 50000000L) return 1;
            for (int j = k + 1; j < np; j++) {
                if (sb[j]) continue;
                const KozouPaintRec *q = &L->paints[j];
                if (q->ev <= p->ev) continue;
                if (!kozou_frect_overlap(p->x0, p->y0, p->x1, p->y1, q->x0, q->y0, q->x1, q->y1))
                    continue;
                /* grow = 0 (従来の判定): q が S に無ければ、描画順が逆転するので阻まれたことにする */
                if (!grow || q->bad || count >= KOZOU_LAYER_S_MAX) { blocked = 1; continue; }
                sb[j] = 1; count++; changed = 1;
            }
        }
        if (!changed) break;
    }
    return blocked;
}

/* 領域の組 (elig) から、全領域で共有する S (sb) を決める。次を満たさない領域は外す:
 *   - 領域の S (閉包) が、再現できない合成の塗りに阻まれていない
 *   - S に、領域の文字より前に描かれた塗りで、領域に重なるものが含まれない
 *     (全領域で 1 組の S を共有するため、矛盾があれば領域を外す)
 *   - 他の領域と重ならない
 * 外した領域があれば、安定するまで繰り返す。最後に、残った領域の S を sb に作る。
 * 領域ごとの S (閉包) の最小の描画順 (mins) と外接矩形 (u: x0,y0,x1,y1 の順) を返す。 */
static void kozou_layer_resolve(const KozouBuriedList *L, KozouCoverRegionList *out,
                                KozouScale scale, int np, unsigned char *sb,
                                int *mins, float *u, int grow)
{
    int n = out->n;
    unsigned char *tmp = (unsigned char *)malloc((size_t)np);
    if (!tmp) {
        for (int i = 0; i < n; i++) out->v[i].elig = 0;
        memset(sb, 0, (size_t)np);
        return;
    }
    for (int iter = 0; iter < 64; iter++) {
        int changed = 0;
        /* 領域ごとの S (閉包)。阻まれる領域は外す。範囲と最小の描画順も控える */
        for (int i = 0; i < n; i++) {
            if (!out->v[i].elig) continue;
            memset(tmp, 0, (size_t)np);
            kozou_layer_seed(L, &out->v[i], scale, np, tmp);
            if (kozou_layer_close_s(L, tmp, np, grow)) { out->v[i].elig = 0; changed = 1; continue; }
            int ms = 0x7fffffff;
            float x0 = 1e30f, y0 = 1e30f, x1 = -1e30f, y1 = -1e30f;
            for (int k = 0; k < np; k++) {
                if (!tmp[k]) continue;
                const KozouPaintRec *p = &L->paints[k];
                if (p->ev < ms) ms = p->ev;
                if (p->x0 < x0) x0 = p->x0;
                if (p->y0 < y0) y0 = p->y0;
                if (p->x1 > x1) x1 = p->x1;
                if (p->y1 > y1) y1 = p->y1;
            }
            mins[i] = ms;
            u[i * 4 + 0] = x0; u[i * 4 + 1] = y0; u[i * 4 + 2] = x1; u[i * 4 + 3] = y1;
        }
        /* 全領域で共有する S */
        memset(sb, 0, (size_t)np);
        for (int i = 0; i < n; i++)
            if (out->v[i].elig) kozou_layer_seed(L, &out->v[i], scale, np, sb);
        kozou_layer_close_s(L, sb, np, grow);
        /* S に、領域の文字より前に描かれた塗りで、領域に重なるものがあれば、その領域を外す */
        for (int i = 0; i < n; i++) {
            if (!out->v[i].elig) continue;
            float rx0, ry0, rx1, ry1;
            kozou_layer_region_rect(&out->v[i], scale, &rx0, &ry0, &rx1, &ry1);
            for (int k = 0; k < np; k++) {
                const KozouPaintRec *p = &L->paints[k];
                if (sb[k] && p->ev <= out->v[i].max_ev &&
                    kozou_frect_overlap(p->x0, p->y0, p->x1, p->y1, rx0, ry0, rx1, ry1)) {
                    out->v[i].elig = 0; changed = 1; break;
                }
            }
        }
        /* 領域同士の重なり: 層分割する領域は、他の領域と重ならないようにする */
        for (int i = 0; i < n; i++) {
            if (!out->v[i].elig) continue;
            for (int j = 0; j < n; j++) {
                if (j == i) continue;
                const fz_irect *a = &out->v[i].r, *b = &out->v[j].r;
                if (a->x0 < b->x1 && b->x0 < a->x1 && a->y0 < b->y1 && b->y0 < a->y1) {
                    out->v[i].elig = 0; changed = 1; break;
                }
            }
        }
        if (!changed) break;
    }
    /* 最後の組での S */
    memset(sb, 0, (size_t)np);
    for (int i = 0; i < n; i++)
        if (out->v[i].elig) kozou_layer_seed(L, &out->v[i], scale, np, sb);
    kozou_layer_close_s(L, sb, np, grow);
    free(tmp);
}

/* 層分割が本当に必要かの、覆い層の不透明な画素の割合の下限 (文字の矩形に対する 1 / この値)。
 * 細い線・星・小さな飾りのような、ベクターの覆いは、文字の矩形に対する画素の割合が小さい (表紙の、
 * 星を吊るす線と星は、約 5.5 %)。割合が小さいことを理由に層分割しないと、覆いが背景の画素 (ラスタ) に
 * 焼かれたままになり、拡大するとにじむ。そこで、既定は 64 (約 1.6 %)。外接矩形の角が触れるだけ・
 * 透明な部分がかかるだけのもの (画素が 4 未満) は、これまでどおり外す。
 * 環境変数 KOZOU_KEEPTEXT_LAYER_MIN_DEN で変更できる (16 で、従来の 1/16)。 */
#define KOZOU_LAYER_MIN_COVER_DEN_DEFAULT 64
static long kozou_layer_min_cover_den(void)
{
    const char *e = getenv("KOZOU_KEEPTEXT_LAYER_MIN_DEN");
    if (e && e[0]) {
        long v = strtol(e, NULL, 10);
        if (v >= 1 && v <= 100000) return v;
    }
    return KOZOU_LAYER_MIN_COVER_DEN_DEFAULT;
}

/* 覆い層 S の実際の透明度で、S の塗りより後に描かれる文字との衝突を判定する。
 * 外接矩形だけで判定すると、半透明の画像 (キラキラなど) は、外接矩形が大きく、ほとんどが透明なので、
 * 近くの文字を過剰に「覆いの下になる」と見なして、層分割できなかった。ここでは、文字の矩形のうち、
 * 覆い層の不透明度が十分ある画素が、ある程度 (4 画素かつ矩形の 1/16 以上) あるときだけ、衝突とする。
 * 衝突する領域は外す。外した領域の数を返す。 */
static int kozou_layer_pixel_check(
    fz_context *ctx, fz_page *page, int W, int H, KozouScale scale,
    const KozouBuriedList *L, KozouCoverRegionList *out, const unsigned char *sb, int np,
    const unsigned char *defer, const int *mins, const float *u)
{
    int n = out->n, dropped = 0;
    if ((double)W * (double)H > 64e6) { /* 大きすぎて判定できない: 保守的に外す */
        for (int i = 0; i < n; i++)
            if (out->v[i].elig && defer[i]) { out->v[i].elig = 0; dropped++; }
        return dropped;
    }
    fz_pixmap *pix = NULL;
    fz_device *inner = NULL, *fdev = NULL;
    fz_var(pix); fz_var(inner); fz_var(fdev);
    fz_try(ctx) {
        pix = fz_new_pixmap_with_bbox(ctx, fz_device_rgb(ctx), fz_make_irect(0, 0, W, H), NULL, 1);
        fz_clear_pixmap(ctx, pix);
        inner = kozou_new_page_draw_device(ctx, fz_scale(scale.x, scale.y), pix);
        fdev  = kozou_new_filter_device(ctx, inner, sb, np, 1);
        inner = NULL; /* fdev が所有 */
        fz_run_page(ctx, page, fdev, fz_identity, NULL);
        fz_close_device(ctx, fdev);
        const unsigned char *a = fz_pixmap_samples(ctx, pix);
        int stride = fz_pixmap_stride(ctx, pix);
        int comp = fz_pixmap_components(ctx, pix); /* RGBA: alpha は最後 */
        for (int i = 0; i < n; i++) {
            if (!out->v[i].elig || !defer[i]) continue;
            int conflict = 0;
            for (int t = 0; t < L->text_count && !conflict; t++) {
                const KozouTextEvt *te = &L->texts[t];
                if (te->event_index <= mins[i]) continue;
                if (!kozou_frect_overlap(te->x0, te->y0, te->x1, te->y1,
                                         u[i * 4], u[i * 4 + 1], u[i * 4 + 2], u[i * 4 + 3]))
                    continue;
                int px0 = (int)floorf(te->x0 * scale.x), py0 = (int)floorf(te->y0 * scale.y);
                int px1 = (int)ceilf(te->x1 * scale.x),  py1 = (int)ceilf(te->y1 * scale.y);
                if (px0 < 0) px0 = 0;
                if (py0 < 0) py0 = 0;
                if (px1 > W) px1 = W;
                if (py1 > H) py1 = H;
                if (px1 <= px0 || py1 <= py0) continue;
                long area = (long)(px1 - px0) * (long)(py1 - py0), cnt = 0;
                for (int y = py0; y < py1; y++) {
                    const unsigned char *row = a + (size_t)y * (size_t)stride;
                    for (int x = px0; x < px1; x++)
                        if (row[(size_t)x * (size_t)comp + (size_t)(comp - 1)] >= 40) cnt++;
                }
                if (cnt >= 4 && cnt * 16 >= area) conflict = 1;
            }
            if (conflict) {
                if (getenv("KOZOU_KEEPTEXT_DEBUG"))
                    fprintf(stderr, "  region %d: layer dropped (text drawn after the cover overlaps it)\n", i);
                out->v[i].elig = 0; dropped++;
                continue;
            }
            /* 層分割が本当に必要か: 領域 (文字の矩形) に、覆い層の不透明な画素が実際に重なること。
             * 外接矩形だけが重なる (別の部品の角が、文字の矩形の端に触れる、半透明の画像の透明な部分が
             * かかるだけ) ときは、層分割しない。覆い (吹き出しの枠、顔の上のキラキラなど) は、背景の画像に
             * 焼き込まれたままになる。わずかな重なりは、隠し直しパッチ (文字を焼き込まない) が受け持つ。
             * 割合の下限は kozou_layer_min_cover_den() (細い線・星の覆いを、ラスタに焼かないため、小さめ)。 */
            {
                const fz_irect *rr = &out->v[i].r;
                int px0 = rr->x0 < 0 ? 0 : rr->x0, py0 = rr->y0 < 0 ? 0 : rr->y0;
                int px1 = rr->x1 > W ? W : rr->x1, py1 = rr->y1 > H ? H : rr->y1;
                long area = (px1 > px0 && py1 > py0) ? (long)(px1 - px0) * (long)(py1 - py0) : 0, cnt = 0;
                for (int y = py0; y < py1; y++) {
                    const unsigned char *row = a + (size_t)y * (size_t)stride;
                    for (int x = px0; x < px1; x++)
                        if (row[(size_t)x * (size_t)comp + (size_t)(comp - 1)] >= 40) cnt++;
                }
                if (!(cnt >= 4 && cnt * kozou_layer_min_cover_den() >= area)) {
                    if (getenv("KOZOU_KEEPTEXT_DEBUG"))
                        fprintf(stderr, "  region %d: layer not needed (cover pixels %ld of %ld in the text rect)\n",
                                i, cnt, area);
                    out->v[i].elig = 0; dropped++;
                }
            }
        }
    }
    fz_always(ctx) {
        fz_drop_device(ctx, fdev);
        fz_drop_device(ctx, inner);
        fz_drop_pixmap(ctx, pix);
    }
    fz_catch(ctx) {
        fz_warn(ctx, "keep_text: layer pixel check failed (%s)", fz_caught_message(ctx));
        for (int i = 0; i < n; i++)
            if (out->v[i].elig && defer[i]) { out->v[i].elig = 0; dropped++; }
    }
    return dropped;
}

static void kozou_layer_eligibility(
    fz_context *ctx, fz_page *page, int pix_w, int pix_h,
    KozouBuriedList *L, fz_stext_page *stext, const int *g_head, const int *g_next,
    KozouCoverRegionList *out, KozouScale scale)
{
    int n = out->n, np = L->paint_count;
    if (n <= 0 || np <= 0 || L->paint_overflow || !L->paints) return;
    unsigned char *sb = (unsigned char *)calloc((size_t)np, 1);
    int *mins = (int *)calloc((size_t)n, sizeof(int));
    float *u = (float *)calloc((size_t)n * 4, sizeof(float));
    unsigned char *defer = (unsigned char *)calloc((size_t)n, 1);
    if (!sb || !mins || !u || !defer) { free(sb); free(mins); free(u); free(defer); return; }

    /* (1) 領域ごとの判定: 領域の文字より後に描かれ、領域に重なる塗りがあること。
     * その塗りが、再現できない合成 (bad) でないこと */
    for (int i = 0; i < n; i++) {
        KozouCoverRegion *g = &out->v[i];
        float rx0, ry0, rx1, ry1;
        kozou_layer_region_rect(g, scale, &rx0, &ry0, &rx1, &ry1);
        int cnt = 0, bad = 0;
        for (int k = 0; k < np; k++) {
            const KozouPaintRec *p = &L->paints[k];
            /* g->min_ev ではなく g->max_ev: 領域が複数行をまとめたものである
             * 場合、「本当にこの領域の(全)文字を覆っているpaint」かどうかは、
             * 領域内で最も遅く描かれた文字より後かどうかで判定する必要がある。
             * min_ev基準だと、先頭行より後・後続行より前に描かれた「後続行
             * 自身の背景」を誤って覆いだと判定してしまう。 */
            if (p->ev <= g->max_ev) continue;
            if (!kozou_frect_overlap(p->x0, p->y0, p->x1, p->y1, rx0, ry0, rx1, ry1)) continue;
            cnt++;
            if (p->bad) bad = 1;
        }
        if (cnt == 0 || bad) continue;
        g->elig = 1;
    }

    /* (2)(3)(4) S と領域の組を決める。
     * relaxed (ベクターの覆い層のとき): S は閉包 (後から描かれて重なる塗りも覆いに加える)、
     *   文字との衝突は、覆い層の実際の不透明度で判定する。衝突する領域を外したら、組を決め直す。
     * そうでないとき (従来): S の閉包は作らず (描画順が逆転する領域は外す)、文字との衝突は、覆いの
     *   外接矩形に、塗りより後に描かれる文字が重なるかで判定する (従来どおり)。 */
    int relaxed = kozou_keeptext_vector_cover_enabled();
    for (int round = 0; round < 6; round++) {
        kozou_layer_resolve(L, out, scale, np, sb, mins, u, relaxed);
        int deferred = 0, dropped = 0;
        memset(defer, 0, (size_t)n);
        for (int i = 0; i < n; i++) {
            if (!out->v[i].elig) continue;
            /* relaxed: 文字の照合 (stext と描画イベントの突き合わせ) に頼らず、全ての領域を画素で判定する。
             * 突き合わせに失敗した文字 (フォントの符号化が特殊など) があると、後から描かれる文字との衝突を
             * 見落とし、覆い層が文字を隠してしまう (2025/4 の吹き出しの枠) ため。画素判定は、描画イベントの
             * 文字の矩形を直接使う。 */
            if (relaxed) { defer[i] = 1; deferred++; continue; }
            if (!kozou_layer_has_text_after(L, stext, g_head, g_next,
                                            u[i * 4], u[i * 4 + 1], u[i * 4 + 2], u[i * 4 + 3], mins[i]))
                continue;
            out->v[i].elig = 0; dropped++;     /* 従来: 矩形が重なれば外す */
        }
        if (relaxed && deferred)
            dropped += kozou_layer_pixel_check(ctx, page, pix_w, pix_h, scale, L, out, sb, np,
                                               defer, mins, u);
        if (!dropped) break;
        if (round == 5) { /* 決まりきらない: 組を決め直して終わる (残った領域は、判定済み) */
            kozou_layer_resolve(L, out, scale, np, sb, mins, u, relaxed);
        }
    }
    int any = 0;
    for (int i = 0; i < n; i++) if (out->v[i].elig) any = 1;
    /* 切り分け用: 環境変数 KOZOU_KEEPTEXT_DEBUG=1 のとき、検出した領域・層分割の可否・
     * 覆い層に回す塗りを標準エラーに出す。通常は何も出さない。 */
    if (getenv("KOZOU_KEEPTEXT_DEBUG")) {
        fprintf(stderr, "[kozou keeptext] regions=%d paints=%d overflow=%d covers=%d lowfill(raster=%d covers=%d)\n",
                n, np, L->paint_overflow, L->cover_count, L->lowfill_raster_count, L->lowfill_cover_count);
        for (int i = 0; i < n; i++) {
            const KozouCoverRegion *g = &out->v[i];
            fprintf(stderr, "  region %d: px(%d,%d)-(%d,%d) ev[%d..%d] %s\n", i,
                    g->r.x0, g->r.y0, g->r.x1, g->r.y1, g->min_ev, g->max_ev,
                    g->elig ? "LAYER" : "mask-patch");
            if (g->r.x1 - g->r.x0 <= 0) continue;
            float rx0 = g->r.x0 / scale.x, ry0 = g->r.y0 / scale.y;
            float rx1 = g->r.x1 / scale.x, ry1 = g->r.y1 / scale.y;
            /* この領域に重なる覆い (どの塗り/画像が領域の原因か)。多いときは先頭から 6 件まで */
            int shown = 0, total = 0;
            for (int k = 0; k < L->cover_count; k++) {
                const KozouCoverRect *cv = &L->covers[k];
                if (cv->event_index <= g->max_ev) continue;
                if (!kozou_frect_overlap(cv->x0, cv->y0, cv->x1, cv->y1, rx0, ry0, rx1, ry1)) continue;
                total++;
                if (shown < 6) {
                    shown++;
                    fprintf(stderr, "    cover %d ev=%d dev(%.1f,%.1f)-(%.1f,%.1f)%s\n", k, cv->event_index,
                            cv->x0, cv->y0, cv->x1, cv->y1, cv->is_image ? " image" : "");
                }
            }
            if (total > shown) fprintf(stderr, "    ... covers overlapping: %d (showing %d)\n", total, shown);
            for (int k = 0; k < np; k++) {
                const KozouPaintRec *p = &L->paints[k];
                if (p->ev > g->max_ev &&
                    kozou_frect_overlap(p->x0, p->y0, p->x1, p->y1, rx0, ry0, rx1, ry1))
                    fprintf(stderr, "    paint %d ev=%d dev(%.1f,%.1f)-(%.1f,%.1f) bad=%d%s\n", k, p->ev,
                            p->x0, p->y0, p->x1, p->y1, p->bad, sb[k] ? " in-S" : "");
            }
        }
    }
    free(mins); free(u); free(defer);
    if (any) { out->sbits = sb; out->nseq = np; }
    else free(sb);
}

/* 部分的に隠れていた文字の候補領域(ピクセル座標)を集める。
 * page は元ページ。scale は kozou_fit_page の軸ごとの倍率 (ページ座標→画素)。
 * pix_w/pix_h は背景画像の画素数。 */
/* 前方宣言 (定義は本ファイル後方、kozou_keeptext_plan_layers の近く)。
 * kozou_collect_partial_cover_regions が、覆い層の対象領域を確定した直後に
 * 呼ぶ (list->paints を解放する前に、塗り自体の外接矩形を控えておくため)。 */
static void kozou_build_paint_clusters(KozouCoverRegionList *out, KozouBuriedList *L, KozouScale scale);

static void kozou_collect_partial_cover_regions(
    fz_context *ctx, fz_page *page, KozouScale scale, int pix_w, int pix_h,
    int want_layers, KozouCoverRegionList *out)
{
    KozouBuriedList *list     = NULL;
    fz_device       *orderdev = NULL;
    fz_stext_page   *stext    = NULL;
    int             *g_head   = NULL;
    int             *g_next   = NULL;

    fz_var(list); fz_var(orderdev); fz_var(stext);
    fz_var(g_head); fz_var(g_next);

    fz_try(ctx) {
        fz_rect page_bounds = fz_bound_page(ctx, page);

        list = (KozouBuriedList *)fz_malloc(ctx, sizeof(KozouBuriedList));
        memset(list, 0, sizeof(KozouBuriedList));
        list->page_h = page_bounds.y1 - page_bounds.y0;
        list->accept_translucent = 1;
        list->record_paints = want_layers ? 1 : 0;

        /* 描画順の記録 (ページの可視領域=CropBox を初期クリップにするのは
         * kozou_detect_buried_text と同じ理由) */
        orderdev = kozou_new_buried_device(ctx, list);
        kozou_buried_push_clip((KozouBuriedDevice *)orderdev, page_bounds);
        fz_run_page(ctx, page, orderdev, fz_identity, NULL);
        fz_close_device(ctx, orderdev);
        fz_drop_device(ctx, orderdev);
        orderdev = NULL;

        if (list->cover_count > 0 && list->text_count > 0) {
            g_head = (int *)fz_malloc(ctx, sizeof(int) * KOZOU_TEXT_GRID_BUCKETS);
            g_next = (int *)fz_malloc(ctx, sizeof(int) * (size_t)list->text_count);
            for (int s = 0; s < KOZOU_TEXT_GRID_BUCKETS; s++) g_head[s] = -1;
            /* 後ろから挿入し、走査順を「イベントの若い順」にする
             * (同距離のとき線形走査と同じ候補が選ばれる) */
            for (int k = list->text_count - 1; k >= 0; k--) {
                const KozouTextEvt *te = &list->texts[k];
                unsigned int slot = kozou_text_grid_slot(
                    (int)floorf(te->ox / KOZOU_TEXT_GRID_CELL),
                    (int)floorf(te->oy / KOZOU_TEXT_GRID_CELL));
                g_next[k] = g_head[slot];
                g_head[slot] = k;
            }

            fz_stext_options opts = { FZ_STEXT_PRESERVE_WHITESPACE |
                                      FZ_STEXT_ACCURATE_BBOXES, 0 };
            stext = fz_new_stext_page_from_page(ctx, page, &opts);

            for (fz_stext_block *block = stext->first_block; block; block = block->next) {
                if (block->type != FZ_STEXT_BLOCK_TEXT) continue;
                for (fz_stext_line *line = block->u.t.first_line; line; line = line->next) {
                    for (fz_stext_char *ch = line->first_char; ch; ch = ch->next) {
                        int cp = ch->c;
                        /* 空白は見た目に影響しない (無害化済みの U+0020 も含む) */
                        if (cp == 0x20 || cp == 0x0A || kozou_is_whitespace_codepoint(cp))
                            continue;

                        fz_quad q = ch->quad;
                        fz_rect cb;
                        cb.x0 = q.ul.x < q.ll.x ? q.ul.x : q.ll.x;
                        cb.y0 = q.ul.y < q.ur.y ? q.ul.y : q.ur.y;
                        cb.x1 = q.ur.x > q.lr.x ? q.ur.x : q.lr.x;
                        cb.y1 = q.ll.y > q.lr.y ? q.ll.y : q.lr.y;
                        float tw = cb.x1 - cb.x0, th = cb.y1 - cb.y0;
                        if (tw <= 0.5f || th <= 0.5f) continue;
                        float text_area = tw * th;

                        /* 前置フィルタ: 描画順を無視して、覆いと十分重なる
                         * 文字だけを対象に (以降の照合コストを抑える) */
                        int any = 0;
                        for (int i = 0; i < list->cover_count && !any; i++) {
                            const KozouCoverRect *cr = &list->covers[i];
                            float ix0 = cb.x0 > cr->x0 ? cb.x0 : cr->x0;
                            float iy0 = cb.y0 > cr->y0 ? cb.y0 : cr->y0;
                            float ix1 = cb.x1 < cr->x1 ? cb.x1 : cr->x1;
                            float iy1 = cb.y1 < cr->y1 ? cb.y1 : cr->y1;
                            if (ix1 > ix0 && iy1 > iy0 &&
                                (ix1 - ix0) * (iy1 - iy0) / text_area >= KOZOU_COVER_MIN_OVERLAP_RATIO)
                                any = 1;
                        }
                        if (!any) continue;

                        const KozouTextEvt *te = kozou_text_grid_match(
                            list, g_head, g_next, ch->origin, ch->c);
                        if (!te) continue;

                        /* この文字より後に描かれた覆いとの共通部分の外接矩形 */
                        fz_rect uni = { 1e30f, 1e30f, -1e30f, -1e30f };
                        int have = 0;
                        for (int i = 0; i < list->cover_count; i++) {
                            const KozouCoverRect *cr = &list->covers[i];
                            if (cr->event_index <= te->event_index) continue;
                            float ix0 = cb.x0 > cr->x0 ? cb.x0 : cr->x0;
                            float iy0 = cb.y0 > cr->y0 ? cb.y0 : cr->y0;
                            float ix1 = cb.x1 < cr->x1 ? cb.x1 : cr->x1;
                            float iy1 = cb.y1 < cr->y1 ? cb.y1 : cr->y1;
                            if (ix1 <= ix0 || iy1 <= iy0) continue;
                            if ((ix1 - ix0) * (iy1 - iy0) / text_area < KOZOU_COVER_MIN_OVERLAP_RATIO)
                                continue;
                            /* SMask付き画像は実際の不透明度も確認 (既存の判定と同じ) */
                            if (!kozou_cover_alpha_ok(ctx, cr, &cb, KOZOU_COVER_TRANSLUCENT_MIN_ALPHA)) continue;
                            if (ix0 < uni.x0) uni.x0 = ix0;
                            if (iy0 < uni.y0) uni.y0 = iy0;
                            if (ix1 > uni.x1) uni.x1 = ix1;
                            if (iy1 > uni.y1) uni.y1 = iy1;
                            have = 1;
                        }
                        if (!have) continue;

                        fz_irect r;
                        /* 閲覧側が別の字形で描き得る文字 (フォントを埋め込んでいない =
                         * MuPDF が代用/内蔵の Base14 で解決した文字) だけ、文字サイズに
                         * 比例して広げる。埋め込みフォントや Type3 は、どの閲覧側でも
                         * 同じ字形なので広げない (見えている文字の縁を無駄にラスタ化しない)。 */
                        float em = kozou_cover_font_may_differ(ctx, ch->font) ? ch->size : 0.0f;
                        int pad = kozou_cover_dilate_px(em, kozou_scale_mean(scale));
                        if (pad < KOZOU_COVER_REGION_PAD_PX) pad = KOZOU_COVER_REGION_PAD_PX;
                        r.x0 = (int)floorf(uni.x0 * scale.x) - pad;
                        r.y0 = (int)floorf(uni.y0 * scale.y) - pad;
                        r.x1 = (int)ceilf (uni.x1 * scale.x) + pad;
                        r.y1 = (int)ceilf (uni.y1 * scale.y) + pad;
                        if (r.x0 < 0) r.x0 = 0;
                        if (r.y0 < 0) r.y0 = 0;
                        if (r.x1 > pix_w) r.x1 = pix_w;
                        if (r.y1 > pix_h) r.y1 = pix_h;
                        if (r.x1 <= r.x0 || r.y1 <= r.y0) continue;
                        kozou_cover_region_add(out, r, em, te->event_index);
                    }
                }
            }

            /* 近接する領域をまとめた後で、層分割できる領域を決める
             * (まとめる前後で領域が変わると、判定がずれるため) */
            kozou_cover_regions_merge_all(out);
            if (want_layers) {
                kozou_layer_eligibility(ctx, page, pix_w, pix_h, list, stext, g_head, g_next, out, scale);
                kozou_build_paint_clusters(out, list, scale);
            }
        }
    }
    fz_always(ctx) {
        if (g_head) fz_free(ctx, g_head);
        if (g_next) fz_free(ctx, g_next);
        if (list) {
            free(list->paints);
            /* kozou_buried_fill_image で fz_keep_image した参照を解放する */
            for (int ci = 0; ci < list->cover_count; ci++) {
                if (list->covers[ci].image)
                    fz_drop_image(ctx, list->covers[ci].image);
            }
            fz_free(ctx, list);
        }
        if (stext) fz_drop_stext_page(ctx, stext);
        if (orderdev) {
            fz_close_device(ctx, orderdev);
            fz_drop_device(ctx, orderdev);
        }
    }
    fz_catch(ctx) {
        fz_rethrow(ctx);
    }
}

/* dst 側 (出力PDF) のページの「テキストレイヤーだけ」を、前乗算アルファ
 * 付き RGBA (n=4, 最後がアルファ) の pixmap に描く。背景画像 (fill_image)
 * は描かない。閲覧側でテキストが背景の上に実際に描かれる画素とその色を、
 * 出力PDFそのもの (Type3 や代替フォントを含む) から得るために使う。
 * mult>1 のときは kozou_render_ctm_to_pixmap と同じく、mult 倍の解像度で
 * 描いてから目標サイズへ縮小する (元ページの全描画と同じ画素格子・同じ
 * アンチエイリアスの出方にして、画素単位で比較できるようにするため)。 */
static fz_pixmap *kozou_render_text_layer_rgba(
    fz_context *ctx, fz_page *page, fz_matrix ctm,
    int target_w, int target_h, int mult)
{
    fz_colorspace *rgb = fz_device_rgb(ctx);
    int m = mult < 1 ? 1 : mult;
    fz_matrix big_ctm = fz_concat(ctm, fz_scale((float)m, (float)m));
    fz_irect  big_bbox = { 0, 0, target_w * m, target_h * m };
    fz_pixmap *big = NULL;
    fz_pixmap *out = NULL;
    fz_var(big);
    fz_var(out);

    fz_try(ctx) {
        big = fz_new_pixmap_with_bbox(ctx, rgb, big_bbox, NULL, 1);
        fz_clear_pixmap(ctx, big); /* 全透明 */

        /* 元ページ全体 (full) と同じく、文字は輪郭で描く (位置を丸めない)。 */
        fz_device *dev = kozou_new_page_draw_device_exact(ctx, big_ctm, big);
        dev->fill_image = NULL; /* 背景画像は描かない */
        fz_try(ctx) {
            fz_run_page(ctx, page, dev, fz_identity, NULL);
            fz_close_device(ctx, dev);
        }
        fz_always(ctx) { fz_drop_device(ctx, dev); }
        fz_catch(ctx) { fz_rethrow(ctx); }

        if (m > 1) {
            out = fz_scale_pixmap(ctx, big, 0.0f, 0.0f,
                                  (float)target_w, (float)target_h, NULL);
            if (!out)
                fz_throw(ctx, FZ_ERROR_GENERIC, "kozou: text layer downscale failed");
        } else {
            out = fz_keep_pixmap(ctx, big);
        }
    }
    fz_always(ctx) { fz_drop_pixmap(ctx, big); }
    fz_catch(ctx) {
        fz_drop_pixmap(ctx, out);
        fz_rethrow(ctx);
    }
    return out;
}

/* 領域 r の画素ごとに「パッチで覆う(255)/覆わない(0)」のマスクを作る。
 *   full  : 元ページの全描画 (テキスト込み)
 *   nt    : テキスト除外の描画 (=背景)
 *   layer : 出力PDF側のテキストレイヤーだけを描いた RGBA(前乗算) pixmap。
 *           NULL の場合は下記のフォールバック。
 * 戻り値は覆う画素数。*tight に覆う画素の外接矩形(絶対座標)、*mask_out に
 * malloc された (r の幅×高さ) バイト列 (呼び出し側が free) を返す。
 *
 * layer がある場合 (通常):
 *   閲覧側が実際に見せる合成 Rc = layer を nt の上に重ねたもの を作り、
 *   元の見た目 full との差が閾値を超える画素 (=テキストが描かれるが、
 *   元の見た目とは違う画素) を覆う。文字が不透明な物に隠れていた場合
 *   (元=背景) だけでなく、半透明の物越しに薄く見えていた場合
 *   (元=薄まった文字) も、パッチで「元の見た目」へ戻せる。
 *   見えていた不透明なインクは Rc と full が一致するので覆わない。
 * layer が無い場合 (フォールバック):
 *   full と nt が同じ画素 (=元でインクが見えていない画素) を覆う。
 *   不透明な覆いだけが対象になる。 */
/* 文字を焼き込まない (ソフトアルファの) 隠し直しパッチ用: 画素 (full=元の見た目 f, nt=背景 b, l=出力PDFの
 * 文字層 (前乗算 RGBA)) について、背景のままの画素 (文字を含まない) を重ねる不透明度 (0..255) を返す。
 *   e = (l を b の上に重ねた Rc) - b  : 出力PDFの文字が、背景の上に与える変化 (閲覧側で実際に見える分)
 *   d = f - b                         : 元の見た目で文字が与えていた変化 (不透明な物に隠れていれば 0)
 *   t = (d・e) / (e・e) を 0..1 に丸めたもの = 元の見た目で見えていた文字の割合
 *   不透明度 a = 1 - t。パッチ (背景そのまま) を a で重ねると、文字は (1-a) = t の濃さだけ残り、元の
 *   見た目に最も近づく。パッチの画素に文字の色は入らない (文字は文字層だけに残る)。
 * e が小さい (文字がほとんど見えない) ときは 0 (何も隠さない)。 */
static unsigned char kozou_soft_patch_alpha(const unsigned char *f, const unsigned char *b,
                                            const unsigned char *l)
{
    int la = l[3];
    if (la == 0) return 0;
    long den = 0, num = 0;
    for (int c = 0; c < 3; c++) {
        int rc = (int)l[c] + ((int)b[c] * (255 - la) + 127) / 255;
        if (rc > 255) rc = 255;
        int e = rc - (int)b[c];
        int d = (int)f[c] - (int)b[c];
        den += (long)e * e;
        num += (long)d * e;
    }
    if (den < 12) return 0;
    if (num <= 0) return 255;
    if (num >= den) return 0;
    int a = 255 - (int)((num * 255 + den / 2) / den);
    return (unsigned char)(a < 4 ? 0 : a);
}

static long kozou_cover_compute_mask(
    const fz_pixmap *full, const fz_pixmap *nt, const fz_pixmap *layer,
    fz_irect r, int dilate_px, int soft, unsigned char **mask_out, fz_irect *tight)
{
    const int D  = layer ? dilate_px : KOZOU_COVER_INK_DILATE_PX;
    int w  = r.x1 - r.x0, h = r.y1 - r.y0;
    int iw = w + 2 * D,   ih = h + 2 * D;
    *mask_out = NULL;

    unsigned char *flag = (unsigned char *)calloc((size_t)iw * (size_t)ih, 1);
    unsigned char *mask = (unsigned char *)malloc((size_t)w * (size_t)h);
    if (!flag || !mask) { free(flag); free(mask); return 0; }

    for (int y = -D; y < h + D; y++) {
        int py = r.y0 + y;
        if (py < 0 || py >= full->h || py >= nt->h) continue;
        for (int x = -D; x < w + D; x++) {
            int px = r.x0 + x;
            if (px < 0 || px >= full->w || px >= nt->w) continue;
            const unsigned char *a = full->samples + (size_t)py * full->stride + (size_t)px * full->n;
            const unsigned char *b = nt->samples   + (size_t)py * nt->stride   + (size_t)px * nt->n;
            int d = 0;
            if (layer) {
                if (px >= layer->w || py >= layer->h) continue;
                const unsigned char *l = layer->samples + (size_t)py * layer->stride + (size_t)px * layer->n;
                int la = l[3];
                if (la == 0) continue; /* テキストが描かれない画素 */
                for (int c = 0; c < 3; c++) {
                    /* 前乗算アルファの over 合成: Rc = L + nt * (1 - a) */
                    int rc = (int)l[c] + ((int)b[c] * (255 - la) + 127) / 255;
                    if (rc > 255) rc = 255;
                    int e = rc - (int)a[c];
                    if (e < 0) e = -e;
                    if (e > d) d = e;
                }
                if (d > KOZOU_COVER_DEVIATION_THRESHOLD)
                    flag[(size_t)(y + D) * (size_t)iw + (size_t)(x + D)] = 1;
            } else {
                for (int c = 0; c < 3; c++) {
                    int e = (int)a[c] - (int)b[c];
                    if (e < 0) e = -e;
                    if (e > d) d = e;
                }
                if (d > KOZOU_COVER_INK_DIFF_THRESHOLD)
                    flag[(size_t)(y + D) * (size_t)iw + (size_t)(x + D)] = 1;
            }
        }
    }

    long count = 0;
    tight->x0 = w; tight->y0 = h; tight->x1 = -1; tight->y1 = -1;
    for (int y = 0; y < h; y++) {
        for (int x = 0; x < w; x++) {
            int any = 0;
            for (int dy = -D; dy <= D && !any; dy++)
                for (int dx = -D; dx <= D; dx++)
                    if (flag[(size_t)(y + D + dy) * (size_t)iw + (size_t)(x + D + dx)]) {
                        any = 1;
                        break;
                    }
            /* layer あり: フラグ(乖離)の近傍を覆う。 なし: インクの近傍以外を覆う。 */
            int covered = layer ? any : !any;
            unsigned char mv = covered ? 255 : 0;
            if (covered && layer && soft) {
                /* ソフトアルファ: 画素ごとに、元の見た目の文字の割合から不透明度を決める */
                int py = r.y0 + y, px = r.x0 + x;
                if (py < 0 || py >= full->h || py >= nt->h || py >= layer->h ||
                    px < 0 || px >= full->w || px >= nt->w || px >= layer->w) {
                    mv = 0;
                } else {
                    mv = kozou_soft_patch_alpha(
                        full->samples + (size_t)py * full->stride + (size_t)px * full->n,
                        nt->samples   + (size_t)py * nt->stride   + (size_t)px * nt->n,
                        layer->samples + (size_t)py * layer->stride + (size_t)px * layer->n);
                }
                covered = mv != 0;
            }
            mask[(size_t)y * (size_t)w + (size_t)x] = mv;
            if (covered) {
                count++;
                if (x < tight->x0) tight->x0 = x;
                if (y < tight->y0) tight->y0 = y;
                if (x + 1 > tight->x1) tight->x1 = x + 1;
                if (y + 1 > tight->y1) tight->y1 = y + 1;
            }
        }
    }
    free(flag);
    if (count == 0) { free(mask); return 0; }
    /* tight は領域内の相対座標 → 絶対座標へ */
    tight->x0 += r.x0; tight->x1 += r.x0;
    tight->y0 += r.y0; tight->y1 += r.y0;
    *mask_out = mask;
    return count;
}

/* 1ページ分の隠し直しパッチを作って dst に追加する。
 *   render_page : 元ページ (テキスト付きの再描画と、覆い検出に使う)
 *   nt_pix      : 背景画像のもとになったテキスト除外の pixmap (圧縮前)
 *   bg_image    : 実際にPDFへ埋め込む背景画像 (JPEG/PNG)。パッチの画素は
 *                 これを復号したものを土台にし、背景と一致させる。
 *   xobj_dict   : ページの /Resources/XObject (dst側)。KzCov* を登録する。
 *   content_out : パッチを描く content ストリーム片を追記する。
 * 呼び出し時点で、dst の最後のページが「背景+テキスト」の内容
 * (Contents/Resources/MediaBox)まで出来上がっていること。そのページを
 * 実際に描いて、閲覧側での見え方を得る。
 * 戻り値: 追加したパッチ数。 */
/* RGB 画像 + 8ビット SMask を PDF に追加し、背景画像と同じ画素格子に厳密に合わせて
 * 配置する content 片を追記する (隠し直しパッチと覆い層の共通処理)。
 *   rgb   : tw x th の RGB (DeviceRGB の値)
 *   mbuf  : tw x th バイトのマスク (255=不透明)
 *   tight : 背景画像の画素座標での配置矩形 (tw x th)
 *   W,H   : 背景画像の画素数 */
static void kozou_emit_masked_image(
    fz_context *ctx, pdf_document *dst, fz_pixmap *rgb, fz_buffer *mbuf,
    int tw, int th, fz_irect tight, int W, int H,
    float mb_x0, float mb_y0, float pw_pt, float ph_pt,
    const char *name, pdf_obj *xobj_dict, fz_buffer *content_out)
{
    pdf_obj  *mdict = NULL, *mref = NULL, *pref = NULL;
    fz_image *pimg = NULL;
    fz_var(mdict); fz_var(mref); fz_var(pref); fz_var(pimg);
    fz_try(ctx) {
        pimg = fz_new_image_from_pixmap(ctx, rgb, NULL);
        pref = pdf_add_image(ctx, dst, pimg);
        /* 背景 (KzBgImg) と同じく DeviceRGB と明示する (理由は背景画像側のコメント参照)。 */
        pdf_dict_put(ctx, pref, PDF_NAME(ColorSpace), PDF_NAME(DeviceRGB));
        /* SMask は 8ビットの DeviceGray 画像として自前で作る。
         * MuPDF の pdf_add_image は、0/255 だけのマスクを 1ビットの CCITT G4 で
         * 書き出すが、pdf.js は CCITT/JBIG2 の復号に wasm が必要で、wasm が
         * 使えない環境ではパッチが描かれず、隠した文字が見えてしまう。
         * 8ビットの無圧縮ストリーム (保存時に Flate で圧縮される) なら、どの
         * ビューアでも追加のデコーダ無しで読める。色空間は、PDF仕様上
         * DeviceGray でなければならない。 */
        mdict = pdf_new_dict(ctx, dst, 8);
        pdf_dict_put(ctx, mdict, PDF_NAME(Type), PDF_NAME(XObject));
        pdf_dict_put(ctx, mdict, PDF_NAME(Subtype), PDF_NAME(Image));
        pdf_dict_put_int(ctx, mdict, PDF_NAME(Width), tw);
        pdf_dict_put_int(ctx, mdict, PDF_NAME(Height), th);
        pdf_dict_put(ctx, mdict, PDF_NAME(ColorSpace), PDF_NAME(DeviceGray));
        pdf_dict_put_int(ctx, mdict, PDF_NAME(BitsPerComponent), 8);
        mref = pdf_add_stream(ctx, dst, mbuf, mdict, 0);
        pdf_dict_put(ctx, pref, PDF_NAME(SMask), mref);
        pdf_dict_puts(ctx, xobj_dict, name, pref);

        /* 背景は単位正方形をページ全体 (pw_pt x ph_pt) に写像しており、画像の行は
         * 上から数える (PDFのy軸は上向き)。 */
        float fW = (float)W, fH = (float)H;
        float x0n = (float)tight.x0 / fW, x1n = (float)tight.x1 / fW;
        float y0n = (float)tight.y0 / fH, y1n = (float)tight.y1 / fH;
        fz_append_printf(ctx, content_out,
            "q\n%.4f 0 0 %.4f %.4f %.4f cm\n/%s Do\nQ\n",
            pw_pt * (x1n - x0n), ph_pt * (y1n - y0n),
            mb_x0 + pw_pt * x0n,
            mb_y0 + ph_pt * (1.0f - y1n),
            name);
    }
    fz_always(ctx) {
        pdf_drop_obj(ctx, mref);
        pdf_drop_obj(ctx, mdict);
        pdf_drop_obj(ctx, pref);
        fz_drop_image(ctx, pimg);
    }
    fz_catch(ctx) {
        fz_rethrow(ctx);
    }
}

/* ================================================================== */
/* 層分割プラン: 1ページ分の「どの領域を、どの方式で再現するか」            */
/*                                                                     */
/* 層分割する領域 (elig) は、背景画像のその領域の画素を「文字の下層          */
/* (BG_below = 覆い等を除いた非テキスト)」に差し替え、その領域の覆い等      */
/* (覆い層 C) を RGBA の画像として、テキストの上に重ねる。テキストは          */
/* ベクターのまま。隠れていた部分は覆い層が隠すので、文字の字形・拡大表示・  */
/* 半透明かどうかに依らず、元と同じ順序で合成される。                      */
/* それ以外の領域は、従来のマスク付きパッチ (kozou_keeptext_add_partial_covers)。 */
/* ================================================================== */
struct KozouLayerPlan {
    KozouCoverRegionList regions;   /* 全領域 (elig 付き)。paint_clusters も持つ */
    fz_pixmap           *cover_layer; /* 覆い層 C (RGBA, 前乗算)。層分割する領域があるときだけ */
    int                  glyph_clip;  /* 1: 背景に覆いを全て焼いたので、ベクターの覆いは文字の字形の形でクリップして重ねる */
    /* paint_clusters ごとの、覆いの下が平坦か (1: 文字と平坦な背景にしか重なっていない)。無ければ NULL (全て 0)。
     * 平坦なクラスタは、背景を覆いを除いた下層にして (覆いを焼かず)、字形クリップを掛けずにベクターで重ねる */
    unsigned char       *cluster_flat;
};

static void kozou_layer_plan_free(fz_context *ctx, KozouLayerPlan *pl)
{
    if (!pl) return;
    free(pl->regions.v);
    free(pl->regions.sbits);
    free(pl->regions.paint_clusters);
    free(pl->regions.paint_rect);
    free(pl->cluster_flat);
    fz_drop_pixmap(ctx, pl->cover_layer);
    free(pl);
}

/* bg_pix (背景の全描画: テキスト除外) を、層分割する領域だけ BG_below に差し替える。
 * 呼び出しは、背景を保存する前。失敗したら NULL を返し、bg_pix は変更しない。 */
#define KOZOU_OVERLAY_CLUSTER_GAP_PX 3
/* 背景の穴 (差し替え範囲) と覆い層の両方に使う、追加の縁取り (画素)。JPEG圧縮の
 * リンギングは境界の外側にも数画素にじみ得るため、検出した範囲より少し広めに
 * 穴を開け、覆い層も同じだけ広く重ねることで、にじみを覆い層の下に収める。 */
#define KOZOU_LAYER_BLEED_PX 3
/* 覆いを背景へ焼き込むとき、覆いが不透明とみなせる画素の、不透明度 (0-255) の不足の上限。
 * lopdf・hayro の cover_patch::BAKE_TRANS_MAX (白地と黒地の描画の差の上限) と同じ値 */
#define KOZOU_BAKE_TRANS_MAX 8
static fz_irect kozou_irect_bleed(fz_irect r, int px, int w, int h)
{
    r.x0 -= px; r.y0 -= px; r.x1 += px; r.y1 += px;
    if (r.x0 < 0) r.x0 = 0;
    if (r.y0 < 0) r.y0 = 0;
    if (r.x1 > w) r.x1 = w;
    if (r.y1 > h) r.y1 = h;
    return r;
}
static int kozou_irect_touch(fz_irect a, fz_irect b, int gap)
{
    return a.x0 - gap < b.x1 && b.x0 - gap < a.x1 &&
           a.y0 - gap < b.y1 && b.y0 - gap < a.y1;
}

/* sbits で選んだ塗り (paints[k], k=0..out->nseq-1, sbits[k]=1) の実際の外接矩形
 * (画素座標) を、近接するもの同士1つにまとめたクラスタにして out->paint_clusters
 * に格納する。
 *
 * 背景の穴・覆い層は、隠れていた文字の検出領域 (out->v[].r) ではなく、この
 * 「塗り自体の外接矩形」を単位にする。1つの塗り (帯や図形) が複数の検出領域に
 * またがって隠している場合 (例: 1つの帯が複数行の文字を隠す。1つの図形の一部が
 * 別々の文字にかかる場合も含む)、検出領域ごとに切ると、その境界は塗りの
 * 「途中」を通ることになる。背景側は非可逆圧縮 (JPEG/PNG量子化) なので、
 * 鋭い境界の近くでリンギング(縁のにじみ)を起こしやすく、この境界が塗りの
 * 内側にあると、可逆な覆い層の色とのわずかな食い違いが細い筋として見えて
 * しまう (実機で確認された不具合)。塗り自体の外接矩形を単位にすれば、背景の
 * 穴と覆い層の境界は常に塗りの本当の縁 (元から鋭い境界だった場所) に来るため、
 * 途中に境界ができない。 */
static void kozou_build_paint_clusters(KozouCoverRegionList *out, KozouBuriedList *L, KozouScale scale)
{
    if (!out->sbits || out->nseq <= 0 || !L->paints) return;
    fz_irect *v = (fz_irect *)malloc(sizeof(fz_irect) * (size_t)out->nseq);
    if (!v) return;
    int n = 0;
    /* 選んだ塗りごとの外接矩形 (覆いの下が平坦なクラスタを、図形全体へ広げるのに使う) */
    free(out->paint_rect);
    out->paint_rect = (fz_irect *)calloc((size_t)out->nseq, sizeof(fz_irect));
    if (out->paint_rect) {
        for (int k = 0; k < out->nseq && k < L->paint_count; k++) {
            if (!out->sbits[k]) continue;
            const KozouPaintRec *p = &L->paints[k];
            fz_irect r;
            r.x0 = (int)floorf(p->x0 * scale.x);
            r.y0 = (int)floorf(p->y0 * scale.y);
            r.x1 = (int)ceilf (p->x1 * scale.x);
            r.y1 = (int)ceilf (p->y1 * scale.y);
            if (r.x1 > r.x0 && r.y1 > r.y0) out->paint_rect[k] = r;
        }
    }
    /* ゾーン方式 (ベクターの覆い層のとき。KOZOU_KEEPTEXT_ZONE=0 で従来の塗りの外接矩形)。
     * lopdf・hayro の実装は、画像の覆い (顔隠しのキラキラなど) を、文字を隠している範囲 (隠された文字の
     * 画素の近くをまとめた狭い矩形) だけ文字層に残し、範囲の外は背景に焼き込む。MuPDF の実装も、背景の穴・
     * 覆い層の範囲を、塗りの外接矩形 (キラキラの画像は大きく、ほとんど透明) ではなく、層分割する領域
     * (文字の矩形 + 余白) にする。穴の外は、覆いを焼き込んだ背景のまま (顔が背景に残らない)。穴の中は、
     * 覆いを除いた下層に、覆い層を重ねる (二重に掛からない)。覆いの描画は、穴にクリップされる。 */
    const char *ze = getenv("KOZOU_KEEPTEXT_ZONE");
    int zone = (ze && ze[0]) ? (ze[0] != '0') : kozou_keeptext_vector_cover_enabled();
    if (zone) {
        for (int i = 0; i < out->n && n < out->nseq; i++) {
            if (!out->v[i].elig) continue;
            fz_irect r = out->v[i].r;
            if (r.x1 <= r.x0 || r.y1 <= r.y0) continue;
            v[n++] = r;
        }
    } else
    for (int k = 0; k < out->nseq && k < L->paint_count; k++) {
        if (!out->sbits[k]) continue;
        const KozouPaintRec *p = &L->paints[k];
        fz_irect r;
        r.x0 = (int)floorf(p->x0 * scale.x);
        r.y0 = (int)floorf(p->y0 * scale.y);
        r.x1 = (int)ceilf (p->x1 * scale.x);
        r.y1 = (int)ceilf (p->y1 * scale.y);
        if (r.x1 <= r.x0 || r.y1 <= r.y0) continue;
        v[n++] = r;
    }
    for (int pass = 0; pass < 8 && n > 1; pass++) {
        int changed = 0;
        for (int i = 0; i < n; i++) {
            for (int j = i + 1; j < n; j++) {
                if (kozou_irect_touch(v[i], v[j], KOZOU_OVERLAY_CLUSTER_GAP_PX)) {
                    fz_irect u;
                    u.x0 = fz_mini(v[i].x0, v[j].x0);
                    u.y0 = fz_mini(v[i].y0, v[j].y0);
                    u.x1 = fz_maxi(v[i].x1, v[j].x1);
                    u.y1 = fz_maxi(v[i].y1, v[j].y1);
                    v[i] = u;
                    v[j] = v[n - 1];
                    n--; j--; changed = 1;
                }
            }
        }
        if (!changed) break;
    }
    free(out->paint_clusters);
    out->paint_clusters = v;
    out->n_paint_clusters = n;
}

/* KOZOU_COVER_CLUSTER_MAX_PAGE_RATIO: paint_clusters の1つの面積が、ページ全体の
 * 面積に対してこの割合を超えたら「異常に巨大」とみなし、層分割全体を諦める
 * (詳細は呼び出し側のコメント参照)。通常の覆い(短い隠し文字1〜数個分)は
 * ページの数%にも満たないはずなので、0.15程度は十分に安全側のマージンを持つ。 */
#define KOZOU_COVER_CLUSTER_MAX_PAGE_RATIO 0.15

static int kozou_paint_clusters_too_large(const fz_irect *clusters, int n, int W, int H)
{
    double page_area = (double)W * (double)H;
    if (page_area <= 0.0) return 0;
    for (int i = 0; i < n; i++) {
        double a = kozou_irect_area(clusters[i]);
        if (a > KOZOU_COVER_CLUSTER_MAX_PAGE_RATIO * page_area) return 1;
    }
    return 0;
}

/* ------------------------------------------------------------------ */
/* 覆いの下が平坦なクラスタ (lopdf・hayro の cover_patch::underlay_is_flat と同じ考え方)      */
/*                                                                    */
/* プライバシー保護のため、覆いは背景へ焼き込むが、覆いが文字と平坦な背景にしか重なって    */
/* いなければ、覆いを外しても隠れていたものは見えないので、焼く必要が無い。焼くと、      */
/* 低解像度の画素がベクターの覆いの下に残り、拡大するとにじむ。そこで、覆いの下が平坦な    */
/* クラスタは、背景を覆いを除いた下層にして、字形クリップを掛けずに、全体をベクターで重ねる。 */
/* 写真・イラストの縁に重なるクラスタは、従来どおり (背景へ焼き、字形クリップ)。           */
/* ------------------------------------------------------------------ */
/* 覆いが掛かる画素 (覆い層のアルファがこれを超える画素) */
#define KOZOU_FLAT_COVER_TOL 8
/* 覆いの下の描画で、隣り合う画素 (上下左右) の差がこれを超える画素は、模様・縁がある */
#define KOZOU_FLAT_EDGE_TOL 10
/* 模様・縁がある画素が、覆いが掛かる画素のうち、この割合 (%) 以下なら平坦 */
#define KOZOU_FLAT_TEXTURED_MAX_PCT 5
/* 模様・縁がある画素が、この数以下なら、割合によらず平坦 */
#define KOZOU_FLAT_TEXTURED_MAX_PX 24
/* 下層に覆いを重ねた結果が、元の背景と食い違うとみなす差 (描画の誤差を許す) */
#define KOZOU_FLAT_ORDER_TOL 24
/* 平坦なクラスタを覆いの図形全体へ広げたときの面積の、ページに対する割合の上限 */
#define KOZOU_FLAT_EXT_MAX_PAGE_RATIO 0.30

static int kozou_irect_nonempty(fz_irect r) { return r.x1 > r.x0 && r.y1 > r.y0; }
static fz_irect kozou_irect_union(fz_irect a, fz_irect b)
{
    if (!kozou_irect_nonempty(a)) return b;
    if (!kozou_irect_nonempty(b)) return a;
    fz_irect u;
    u.x0 = fz_mini(a.x0, b.x0); u.y0 = fz_mini(a.y0, b.y0);
    u.x1 = fz_maxi(a.x1, b.x1); u.y1 = fz_maxi(a.y1, b.y1);
    return u;
}

/* 矩形 r の中で、(1) 覆い層 cover (RGBA 前乗算) が掛かる画素の下 (below) が平坦で、(2) below に覆いを
 * 重ねた結果が、元の背景 bg (覆い込み) と一致する (覆いより後に描かれて、覆いの上に来る図形が無い) とき 1。
 * 覆いが掛かる画素が無いときは 0 (焼く側に倒す)。 */
static int kozou_cluster_underlay_flat(const fz_pixmap *below, const fz_pixmap *cover,
                                       const fz_pixmap *bg, fz_irect r)
{
    int W = below->w, H = below->h;
    if (r.x0 < 0) r.x0 = 0;
    if (r.y0 < 0) r.y0 = 0;
    if (r.x1 > W) r.x1 = W;
    if (r.y1 > H) r.y1 = H;
    if (!kozou_irect_nonempty(r)) return 0;
    long covered = 0, textured = 0, area = 0, mism = 0;
    for (int y = r.y0; y < r.y1; y++) {
        for (int x = r.x0; x < r.x1; x++) {
            const unsigned char *cs = cover->samples + (size_t)y * cover->stride + (size_t)x * 4;
            const unsigned char *bl = below->samples + (size_t)y * below->stride + (size_t)x * below->n;
            const unsigned char *bs = bg->samples    + (size_t)y * bg->stride    + (size_t)x * bg->n;
            int a = cs[3];
            area++;
            /* 前乗算アルファの over 合成: 覆い + 下層 * (1 - a) */
            for (int c = 0; c < 3; c++) {
                int v = (int)cs[c] + ((int)bl[c] * (255 - a) + 127) / 255;
                if (v > 255) v = 255;
                if (abs(v - (int)bs[c]) > KOZOU_FLAT_ORDER_TOL) { mism++; break; }
            }
            if (a <= KOZOU_FLAT_COVER_TOL) continue;
            covered++;
            int t = 0;
            for (int d = 0; d < 4 && !t; d++) {
                int nx = x + (d == 0 ? -1 : d == 1 ? 1 : 0);
                int ny = y + (d == 2 ? -1 : d == 3 ? 1 : 0);
                if (nx < 0 || nx >= W || ny < 0 || ny >= H) continue;
                const unsigned char *nb = below->samples + (size_t)ny * below->stride + (size_t)nx * below->n;
                for (int c = 0; c < 3; c++)
                    if (abs((int)bl[c] - (int)nb[c]) > KOZOU_FLAT_EDGE_TOL) { t = 1; break; }
            }
            textured += t;
        }
    }
    if (covered <= 0) return 0;
    if (!(textured <= KOZOU_FLAT_TEXTURED_MAX_PX || textured * 100 <= covered * KOZOU_FLAT_TEXTURED_MAX_PCT))
        return 0;
    if (!(mism <= 8 || mism * 1000 <= area)) return 0;
    return 1;
}

/* paint_clusters のうち、覆いの下が平坦なものを決める (pl->cluster_flat)。平坦なクラスタは、可能なら、
 * 触れている覆いの図形全体 (と、そこで触れ合う、平坦なクラスタ) へ広げる (平坦でないクラスタに触れるとき・
 * 広げた範囲が平坦でないとき・大きすぎるときは広げない)。背景の、平坦なクラスタの範囲は、覆いを除いた
 * 下層 (below) に差し替える。bake_mode が all のときだけ呼ぶ。 */
static void kozou_plan_flat_clusters(KozouLayerPlan *pl, fz_pixmap *bg_pix,
                                     const fz_pixmap *below, const fz_pixmap *cover)
{
    KozouCoverRegionList *R = &pl->regions;
    int n = R->n_paint_clusters;
    int W = bg_pix->w, H = bg_pix->h;
    if (n <= 0 || !R->paint_clusters) return;
    unsigned char *flat = (unsigned char *)calloc((size_t)n, 1);
    unsigned char *gone = (unsigned char *)calloc((size_t)n, 1);
    if (!flat || !gone) { free(flat); free(gone); return; }
    const int gap = 2 * KOZOU_LAYER_BLEED_PX;
    double page_area = (double)W * (double)H;
    int nflat = 0, next = 0;

    for (int i = 0; i < n; i++) {
        fz_irect r = kozou_irect_bleed(R->paint_clusters[i], KOZOU_LAYER_BLEED_PX, W, H);
        flat[i] = (unsigned char)kozou_cluster_underlay_flat(below, cover, bg_pix, r);
    }
    /* 覆いの図形全体へ広げる */
    if (R->paint_rect) {
        for (int i = 0; i < n; i++) {
            if (!flat[i] || gone[i]) continue;
            fz_irect ext = R->paint_clusters[i];
            unsigned char *absorbed = (unsigned char *)calloc((size_t)n, 1);
            if (!absorbed) break;
            int abort_ext = 0;
            for (int pass = 0; pass < 8 && !abort_ext; pass++) {
                int changed = 0;
                for (int k = 0; k < R->nseq; k++) {
                    fz_irect pr = R->paint_rect[k];
                    if (!kozou_irect_nonempty(pr) || !kozou_irect_touch(pr, ext, 0)) continue;
                    fz_irect u = kozou_irect_union(ext, pr);
                    if (u.x0 != ext.x0 || u.y0 != ext.y0 || u.x1 != ext.x1 || u.y1 != ext.y1) {
                        ext = u; changed = 1;
                    }
                }
                for (int j = 0; j < n && !abort_ext; j++) {
                    if (j == i || gone[j] || absorbed[j]) continue;
                    if (!kozou_irect_touch(ext, R->paint_clusters[j], gap)) continue;
                    if (!flat[j]) { abort_ext = 1; break; }
                    ext = kozou_irect_union(ext, R->paint_clusters[j]);
                    absorbed[j] = 1; changed = 1;
                }
                if (kozou_irect_area(ext) > KOZOU_FLAT_EXT_MAX_PAGE_RATIO * page_area) abort_ext = 1;
                if (!changed) break;
            }
            if (!abort_ext) {
                fz_irect cur = R->paint_clusters[i];
                int grown = ext.x0 != cur.x0 || ext.y0 != cur.y0 || ext.x1 != cur.x1 || ext.y1 != cur.y1;
                fz_irect eb = kozou_irect_bleed(ext, KOZOU_LAYER_BLEED_PX, W, H);
                if (grown && kozou_cluster_underlay_flat(below, cover, bg_pix, eb)) {
                    R->paint_clusters[i] = ext;
                    for (int j = 0; j < n; j++) if (absorbed[j]) gone[j] = 1;
                    next++;
                }
            }
            free(absorbed);
        }
    }
    /* 取り除いたクラスタを詰める */
    int m = 0;
    for (int i = 0; i < n; i++) {
        if (gone[i]) continue;
        R->paint_clusters[m] = R->paint_clusters[i];
        flat[m] = flat[i];
        m++;
    }
    R->n_paint_clusters = m;
    for (int i = 0; i < m; i++) {
        if (!flat[i]) continue;
        nflat++;
        fz_irect r = kozou_irect_bleed(R->paint_clusters[i], KOZOU_LAYER_BLEED_PX, W, H);
        for (int y = r.y0; y < r.y1; y++)
            memcpy(bg_pix->samples + (size_t)y * bg_pix->stride + (size_t)r.x0 * bg_pix->n,
                   below->samples  + (size_t)y * below->stride  + (size_t)r.x0 * below->n,
                   (size_t)(r.x1 - r.x0) * (size_t)(bg_pix->n < below->n ? bg_pix->n : below->n));
    }
    if (getenv("KOZOU_KEEPTEXT_DEBUG"))
        fprintf(stderr, "[kozou keeptext] %d of %d cover cluster(s) over a flat background: not baked, kept as whole vector (%d widened)\n",
                nflat, m, next);
    if (nflat > 0) { pl->cluster_flat = flat; flat = NULL; }
    free(flat);
    free(gone);
}

/* paint_clusters[ci] の群: 1 = 覆いの下が平坦 (背景へ焼かず、字形クリップなし)、0 = それ以外 */
static int kozou_cluster_group(const KozouLayerPlan *pl, int ci)
{
    return (pl && pl->cluster_flat && pl->cluster_flat[ci]) ? 1 : 0;
}

static KozouLayerPlan *kozou_keeptext_plan_layers(
    fz_context *ctx, fz_page *render_page, fz_rect bounds,
    float dpi, int supersample_max, fz_pixmap *bg_pix)
{
    const char *env = getenv("KOZOU_KEEPTEXT_COVER");
    if (env && env[0] == '0') return NULL;
    if (!bg_pix || bg_pix->w <= 0 || bg_pix->h <= 0 || bg_pix->n < 3) return NULL;
    const char *lenv = getenv("KOZOU_KEEPTEXT_LAYERS");
    int want_layers = !(lenv && lenv[0] == '0');

    KozouLayerPlan *pl = (KozouLayerPlan *)calloc(1, sizeof(KozouLayerPlan));
    if (!pl) return NULL;
    fz_pixmap *below = NULL;
    fz_pixmap *cover = NULL;
    fz_var(below); fz_var(cover);

    fz_try(ctx) {
        KozouFit fit = kozou_fit_page_for_raster(bounds, dpi);
        KozouScale scale = fit.s;
        kozou_collect_partial_cover_regions(ctx, render_page, scale,
                                            bg_pix->w, bg_pix->h, want_layers, &pl->regions);
        if (pl->regions.sbits) {
            int seq0 = -1, seq1 = -1;
            below = kozou_render_page_filtered(ctx, render_page, bounds, dpi, supersample_max,
                                               pl->regions.sbits, pl->regions.nseq, 0, &seq0);
            cover = kozou_render_page_filtered(ctx, render_page, bounds, dpi, supersample_max,
                                               pl->regions.sbits, pl->regions.nseq, 1, &seq1);
            /* 数え方が記録側と一致しない、または大きさが合わないページは、層分割を
             * 諦めて全領域を従来のパッチにする。 */
            int ok = below && cover &&
                     seq0 == pl->regions.nseq && seq1 == pl->regions.nseq &&
                     below->w == bg_pix->w && below->h == bg_pix->h && below->n >= 3 &&
                     cover->w == bg_pix->w && cover->h == bg_pix->h && cover->n == 4;
            if (!ok) {
                for (int i = 0; i < pl->regions.n; i++) pl->regions.v[i].elig = 0;
                fz_warn(ctx, "compose_image_pdf_keep_text: layer split disabled for this page "
                             "(paint count mismatch: %d/%d vs %d)", seq0, seq1, pl->regions.nseq);
            } else if (pl->regions.n_paint_clusters <= 0) {
                /* 層分割の対象になる塗りが無かった (elig な領域が結局無かった) */
                for (int i = 0; i < pl->regions.n; i++) pl->regions.v[i].elig = 0;
            } else if (kozou_paint_clusters_too_large(
                           pl->regions.paint_clusters, pl->regions.n_paint_clusters,
                           bg_pix->w, bg_pix->h)) {
                /* 保険: 想定外の原因(未知のev取り違え等)で1クラスタが
                 * ページの大半を占めるほど巨大化した場合、そのまま覆い層に
                 * すると保持テキストの広い範囲を巻き込んでしまう。層分割を
                 * 諦めて全域を従来のマスク付きパッチ(狭い範囲だけを個別に
                 * 覆う、安全側)にフォールバックする。 */
                fz_warn(ctx, "compose_image_pdf_keep_text: paint cluster too large "
                             "relative to page, falling back to masked patches");
                for (int i = 0; i < pl->regions.n; i++) pl->regions.v[i].elig = 0;
            } else {
                /* 覆いの焼き込みの範囲 (ベクターの覆い層のとき)。
                 *   all    : 覆いを背景へ全て焼く。穴の中も、背景は元の描画 (覆い込み) のまま残す。
                 *            顔の上のキラキラなど、文字と顔の両方に被る覆いは、背景に焼いて顔を隠しつつ、
                 *            同じ覆いを文字の上にもベクターのまま重ねる (拡大しても文字がぼやけず、ジャギーが出ない)。
                 *            lopdf・hayro の実装と同じ考え方。半透明の覆いは、穴の中だけ二重に掛かる (穴は、
                 *            文字を隠している範囲に絞ってある)。
                 *   opaque : 穴の中は覆いを除いた下層にして、覆いの不透明な画素だけを焼く (cover_patch::bake_pixels)。
                 *   none   : 穴の中は覆いを除いた下層 (従来)。
                 * 環境変数 KOZOU_KEEPTEXT_BAKE=all|opaque|none。KOZOU_KEEPTEXT_BAKE_OPAQUE=1|0 (opaque|none) も可。
                 * 既定: ベクターの覆い層のとき all、classic のとき none。 */
                int bake_mode = kozou_keeptext_vector_cover_enabled() ? 2 : 0;
                {
                    const char *bm = getenv("KOZOU_KEEPTEXT_BAKE");
                    const char *be = getenv("KOZOU_KEEPTEXT_BAKE_OPAQUE");
                    if (bm && bm[0]) {
                        if (!strcmp(bm, "all")) bake_mode = 2;
                        else if (!strcmp(bm, "opaque")) bake_mode = 1;
                        else if (!strcmp(bm, "none") || !strcmp(bm, "0")) bake_mode = 0;
                    } else if (be && be[0]) {
                        bake_mode = (be[0] != '0') ? 1 : 0;
                    }
                }
                {
                    /* 覆いを背景に全て焼いたとき (all)、ベクターの覆いは、文字の字形の形でクリップして重ねる
                     * (kozou_keeptext_emit_vector_cover)。KOZOU_KEEPTEXT_GLYPH_CLIP=0 で、従来の矩形クリップ。 */
                    const char *ge = getenv("KOZOU_KEEPTEXT_GLYPH_CLIP");
                    pl->glyph_clip = (bake_mode == 2) && !(ge && ge[0] == '0');
                }
                /* 覆いの下が平坦なクラスタ (文字と平坦な背景にしか重なっていない覆い) は、背景へ焼かず、
                 * 字形クリップも掛けずに、全体をベクターで重ねる。KOZOU_KEEPTEXT_FLAT=0 で無効。 */
                if (bake_mode == 2 && cover->n == 4 && bg_pix->n >= 3 && below->n >= 3) {
                    const char *fe = getenv("KOZOU_KEEPTEXT_FLAT");
                    if (!(fe && fe[0] == '0'))
                        kozou_plan_flat_clusters(pl, bg_pix, below, cover);
                }
                if (bake_mode != 2) {
                    /* 背景の、覆い層に回す範囲 (paint_clusters) だけを BG_below に差し替える。 */
                    for (int i = 0; i < pl->regions.n_paint_clusters; i++) {
                        fz_irect r = kozou_irect_bleed(pl->regions.paint_clusters[i],
                                                       KOZOU_LAYER_BLEED_PX, bg_pix->w, bg_pix->h);
                        for (int y = r.y0; y < r.y1; y++)
                            memcpy(bg_pix->samples + (size_t)y * bg_pix->stride + (size_t)r.x0 * bg_pix->n,
                                   below->samples  + (size_t)y * below->stride  + (size_t)r.x0 * below->n,
                                   (size_t)(r.x1 - r.x0) * (size_t)(bg_pix->n < below->n ? bg_pix->n : below->n));
                    }
                }
                if (bake_mode == 1 && cover->n == 4 && bg_pix->n >= 3) {
                    /* lopdf・hayro の実装 (cover_patch::bake_pixels) と同じく、覆い層に残す覆いの、不透明な画素を、
                     * 背景へ焼き込む。半透明な画素は、焼くと二重に掛かって濃くなるので焼かない。 */
                    long baked = 0;
                    for (int i = 0; i < pl->regions.n_paint_clusters; i++) {
                        fz_irect r = kozou_irect_bleed(pl->regions.paint_clusters[i],
                                                       KOZOU_LAYER_BLEED_PX, bg_pix->w, bg_pix->h);
                        for (int y = r.y0; y < r.y1; y++) {
                            const unsigned char *cs = cover->samples + (size_t)y * cover->stride + (size_t)r.x0 * 4;
                            unsigned char *bs = bg_pix->samples + (size_t)y * bg_pix->stride + (size_t)r.x0 * bg_pix->n;
                            for (int x = r.x0; x < r.x1; x++, cs += 4, bs += bg_pix->n) {
                                int a = cs[3];
                                if (a < 255 - KOZOU_BAKE_TRANS_MAX) continue;
                                for (int c = 0; c < 3; c++) {
                                    /* 前乗算アルファの over 合成: 覆い + 下層 * (1 - a) */
                                    int v = (int)cs[c] + ((int)bs[c] * (255 - a) + 127) / 255;
                                    bs[c] = (unsigned char)(v > 255 ? 255 : v);
                                }
                                baked++;
                            }
                        }
                    }
                    if (getenv("KOZOU_KEEPTEXT_DEBUG"))
                        fprintf(stderr, "[kozou keeptext] baked %ld opaque cover px into the background\n", baked);
                } else if (bake_mode == 2 && getenv("KOZOU_KEEPTEXT_DEBUG")) {
                    fprintf(stderr, "[kozou keeptext] cover baked into the background (kept as the vector cover over the text, too)\n");
                }
                pl->cover_layer = cover;
                cover = NULL;
            }
        }
    }
    fz_always(ctx) {
        fz_drop_pixmap(ctx, below);
        fz_drop_pixmap(ctx, cover);
    }
    fz_catch(ctx) {
        kozou_layer_plan_free(ctx, pl);
        fz_rethrow(ctx);
    }
    return pl;
}

/* 層分割する領域の覆い層 (RGBA を、背景と同じ画素格子で切り出したもの) を PDF に追加し、
 * テキストの上に重ねる content 片を追記する。追加した枚数を返す。 */
/* 覆い画像のRGBのうち、アルファ0 (完全に透明) の画素は、見た目に影響しないが、
 * 黒(0)のままだと、後段で RGB が JPEG 圧縮されたとき、不透明部分 (例: 金色の星) との
 * 境で大きな色差のためリンギングが出て、縁や色がゆらぐ。透明画素のRGBを、近くの
 * 不透明画素の色で埋めて (色のにじませ)、圧縮に有利な滑らかな画像にする。
 * 不透明画素が全く無いときは何もしない。 */
#define KOZOU_BLEED_PASSES 12
static void kozou_bleed_transparent_rgb(
    unsigned char *rgb, int rgb_stride, const unsigned char *alpha, int tw, int th)
{
    size_t cells = (size_t)tw * (size_t)th;
    unsigned char *done = (unsigned char *)calloc(cells, 1);
    unsigned char *next = (unsigned char *)malloc(cells);
    if (!done || !next) { free(done); free(next); return; }
    unsigned long long sum[3] = {0, 0, 0};
    size_t nopaque = 0;
    for (size_t i = 0; i < cells; i++) {
        if (alpha[i]) {
            done[i] = 1; nopaque++;
            int y = (int)(i / (size_t)tw), x = (int)(i % (size_t)tw);
            for (int c = 0; c < 3; c++) sum[c] += rgb[(size_t)y * rgb_stride + (size_t)x * 3 + c];
        }
    }
    if (nopaque == 0) { free(done); free(next); return; }
    for (int pass = 0; pass < KOZOU_BLEED_PASSES; pass++) {
        memcpy(next, done, cells);
        int any = 0;
        for (int y = 0; y < th; y++) {
            for (int x = 0; x < tw; x++) {
                size_t i = (size_t)y * tw + x;
                if (done[i]) continue;
                unsigned int acc[3] = {0, 0, 0}; int n = 0;
                static const int dx4[4] = {-1, 1, 0, 0}, dy4[4] = {0, 0, -1, 1};
                for (int k = 0; k < 4; k++) {
                    int nx = x + dx4[k], ny = y + dy4[k];
                    if (nx < 0 || nx >= tw || ny < 0 || ny >= th) continue;
                    if (!done[(size_t)ny * tw + nx]) continue;
                    for (int c = 0; c < 3; c++) acc[c] += rgb[(size_t)ny * rgb_stride + (size_t)nx * 3 + c];
                    n++;
                }
                if (n) {
                    for (int c = 0; c < 3; c++)
                        rgb[(size_t)y * rgb_stride + (size_t)x * 3 + c] = (unsigned char)((acc[c] + n / 2) / n);
                    next[i] = 1; any = 1;
                }
            }
        }
        memcpy(done, next, cells);
        if (!any) break;
    }
    /* まだ埋まっていない (不透明部分から遠い) 画素は、不透明画素の平均色にする */
    unsigned char avg[3];
    for (int c = 0; c < 3; c++) avg[c] = (unsigned char)(sum[c] / nopaque);
    for (int y = 0; y < th; y++)
        for (int x = 0; x < tw; x++)
            if (!done[(size_t)y * tw + x])
                for (int c = 0; c < 3; c++) rgb[(size_t)y * rgb_stride + (size_t)x * 3 + c] = avg[c];
    free(done); free(next);
}

/* 隣接/近接する層分割領域を1枚の画像にまとめるためのクラスタ化。
 *
 * 個々の領域ごとに別々の画像で覆い層を出力すると、閲覧側によっては隣り合う
 * 画像の境界に、サブピクセルの丸め (拡大縮小や配置の補間) が原因の細い隙間
 * (背景の白が透けて見える「白い筋」) が出ることがある。1枚の連続した塗り
 * (例: 複数行の文字にまたがる帯) が、たまたま文字ごとに複数の領域に分かれて
 * いる場合に特に目立つ。近接する領域を1枚の画像にまとめ、画像同士の境界を
 * 減らすことでこれを避ける。 */
/* ------------------------------------------------------------------ */
/* 覆い層をベクター (元の部品のまま) で出力する                          */
/*                                                                     */
/* 従来の覆い層 (kozou_keeptext_emit_overlays) は、覆いを RGBA の画像に   */
/* 描いて重ねる。これだと、覆いが 144dpi 前後の画素に量子化され、拡大しても */
/* 鮮明にならず、画素格子と文字の位置のずれも出うる。lopdf・hayro の実装は */
/* 覆いを元の部品 (画像・図形) のまま文字層の上に残すので、拡大しても鮮明で */
/* 元と同じ合成になる。ここでは MuPDF の pdf_device (描画命令を PDF の内容   */
/* ストリームに書き出すデバイス) を使って、同じことを MuPDF の機能だけで行う。 */
/*                                                                     */
/*   元ページ --(フィルタデバイス: 覆い層に回す塗り S だけを通す)--> pdf_device */
/*                                                                     */
/* 生成した内容は Form XObject にして、背景の穴 (層分割する塗りの外接矩形)   */
/* の範囲にクリップして、テキストの上に重ねる。穴の外は、背景のラスタに      */
/* もともと同じ塗りが入っているので、二重に描かない (半透明の塗りが濃くなる  */
/* のを避ける)。                                                         */
/*                                                                     */
/* pdf_device は「全ての描画に対応しているとは限らない」(MuPDF の注意書き)    */
/* ので、失敗 (例外) したときは 0 を返し、呼び出し側が従来のラスタ覆いで    */
/* 出力する。設定 (kozou_keeptext_set_vector_cover) または環境変数          */
/* KOZOU_KEEPTEXT_VECTOR_COVER=0 でなければ使う (既定はベクター)。                  */
/* ------------------------------------------------------------------ */
/* -1 = 未設定 (環境変数 KOZOU_KEEPTEXT_VECTOR_COVER に従う)、0 = 使わない、1 = 使う */
static int kozou_g_vector_cover = -1;

void kozou_keeptext_set_vector_cover(int value)
{
    kozou_g_vector_cover = value;
}

static int kozou_keeptext_vector_cover_enabled(void)
{
    if (kozou_g_vector_cover >= 0) return kozou_g_vector_cover != 0;
    const char *e = getenv("KOZOU_KEEPTEXT_VECTOR_COVER");
    /* 未設定の既定は、ベクター (Rust 側 keeptext_mode::vector_cover の既定と同じ) */
    if (!e || !e[0]) return 1;
    return e[0] != '0';
}

/* 隠し直しパッチ (KzCov) に文字を焼き込まない (ソフトアルファ) か。
 * 環境変数 KOZOU_KEEPTEXT_SOFT_PATCH (1 | 0) があればそれに従い、なければ、ベクターの覆い層の設定に従う。 */
static int kozou_keeptext_soft_patch_enabled(void)
{
    const char *e = getenv("KOZOU_KEEPTEXT_SOFT_PATCH");
    if (e && e[0]) return e[0] != '0';
    return kozou_keeptext_vector_cover_enabled();
}

/* ------------------------------------------------------------------ */
/* 文字の字形の形のクリップ                                              */
/*                                                                     */
/* 背景の一枚画像に覆い (顔の上のキラキラなど) を全て焼いたうえで、文字の上にも同じ覆いを  */
/* ベクターのまま重ねると、半透明の覆いは、重ねた範囲の中だけ二重に掛かって濃くなり、      */
/* 範囲の縁に境目が見える。そこで、ベクターの覆いを、文字の字形の形でクリップして重ねる。    */
/* 文字のインクは不透明なので、インクの画素は「覆い over インク」= 元の見た目 (元は文字が   */
/* 覆いの下にあった) になり、インク以外の画素は、背景に焼いた覆いがそのまま見えるので、    */
/* 二重に掛かる画素も、境目もできない。インクの縁の画素だけが、わずかに二重に掛かる。      */
/* 字形の輪郭は、文字層の文字と同じフォントから取るので、拡大しても一致する。            */
/* ------------------------------------------------------------------ */
typedef struct {
    fz_device    base;
    fz_buffer   *buf;       /* PDF の経路命令 (デバイス座標 pt) を書く */
    const fz_rect *zones;   /* この範囲 (デバイス座標 pt) に触れる文字だけを集める */
    int          nzones;
    float        grow;      /* 字形をふくらませる量 (pt)。クリップの縁の食い違い対策 */
    int          count;     /* 集めた字形 (と矩形) の数 */
    fz_matrix    m;         /* 経路の変換 */
    float        ox, oy;    /* 経路を重ねる位置のずれ */
    float        cx, cy;    /* 現在点 (デバイス座標) */
    int          in_t3;     /* 1: Type3 の字形を流している間だけ。fill_path などは、それ以外 (ページ全体の走査) では無視する */
    int          clip_depth;/* Type3 の字形の中の、クリップの深さ (クリップの中の塗りは、クリップの形で代える) */
} KozouGlyphClipDevice;

static void kozou_gc_pt(KozouGlyphClipDevice *d, float x, float y, float *ox, float *oy)
{
    fz_point p = fz_transform_point(fz_make_point(x, y), d->m);
    *ox = p.x + d->ox;
    *oy = p.y + d->oy;
}
static void kozou_gc_moveto(fz_context *ctx, void *arg, float x, float y)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)arg;
    float px, py; kozou_gc_pt(d, x, y, &px, &py);
    d->cx = px; d->cy = py;
    fz_append_printf(ctx, d->buf, "%g %g m\n", (double)px, (double)py);
}
static void kozou_gc_lineto(fz_context *ctx, void *arg, float x, float y)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)arg;
    float px, py; kozou_gc_pt(d, x, y, &px, &py);
    d->cx = px; d->cy = py;
    fz_append_printf(ctx, d->buf, "%g %g l\n", (double)px, (double)py);
}
static void kozou_gc_cubic(fz_context *ctx, KozouGlyphClipDevice *d,
                           float x1, float y1, float x2, float y2, float x3, float y3)
{
    fz_append_printf(ctx, d->buf, "%g %g %g %g %g %g c\n",
                     (double)x1, (double)y1, (double)x2, (double)y2, (double)x3, (double)y3);
    d->cx = x3; d->cy = y3;
}
static void kozou_gc_curveto(fz_context *ctx, void *arg,
                             float x1, float y1, float x2, float y2, float x3, float y3)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)arg;
    float a, b, c, e, f, g;
    kozou_gc_pt(d, x1, y1, &a, &b);
    kozou_gc_pt(d, x2, y2, &c, &e);
    kozou_gc_pt(d, x3, y3, &f, &g);
    kozou_gc_cubic(ctx, d, a, b, c, e, f, g);
}
static void kozou_gc_quadto(fz_context *ctx, void *arg, float x1, float y1, float x2, float y2)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)arg;
    float qx, qy, ex, ey;
    kozou_gc_pt(d, x1, y1, &qx, &qy);
    kozou_gc_pt(d, x2, y2, &ex, &ey);
    /* 2 次ベジェを 3 次に直す */
    kozou_gc_cubic(ctx, d,
                   d->cx + (qx - d->cx) * 2.0f / 3.0f, d->cy + (qy - d->cy) * 2.0f / 3.0f,
                   ex + (qx - ex) * 2.0f / 3.0f,       ey + (qy - ey) * 2.0f / 3.0f,
                   ex, ey);
}
static void kozou_gc_curvetov(fz_context *ctx, void *arg, float x2, float y2, float x3, float y3)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)arg;
    float c, e, f, g;
    kozou_gc_pt(d, x2, y2, &c, &e);
    kozou_gc_pt(d, x3, y3, &f, &g);
    kozou_gc_cubic(ctx, d, d->cx, d->cy, c, e, f, g);
}
static void kozou_gc_curvetoy(fz_context *ctx, void *arg, float x1, float y1, float x3, float y3)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)arg;
    float a, b, f, g;
    kozou_gc_pt(d, x1, y1, &a, &b);
    kozou_gc_pt(d, x3, y3, &f, &g);
    kozou_gc_cubic(ctx, d, a, b, f, g, f, g);
}
static void kozou_gc_closepath(fz_context *ctx, void *arg)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)arg;
    fz_append_string(ctx, d->buf, "h\n");
}

/* 経路を、変換 m で、経路命令にして書く。少しふくらませる (r = grow + extra pt) ため、そのままの 1 つと、
 * 上下左右に r だけずらした 4 つを重ねる (経路は nonzero で塗る / クリップするので、同じ向きの重ね合わせは
 * 和集合になる)。斜めを加えた 8 方向 (9 つ) にしないのは、PDF のサイズが字形のパスの数に比例して増えるため
 * (斜めの食い違いは 0.1 画素ほどで見た目に出ない)。extra は、縁取り (stroke) の線幅の半分
 * (文字の白い縁取りなど、字形より外にはみ出すインク)。 */
static void kozou_gc_add_path(fz_context *ctx, KozouGlyphClipDevice *d, const fz_path *path,
                              fz_matrix m, float extra)
{
    fz_path_walker walker = {
        kozou_gc_moveto, kozou_gc_lineto, kozou_gc_curveto, kozou_gc_closepath,
        kozou_gc_quadto, kozou_gc_curvetov, kozou_gc_curvetoy
    };
    static const float dir[4][2] = {
        { 1.0f, 0.0f }, { 0.0f, 1.0f }, { -1.0f, 0.0f }, { 0.0f, -1.0f }
    };
    float r = d->grow + extra;
    d->m = m;
    d->ox = 0; d->oy = 0;
    fz_walk_path(ctx, path, &walker, d);
    if (r > 0) {
        for (int k = 0; k < 4; k++) {
            d->ox = dir[k][0] * r;
            d->oy = dir[k][1] * r;
            fz_walk_path(ctx, path, &walker, d);
        }
    }
    d->ox = 0; d->oy = 0;
    d->count++;
}

/* 変換 m の単位正方形 (画像・画像マスクの範囲) を、経路命令にして書く */
static void kozou_gc_add_unit_square(fz_context *ctx, KozouGlyphClipDevice *d, fz_matrix m)
{
    static const float q[4][2] = { { 0, 0 }, { 1, 0 }, { 1, 1 }, { 0, 1 } };
    for (int i = 0; i < 4; i++) {
        fz_point p = fz_transform_point(fz_make_point(q[i][0], q[i][1]), m);
        fz_append_printf(ctx, d->buf, "%g %g %c\n", (double)p.x, (double)p.y, i == 0 ? 'm' : 'l');
    }
    fz_append_string(ctx, d->buf, "h\n");
    d->count++;
}

static float kozou_gc_matrix_scale(fz_matrix m)
{
    float det = m.a * m.d - m.b * m.c;
    return sqrtf(det < 0 ? -det : det);
}

/* Type3 フォントの字形 (fz_run_t3_glyph が、字形の描画を、このデバイスに流す) の、塗り・縁取り・画像マスク・クリップ。
 * ページ全体の走査 (fz_run_page) でも、同じ回調が呼ばれるので、in_t3 のとき (字形を流している間) だけ使う。
 * 字形の手続きが「字形の形でクリップして、広い矩形を塗る」作りのとき (Canva の縁取りなど) は、クリップの形を
 * 集め、そのクリップの中の塗りは無視する (広い矩形を、クリップの形と取り違えない)。 */
static void kozou_glyphclip_fill_path(fz_context *ctx, fz_device *dev_, const fz_path *path, int even_odd,
                                      fz_matrix ctm, fz_colorspace *cs, const float *color, float alpha,
                                      fz_color_params cp)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)even_odd; (void)cs; (void)color; (void)alpha; (void)cp;
    if (!d->in_t3 || d->clip_depth > 0) return;
    kozou_gc_add_path(ctx, d, path, ctm, 0.0f);
}
static void kozou_glyphclip_stroke_path(fz_context *ctx, fz_device *dev_, const fz_path *path,
                                        const fz_stroke_state *stroke, fz_matrix ctm,
                                        fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)cs; (void)color; (void)alpha; (void)cp;
    if (!d->in_t3 || d->clip_depth > 0) return;
    kozou_gc_add_path(ctx, d, path, ctm,
                      stroke ? stroke->linewidth * kozou_gc_matrix_scale(ctm) * 0.5f : 0.0f);
}
static void kozou_glyphclip_fill_image(fz_context *ctx, fz_device *dev_, fz_image *img, fz_matrix ctm,
                                       float alpha, fz_color_params cp)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)img; (void)alpha; (void)cp;
    if (!d->in_t3 || d->clip_depth > 0) return;
    kozou_gc_add_unit_square(ctx, d, ctm);
}
static void kozou_glyphclip_fill_image_mask(fz_context *ctx, fz_device *dev_, fz_image *img, fz_matrix ctm,
                                            fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)img; (void)cs; (void)color; (void)alpha; (void)cp;
    if (!d->in_t3 || d->clip_depth > 0) return;
    kozou_gc_add_unit_square(ctx, d, ctm);
}
static void kozou_glyphclip_clip_path(fz_context *ctx, fz_device *dev_, const fz_path *path, int even_odd,
                                      fz_matrix ctm, fz_rect scissor)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)even_odd; (void)scissor;
    if (!d->in_t3) return;
    if (d->clip_depth == 0) kozou_gc_add_path(ctx, d, path, ctm, 0.0f);
    d->clip_depth++;
}
static void kozou_glyphclip_clip_stroke_path(fz_context *ctx, fz_device *dev_, const fz_path *path,
                                             const fz_stroke_state *stroke, fz_matrix ctm, fz_rect scissor)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)scissor;
    if (!d->in_t3) return;
    if (d->clip_depth == 0)
        kozou_gc_add_path(ctx, d, path, ctm,
                          stroke ? stroke->linewidth * kozou_gc_matrix_scale(ctm) * 0.5f : 0.0f);
    d->clip_depth++;
}
static void kozou_glyphclip_clip_image_mask(fz_context *ctx, fz_device *dev_, fz_image *img, fz_matrix ctm,
                                            fz_rect scissor)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)img; (void)scissor;
    if (!d->in_t3) return;
    if (d->clip_depth == 0) kozou_gc_add_unit_square(ctx, d, ctm);
    d->clip_depth++;
}
static void kozou_glyphclip_pop_clip(fz_context *ctx, fz_device *dev_)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    (void)ctx;
    if (d->in_t3 && d->clip_depth > 0) d->clip_depth--;
}

/* stroke_width: 縁取りの線幅 (ユーザー空間)。0 なら塗り */
/* 矩形 b (デバイス座標 pt) が、集める範囲 (zones) のどれかに触れるか */
static int kozou_gc_hits_zone(const KozouGlyphClipDevice *d, fz_rect b)
{
    for (int i = 0; i < d->nzones; i++) {
        const fz_rect *z = &d->zones[i];
        if (b.x0 < z->x1 && z->x0 < b.x1 && b.y0 < z->y1 && z->y0 < b.y1) return 1;
    }
    return 0;
}

static void kozou_glyphclip_text(fz_context *ctx, fz_device *dev_, const fz_text *text, fz_matrix ctm,
                                 float stroke_width)
{
    KozouGlyphClipDevice *d = (KozouGlyphClipDevice *)dev_;
    fz_rect b = fz_bound_text(ctx, text, NULL, ctm);
    if (!kozou_gc_hits_zone(d, b)) return;

    float extra = stroke_width * kozou_gc_matrix_scale(ctm) * 0.5f;

    for (fz_text_span *span = text->head; span; span = span->next) {
        int t3 = span->font && fz_font_t3_procs(ctx, span->font);
        if (!span->font) {
            /* フォントがない: 文字列の外接矩形で代える */
            fz_append_printf(ctx, d->buf, "%g %g %g %g re\n",
                             (double)b.x0, (double)b.y0, (double)(b.x1 - b.x0), (double)(b.y1 - b.y0));
            d->count++;
            continue;
        }
        for (int i = 0; i < span->len; i++) {
            int gid = span->items[i].gid;
            if (gid < 0) continue;
            fz_matrix tm = span->trm;
            tm.e = span->items[i].x;
            tm.f = span->items[i].y;
            /* 範囲に触れる字形だけを集める (文字列全体ではなく 1 字ずつ判定する。長い行の 1 字だけが範囲に
             * 掛かるときに、行の全字形を入れて、パスが何倍にもなるのを避ける)。縁取りの線幅と
             * ふくらみの分だけ、字形の外接矩形を広げて判定する。 */
            {
                fz_rect gbb = fz_bound_glyph(ctx, span->font, gid, fz_concat(tm, ctm));
                float pad = extra + d->grow + 0.5f;
                gbb.x0 -= pad; gbb.y0 -= pad; gbb.x1 += pad; gbb.y1 += pad;
                if (!kozou_gc_hits_zone(d, gbb)) continue;
            }
            if (t3) {
                /* Type3 (Canva の白い縁取りの字形など) は、字形の描画を、このデバイスに流して、塗りの形を集める。
                 * 流せなかったときは、その字形の外接矩形で代える。 */
                d->in_t3 = 1;
                d->clip_depth = 0;
                fz_try(ctx)
                    fz_run_t3_glyph(ctx, span->font, gid, fz_concat(tm, ctm), dev_);
                fz_catch(ctx) {
                    fz_rect gb = fz_bound_glyph(ctx, span->font, gid, fz_concat(tm, ctm));
                    fz_append_printf(ctx, d->buf, "%g %g %g %g re\n",
                                     (double)gb.x0, (double)gb.y0, (double)(gb.x1 - gb.x0), (double)(gb.y1 - gb.y0));
                    d->count++;
                }
                d->in_t3 = 0;
                d->clip_depth = 0;
                continue;
            }
            fz_path *path = fz_outline_glyph(ctx, span->font, gid, tm);
            if (!path) continue;
            fz_try(ctx)
                kozou_gc_add_path(ctx, d, path, ctm, extra);
            fz_always(ctx)
                fz_drop_path(ctx, path);
            fz_catch(ctx)
                fz_rethrow(ctx);
        }
    }
}
static void kozou_glyphclip_fill_text(fz_context *ctx, fz_device *dev, const fz_text *text, fz_matrix ctm,
                                      fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    (void)cs; (void)color; (void)alpha; (void)cp;
    kozou_glyphclip_text(ctx, dev, text, ctm, 0.0f);
}
static void kozou_glyphclip_stroke_text(fz_context *ctx, fz_device *dev, const fz_text *text,
                                        const fz_stroke_state *stroke, fz_matrix ctm,
                                        fz_colorspace *cs, const float *color, float alpha, fz_color_params cp)
{
    (void)cs; (void)color; (void)alpha; (void)cp;
    kozou_glyphclip_text(ctx, dev, text, ctm, stroke ? stroke->linewidth : 0.0f);
}

static fz_device *kozou_new_glyphclip_device(fz_context *ctx, fz_buffer *buf,
                                             const fz_rect *zones, int nzones, float grow)
{
    KozouGlyphClipDevice *d = fz_new_derived_device(ctx, KozouGlyphClipDevice);
    d->base.fill_text   = kozou_glyphclip_fill_text;
    d->base.stroke_text = kozou_glyphclip_stroke_text;
    d->base.fill_path   = kozou_glyphclip_fill_path;   /* Type3 の字形 (fz_run_t3_glyph) 用 */
    d->base.stroke_path = kozou_glyphclip_stroke_path;
    d->base.fill_image  = kozou_glyphclip_fill_image;
    d->base.fill_image_mask = kozou_glyphclip_fill_image_mask;
    d->base.clip_path   = kozou_glyphclip_clip_path;
    d->base.clip_stroke_path = kozou_glyphclip_clip_stroke_path;
    d->base.clip_image_mask  = kozou_glyphclip_clip_image_mask;
    d->base.pop_clip    = kozou_glyphclip_pop_clip;
    d->buf = buf;
    d->zones = zones;
    d->nzones = nzones;
    d->grow = grow;
    return (fz_device *)d;
}

static int kozou_keeptext_emit_vector_cover(
    fz_context *ctx, pdf_document *dst, fz_page *render_page, fz_rect bounds,
    KozouScale scale, const KozouLayerPlan *pl, int page_index,
    int W, int H, float mb_x0, float mb_y0,
    pdf_obj *xobj_dict, fz_buffer *content_out, int group)
{
    /* group: 0 = 覆いの下が平坦でないクラスタ (背景へ焼き、字形クリップ)、
     *        1 = 平坦なクラスタ (背景へ焼かず、字形クリップなしで、全体をベクターのまま重ねる) */
    if (!pl || !pl->cover_layer || !pl->regions.sbits || pl->regions.nseq <= 0 ||
        pl->regions.n_paint_clusters <= 0)
        return 0;

    pdf_obj   *res  = NULL;
    fz_buffer *buf  = NULL;
    fz_device *pdev = NULL;
    fz_device *fdev = NULL;
    pdf_obj   *form = NULL;
    int        added = 0;
    fz_var(res); fz_var(buf); fz_var(pdev); fz_var(fdev); fz_var(form); fz_var(added);

    fz_try(ctx) {
        /* pdf_page_write の変換 (デバイス座標 = 左上原点・y 下向き → PDF の y 上向き) の
         * 内容ができる。ページの範囲は bounds (原点 0,0 を想定)。 */
        pdev = pdf_page_write(ctx, dst, bounds, &res, &buf);

        /* 背景の穴と同じ範囲 (層分割する塗りの外接矩形 + 縁取り) にクリップする。
         * 内容ストリームの先頭 (pdf_page_write の cm の直後) に、デバイス座標 (pt) で書く。
         * pdf_device 自身の q/Q は釣り合っているので、このクリップは最後まで残る。 */
        for (int ci = 0; ci < pl->regions.n_paint_clusters; ci++) {
            if (kozou_cluster_group(pl, ci) != group) continue;
            fz_irect r = kozou_irect_bleed(pl->regions.paint_clusters[ci],
                                           KOZOU_LAYER_BLEED_PX, W, H);
            if (r.x1 <= r.x0 || r.y1 <= r.y0) continue;
            fz_append_printf(ctx, buf, "%g %g %g %g re\n",
                             (double)r.x0 / (double)scale.x, (double)r.y0 / (double)scale.y,
                             (double)(r.x1 - r.x0) / (double)scale.x,
                             (double)(r.y1 - r.y0) / (double)scale.y);
        }
        fz_append_string(ctx, buf, "W n\n");

        /* 覆いを背景に全て焼いたとき (glyph_clip) は、さらに、文字の字形の形にクリップする
         * (上の「文字の字形の形のクリップ」の説明を参照)。集められなければ、矩形クリップのまま。 */
        if (pl->glyph_clip && group == 0) {
            fz_rect *zones = (fz_rect *)malloc(sizeof(fz_rect) * (size_t)pl->regions.n_paint_clusters);
            fz_buffer *gbuf = NULL;
            fz_device *gdev = NULL;
            fz_var(gbuf); fz_var(gdev);
            if (zones) {
                int nz = 0;
                for (int ci = 0; ci < pl->regions.n_paint_clusters; ci++) {
                    if (kozou_cluster_group(pl, ci) != group) continue;
                    fz_irect r = kozou_irect_bleed(pl->regions.paint_clusters[ci],
                                                   KOZOU_LAYER_BLEED_PX, W, H);
                    if (r.x1 <= r.x0 || r.y1 <= r.y0) continue;
                    zones[nz++] = fz_make_rect((float)r.x0 / scale.x, (float)r.y0 / scale.y,
                                               (float)r.x1 / scale.x, (float)r.y1 / scale.y);
                }
                fz_try(ctx) {
                    gbuf = fz_new_buffer(ctx, 4096);
                    /* 字形を 0.25 画素ぶん (デバイス座標 pt) ふくらませる */
                    gdev = kozou_new_glyphclip_device(ctx, gbuf, zones, nz, 0.25f / scale.x);
                    fz_run_page(ctx, render_page, gdev, fz_identity, NULL);
                    fz_close_device(ctx, gdev);
                    if (((KozouGlyphClipDevice *)gdev)->count > 0) {
                        fz_append_buffer(ctx, buf, gbuf);
                        fz_append_string(ctx, buf, "W n\n");
                        if (getenv("KOZOU_KEEPTEXT_DEBUG"))
                            fprintf(stderr, "[kozou keeptext] vector cover clipped to %d glyph outline(s)\n",
                                    ((KozouGlyphClipDevice *)gdev)->count);
                    }
                }
                fz_always(ctx) {
                    fz_drop_device(ctx, gdev);
                    fz_drop_buffer(ctx, gbuf);
                }
                fz_catch(ctx) {
                    fz_warn(ctx, "compose_image_pdf_keep_text: glyph clip failed (%s), using rect clip",
                            fz_caught_message(ctx));
                }
                free(zones);
            }
        }

        /* 層分割する塗り S だけを通す (mode 1)。クリップ・グループ・マスクは常に転送する。
         * 描画の数え方は、背景・覆い層のラスタ描画 (kozou_render_page_filtered) と同じ。 */
        fdev = kozou_new_filter_device(ctx, pdev, pl->regions.sbits, pl->regions.nseq, 1);
        pdev = NULL; /* fdev が所有 */
        fz_run_page(ctx, render_page, fdev, fz_identity, NULL);
        fz_close_device(ctx, fdev);
        if (((KozouFilterDevice *)fdev)->vec_unsupported)
            fz_throw(ctx, FZ_ERROR_GENERIC,
                     "pdf_device cannot reproduce image masks / non-normal transparency groups");

        /* ページ全体の大きさの Form XObject にして、背景と同じ位置 (ページの左下) に置く。
         * 背景は上端をページの上端にそろえて置くので、ページの高さのフォームも上端がそろう。 */
        fz_rect bbox = fz_make_rect(0, 0, bounds.x1 - bounds.x0, bounds.y1 - bounds.y0);
        form = pdf_new_xobject(ctx, dst, bbox, fz_identity, res, buf);
        char name[64];
        snprintf(name, sizeof(name), group ? "KzVCovF%d" : "KzVCov%d", page_index);
        pdf_dict_puts(ctx, xobj_dict, name, form);
        fz_append_printf(ctx, content_out,
            "q\n1 0 0 1 %.4f %.4f cm\n/%s Do\nQ\n", (double)mb_x0, (double)mb_y0, name);
        added = 1;
    }
    fz_always(ctx) {
        fz_drop_device(ctx, fdev);
        fz_drop_device(ctx, pdev);
        pdf_drop_obj(ctx, form);
        pdf_drop_obj(ctx, res);
        fz_drop_buffer(ctx, buf);
    }
    fz_catch(ctx) {
        fz_warn(ctx, "compose_image_pdf_keep_text: vector cover failed (%s), using raster cover",
                fz_caught_message(ctx));
        added = 0;
    }
    return added;
}

static int kozou_keeptext_emit_overlays(
    fz_context *ctx, pdf_document *dst, const KozouLayerPlan *pl, int page_index,
    int W, int H, float mb_x0, float mb_y0, float pw_pt, float ph_pt,
    pdf_obj *xobj_dict, fz_buffer *content_out, int group)
{
    /* group: -1 = 全てのクラスタ、0 / 1 = kozou_cluster_group がその値のクラスタだけ */
    int added = 0;
    const fz_pixmap *C = pl ? pl->cover_layer : NULL;
    if (!C) return 0;

    /* 覆い層の各枚数は、背景の穴と同じ paint_clusters (塗り自体の外接矩形を
     * まとめたクラスタ) を使う。plan_layers 側の背景差し替えと必ず同じ範囲に
     * なるようにするため。 */
    for (int ci = 0; ci < pl->regions.n_paint_clusters; ci++) {
        if (group >= 0 && kozou_cluster_group(pl, ci) != group) continue;
        fz_irect r = kozou_irect_bleed(pl->regions.paint_clusters[ci],
                                       KOZOU_LAYER_BLEED_PX, C->w, C->h);
        /* 覆い層の画像は、アルファが0でない画素だけに切り詰めず、背景側で差し替えた
         * 穴 (クラスタの矩形そのもの) と全く同じ範囲にする。切り詰めると、背景の
         * 穴の縁 (差し替えで生じた鋭い境界) が JPEG 圧縮のリンギング (縁のにじみ) を
         * 起こした場合に、その縁が覆い層でちょうど覆われず、白い筋として見えて
         * しまう。穴と覆い層を常に同じ範囲にすることで、縁のにじみは必ず覆い層の
         * 下に隠れる (アルファ0の画素は、覆い層自身が透明なので背景がそのまま
         * 透けるだけで、見た目には影響しない)。 */
        fz_irect t = r;
        if (t.x1 <= t.x0 || t.y1 <= t.y0) continue;
        int tw = t.x1 - t.x0, th = t.y1 - t.y0;

        fz_pixmap *rgb  = NULL;
        fz_buffer *mbuf = NULL;
        fz_var(rgb); fz_var(mbuf);
        fz_try(ctx) {
            fz_irect pb = { 0, 0, tw, th };
            rgb  = fz_new_pixmap_with_bbox(ctx, fz_device_rgb(ctx), pb, NULL, 0);
            mbuf = fz_new_buffer(ctx, (size_t)tw * (size_t)th);
            for (int y = 0; y < th; y++) {
                const unsigned char *crow = C->samples + (size_t)(t.y0 + y) * C->stride +
                                            (size_t)t.x0 * 4;
                unsigned char *drow = rgb->samples + (size_t)y * rgb->stride;
                unsigned char *arow = (unsigned char *)malloc((size_t)tw);
                if (!arow) fz_throw(ctx, FZ_ERROR_GENERIC, "overlay: out of memory");
                for (int x = 0; x < tw; x++) {
                    int a = crow[x * 4 + 3];
                    arow[x] = (unsigned char)a;
                    for (int c = 0; c < 3; c++) {
                        /* 前乗算 -> 非前乗算 (丸め付き) */
                        int v = a ? ((int)crow[x * 4 + c] * 255 + a / 2) / a : 0;
                        drow[x * 3 + c] = (unsigned char)(v > 255 ? 255 : v);
                    }
                }
                fz_try(ctx) fz_append_data(ctx, mbuf, arow, (size_t)tw);
                fz_always(ctx) free(arow);
                fz_catch(ctx) fz_rethrow(ctx);
            }
            {
                unsigned char *mdata = NULL;
                size_t mlen = fz_buffer_storage(ctx, mbuf, &mdata);
                if (mdata && mlen >= (size_t)tw * (size_t)th)
                    kozou_bleed_transparent_rgb(rgb->samples, (int)rgb->stride, mdata, tw, th);
            }
            char name[64];
            snprintf(name, sizeof(name), "KzOv%d_%d", page_index, added);
            kozou_emit_masked_image(ctx, dst, rgb, mbuf, tw, th, t, W, H,
                                    mb_x0, mb_y0, pw_pt, ph_pt, name, xobj_dict, content_out);
            added++;
        }
        fz_always(ctx) {
            fz_drop_buffer(ctx, mbuf);
            fz_drop_pixmap(ctx, rgb);
        }
        fz_catch(ctx) {
            fz_rethrow(ctx);
        }
    }
    return added;
}

static int kozou_keeptext_add_partial_covers(
    fz_context *ctx, pdf_document *dst, fz_page *render_page, fz_rect bounds,
    float dpi, int supersample_max, int page_index,
    fz_pixmap *nt_pix, fz_image *bg_image,
    float mb_x0, float mb_y0, float pw_pt, float ph_pt,
    pdf_obj *xobj_dict, fz_buffer *content_out, KozouLayerPlan *plan)
{
    const char *env = getenv("KOZOU_KEEPTEXT_COVER");
    if (env && env[0] == '0') return 0;
    if (!nt_pix || nt_pix->w <= 0 || nt_pix->h <= 0 || nt_pix->n < 3) return 0;

    /* plan があれば、領域収集と層分割の判定は済んでいる (背景も差し替え済み)。
     * なければ (層分割を使わない経路) ここで収集する。 */
    KozouCoverRegionList own_regions;
    memset(&own_regions, 0, sizeof(own_regions));
    KozouCoverRegionList *regions = plan ? &plan->regions : &own_regions;
    fz_pixmap *full  = NULL;
    fz_pixmap *dec   = NULL;
    fz_pixmap *layer = NULL;
    int added = 0;

    fz_var(full);
    fz_var(dec);
    fz_var(layer);
    fz_var(added);

    fz_try(ctx) {
        KozouFit fit = kozou_fit_page_for_raster(bounds, dpi);
        KozouScale scale = fit.s;
        if (!plan)
            kozou_collect_partial_cover_regions(ctx, render_page, scale,
                                                nt_pix->w, nt_pix->h, 0, &own_regions);
        else {
            /* 層分割する領域: 覆いをテキストの上に重ねる。ベクター (元の部品のまま) を試し、
             * 使わない設定・失敗したときは、従来の覆い層 (RGBA の画像) */
            /* 覆いの下が平坦なクラスタ (group 1) と、それ以外 (group 0) は、別の Form にする。
             * クラスタ同士は離れている (広げたときも、平坦でないクラスタには触れない) ので、重ねる順は影響しない。
             * ベクターが失敗した群だけ、従来の覆い層 (RGBA の画像) にする */
            for (int g = 0; g < 2; g++) {
                int has = 0;
                for (int ci = 0; ci < plan->regions.n_paint_clusters; ci++)
                    if (kozou_cluster_group(plan, ci) == g) { has = 1; break; }
                if (!has) continue;
                int vec = 0;
                if (kozou_keeptext_vector_cover_enabled())
                    vec = kozou_keeptext_emit_vector_cover(
                        ctx, dst, render_page, bounds, scale, plan, page_index,
                        nt_pix->w, nt_pix->h, mb_x0, mb_y0, xobj_dict, content_out, g);
                if (vec)
                    added += vec;
                else
                    added += kozou_keeptext_emit_overlays(
                        ctx, dst, plan, page_index, nt_pix->w, nt_pix->h,
                        mb_x0, mb_y0, pw_pt, ph_pt, xobj_dict, content_out, g);
            }
        }

        int n_old = 0;
        for (int i = 0; i < regions->n; i++) if (!regions->v[i].elig) n_old++;
        if (n_old > 0) {

            /* 元ページの全描画 (テキスト込み)。背景と同じ ctm/サイズ/
             * スーパーサンプリング設定で描くので、同一の画素格子になる。 */
            /* 文字は輪郭で描く (パッチに焼き込む文字の位置を、ビューアが描く
             * ベクターの文字に合わせるため。kozou_exact_fill_text のコメント参照)。 */
            full = kozou_render_page_to_pixmap_fit_ex(ctx, render_page, bounds, dpi,
                                                      supersample_max, 0, 1,
                                                      kozou_fit_page_for_raster(bounds, dpi),
                                                      NULL, NULL);
            if (full->w != nt_pix->w || full->h != nt_pix->h || full->n < 3)
                fz_throw(ctx, FZ_ERROR_GENERIC, "cover: render size mismatch");

            /* 出力PDF側のテキストレイヤー。取得できなければ layer=NULL の
             * ままにして、不透明な覆いだけを対象とするフォールバックに
             * する (半透明の覆いは対象外になる)。 */
            {
                pdf_page *cmp = NULL;
                fz_var(cmp);
                fz_try(ctx) {
                    int npg = pdf_count_pages(ctx, dst);
                    if (npg > 0) {
                        int mult = kozou_compute_supersample_mult(
                            dpi, supersample_max,
                            (float)nt_pix->w, (float)nt_pix->h);
                        cmp = pdf_load_page(ctx, dst, npg - 1);
                        layer = kozou_render_text_layer_rgba(
                            ctx, (fz_page *)cmp, fz_scale(scale.x, scale.y),
                            nt_pix->w, nt_pix->h, mult);
                        if (layer->w != nt_pix->w || layer->h != nt_pix->h || layer->n != 4) {
                            fz_drop_pixmap(ctx, layer);
                            layer = NULL;
                        }
                    }
                }
                fz_always(ctx) {
                    if (cmp) fz_drop_page(ctx, (fz_page *)cmp);
                }
                fz_catch(ctx) {
                    fz_warn(ctx, "compose_image_pdf_keep_text: page %d: text layer "
                                 "render failed, cover patches limited to opaque "
                                 "overlays: %s", page_index, fz_caught_message(ctx));
                    layer = NULL;
                }
            }

            /* 実際に埋め込まれる背景画像を復号して、パッチの土台にする
             * (JPEGの場合、圧縮後の見た目と一致させるため)。復号結果の
             * 大きさが合わない場合は圧縮前の nt_pix で代用する。 */
            dec = fz_get_pixmap_from_image(ctx, bg_image, NULL, NULL, NULL, NULL);
            const fz_pixmap *srcpx = dec;
            if (!srcpx || srcpx->w != nt_pix->w || srcpx->h != nt_pix->h || srcpx->n < 1)
                srcpx = nt_pix;

            /* ソフトアルファのとき、パッチの画素は背景そのまま (文字を焼き込まない)。文字の見え方は、
             * パッチの不透明度 (マスク) で、文字層の文字を隠す量として表す。 */
            int soft_patch = kozou_keeptext_soft_patch_enabled() && layer != NULL;
            for (int k = 0; k < regions->n; k++) {
                if (regions->v[k].elig) continue; /* 層分割で再現済み */
                fz_irect r = regions->v[k].r;
                unsigned char *mask = NULL;
                fz_irect tight;
                long cnt = kozou_cover_compute_mask(
                    full, nt_pix, layer, r,
                    kozou_cover_dilate_px(regions->v[k].em, kozou_scale_mean(scale)),
                    soft_patch && layer ? 1 : 0, &mask, &tight);
                if (cnt <= 0 || !mask) continue;

                int rw = r.x1 - r.x0;
                int tw = tight.x1 - tight.x0, th = tight.y1 - tight.y0;

                fz_pixmap *rgb   = NULL;
                fz_buffer *mbuf  = NULL;
                fz_var(rgb); fz_var(mbuf);

                fz_try(ctx) {
                    fz_irect pb = { 0, 0, tw, th };
                    rgb  = fz_new_pixmap_with_bbox(ctx, fz_device_rgb(ctx),  pb, NULL, 0);
                    mbuf = fz_new_buffer(ctx, (size_t)tw * (size_t)th);
                    for (int y = 0; y < th; y++) {
                        int py = tight.y0 + y;
                        unsigned char *drow = rgb->samples  + (size_t)y * rgb->stride;
                        const unsigned char *srow = srcpx->samples +
                            (size_t)py * srcpx->stride + (size_t)tight.x0 * srcpx->n;
                        const unsigned char *frow = full->samples +
                            (size_t)py * full->stride + (size_t)tight.x0 * full->n;
                        const unsigned char *nrow = nt_pix->samples +
                            (size_t)py * nt_pix->stride + (size_t)tight.x0 * nt_pix->n;
                        const unsigned char *kmask = mask +
                            (size_t)(py - r.y0) * (size_t)rw + (size_t)(tight.x0 - r.x0);
                        for (int x = 0; x < tw; x++) {
                            const unsigned char *s = srow + (size_t)x * srcpx->n;
                            const unsigned char *f = frow + (size_t)x * full->n;
                            const unsigned char *n0 = nrow + (size_t)x * nt_pix->n;
                            for (int c = 0; c < 3; c++) {
                                /* パッチ画素 = 背景(実際に埋め込む画像の画素) +
                                 * 元の見た目でテキストが与えていた変化分。
                                 * 不透明な物に隠れていた文字では変化分が0なので、
                                 * 背景と完全に同じ画素になる。半透明の物越しに
                                 * 薄く見えていた文字では、その薄い見え方になる。 */
                                int base = (srcpx->n >= 3) ? s[c] : s[0];
                                int v = soft_patch ? base : base + ((int)f[c] - (int)n0[c]);
                                drow[x * 3 + c] = (unsigned char)(v < 0 ? 0 : (v > 255 ? 255 : v));
                            }
                        }
                        fz_append_data(ctx, mbuf, kmask, (size_t)tw);
                    }

                    char name[64];
                    snprintf(name, sizeof(name), "KzCov%d_%d", page_index, added);
                    kozou_emit_masked_image(ctx, dst, rgb, mbuf, tw, th, tight,
                                            nt_pix->w, nt_pix->h, mb_x0, mb_y0, pw_pt, ph_pt,
                                            name, xobj_dict, content_out);
                    added++;
                }
                fz_always(ctx) {
                    free(mask);
                    fz_drop_buffer(ctx, mbuf);
                    fz_drop_pixmap(ctx, rgb);
                }
                fz_catch(ctx) {
                    fz_rethrow(ctx);
                }
            }
        }
    }
    fz_always(ctx) {
        free(own_regions.v);
        free(own_regions.sbits);
        fz_drop_pixmap(ctx, layer);
        fz_drop_pixmap(ctx, dec);
        fz_drop_pixmap(ctx, full);
    }
    fz_catch(ctx) {
        fz_rethrow(ctx);
    }
    return added;
}

/* ---- 公開関数 ---- */
/* ════════════════════════════════════════════════════════════════════
 * CropBox 外 XObject 収集
 *
 * ページ上の全 Form/Image XObject の名前・xref・BBox・配置 CTM を収集して
 * JSON で返す。Rust 側で CropBox と交差判定を行い、不要な Do 命令を lopdf で削除する。
 *
 * 出力 JSON:
 * {
 *   "ok": true,
 *   "page_h": <float>,          // ページ高さ pt (MuPDF Y下向き座標系)
 *   "cropbox": [x0,y0,x1,y1],  // CropBox (MuPDF デバイス座標)
 *   "xobjs": [
 *     {
 *       "name": "X0",
 *       "xref": 10,
 *       "bbox": [x0,y0,x1,y1]  // XObject BBox をページ CTM で変換した結果
 *                               // (MuPDF デバイス座標, Y下向き)
 *     }, ...
 *   ]
 * }
 *
 * BBox の取得方法:
 *   Form XObject の /BBox を /Matrix と CTM で変換してページ座標に変換する。
 *   Image XObject は配置 CTM から bbox を推定する。
 * ════════════════════════════════════════════════════════════════════ */

/* ════════════════════════════════════════════════════════════════════
 * XObject bbox 再帰収集（crop_cleanup Phase 1 用）
 *
 * ページ上に配置された全 Form XObject（ネスト含む）の
 * ページ座標系（MuPDF デバイス座標, Y下向き）での bbox を JSON で返す。
 *
 * 出力 JSON:
 * {
 *   "ok": true,
 *   "page_h": <float>,
 *   "cropbox": [x0, y0, x1, y1],   // MuPDF デバイス座標
 *   "entries": [
 *     {
 *       "container_xref": <int>,   // この Do 命令を含む XObject の xref
 *                                  //  (0 = ページのコンテンツストリーム)
 *       "xobj_name": "<string>",   // /Name の名前部分
 *       "xobj_xref": <int>,        // 参照先 XObject の xref
 *       "bbox": [x0, y0, x1, y1]  // ページ座標系での bbox
 *     }, ...
 *   ]
 * }
 * ════════════════════════════════════════════════════════════════════ */

/* 再帰収集の内部状態 */
typedef struct {
    fz_context   *ctx;
    pdf_document *pdf;
    fz_output    *out;
    int           first;      /* JSON カンマ制御 */
    float         page_h;
} KozouXObjCollectCtx;

/* 1つの XObject 辞書を走査して全 Form XObject の bbox を出力する（再帰） */
static void kozou_collect_xobj_recursive(
    KozouXObjCollectCtx *cx,
    pdf_obj             *res_dict,    /* 現在のリソース辞書 */
    fz_matrix            ctm,         /* 現在の変換行列（XObject内部→デバイス座標） */
    int                  container_xref, /* この Do を含む XObject の xref */
    int                  depth)
{
    if (depth > 8) return; /* 無限再帰防止 */
    fz_context *ctx = cx->ctx;

    pdf_obj *xobj_dict = pdf_dict_gets(ctx, res_dict, "XObject");
    if (!xobj_dict) return;

    int n = pdf_dict_len(ctx, xobj_dict);
    for (int i = 0; i < n; i++) {
        pdf_obj *key = pdf_dict_get_key(ctx, xobj_dict, i);
        pdf_obj *val = pdf_dict_get_val(ctx, xobj_dict, i);

        int xref = pdf_is_indirect(ctx, val) ? pdf_to_num(ctx, val) : 0;
        if (xref == 0) continue;

        pdf_obj *xobj = pdf_resolve_indirect(ctx, val);
        if (!xobj) continue;

        pdf_obj *subtype = pdf_dict_gets(ctx, xobj, "Subtype");
        const char *subtype_name = pdf_is_name(ctx, subtype) ? pdf_to_name(ctx, subtype) : NULL;
        if (!subtype_name || strcmp(subtype_name, "Form") != 0) continue;

        const char *name = pdf_to_name(ctx, key);
        if (!name || !*name) continue;

        /* /BBox を取得 */
        pdf_obj *bbox_arr = pdf_dict_get(ctx, xobj, PDF_NAME(BBox));
        if (!bbox_arr || pdf_array_len(ctx, bbox_arr) < 4) continue;

        fz_rect bbox;
        bbox.x0 = pdf_to_real(ctx, pdf_array_get(ctx, bbox_arr, 0));
        bbox.y0 = pdf_to_real(ctx, pdf_array_get(ctx, bbox_arr, 1));
        bbox.x1 = pdf_to_real(ctx, pdf_array_get(ctx, bbox_arr, 2));
        bbox.y1 = pdf_to_real(ctx, pdf_array_get(ctx, bbox_arr, 3));

        /* /Matrix を取得（なければ identity）*/
        pdf_obj *mat_arr = pdf_dict_get(ctx, xobj, PDF_NAME(Matrix));
        fz_matrix xobj_matrix = fz_identity;
        if (mat_arr && pdf_array_len(ctx, mat_arr) >= 6) {
            xobj_matrix.a = pdf_to_real(ctx, pdf_array_get(ctx, mat_arr, 0));
            xobj_matrix.b = pdf_to_real(ctx, pdf_array_get(ctx, mat_arr, 1));
            xobj_matrix.c = pdf_to_real(ctx, pdf_array_get(ctx, mat_arr, 2));
            xobj_matrix.d = pdf_to_real(ctx, pdf_array_get(ctx, mat_arr, 3));
            xobj_matrix.e = pdf_to_real(ctx, pdf_array_get(ctx, mat_arr, 4));
            xobj_matrix.f = pdf_to_real(ctx, pdf_array_get(ctx, mat_arr, 5));
        }

        /* BBox を ctm × matrix でページ座標に変換 */
        fz_matrix combined = fz_concat(xobj_matrix, ctm);
        fz_rect pg_bbox = fz_transform_rect(bbox, combined);

        /* 出力 */
        if (!cx->first) fz_write_printf(ctx, cx->out, ",");
        cx->first = 0;

        fz_write_printf(ctx, cx->out,
            "{\"container_xref\":%d,"
            "\"xobj_name\":\"%s\","
            "\"xobj_xref\":%d,"
            "\"bbox\":[%.3f,%.3f,%.3f,%.3f]}",
            container_xref,
            name,
            xref,
            pg_bbox.x0, pg_bbox.y0,
            pg_bbox.x1, pg_bbox.y1);

        /* 子 XObject のリソースを再帰処理 */
        pdf_obj *child_res = pdf_dict_gets(ctx, xobj, "Resources");
        if (child_res) {
            kozou_collect_xobj_recursive(
                cx, child_res, combined, xref, depth + 1);
        }
    }
}

void kozou_collect_xobj_bboxes(
    fz_context   *ctx,
    const char   *path,
    int           page_index,
    float         layout_w,
    float         layout_h,
    float         layout_em,
    fz_output    *out,
    FfiResult    *result)
{
    pdf_document *pdf  = NULL;
    fz_page      *page = NULL;
    fz_var(pdf);
    fz_var(page);

    fz_try(ctx) {
        pdf = (pdf_document *)fz_open_document(ctx, path);
        if (!pdf)
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "not a PDF");

        if (fz_is_document_reflowable(ctx, (fz_document *)pdf)) {
            float w  = layout_w  > 0 ? layout_w  : 450.0f;
            float h  = layout_h  > 0 ? layout_h  : 600.0f;
            float em = layout_em > 0 ? layout_em : 12.0f;
            fz_layout_document(ctx, (fz_document *)pdf, w, h, em);
        }

        int total = pdf_count_pages(ctx, pdf);
        if (page_index < 0 || page_index >= total)
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "page out of range");

        page = fz_load_page(ctx, (fz_document *)pdf, page_index);
        pdf_page *ppage = (pdf_page *)page;

        fz_rect page_mediabox = pdf_bound_page(ctx, ppage, FZ_MEDIA_BOX);
        fz_rect page_cropbox  = pdf_bound_page(ctx, ppage, FZ_CROP_BOX);
        float page_h = page_mediabox.y1 - page_mediabox.y0;

        /* ページ → デバイス座標の CTM */
        fz_matrix page_ctm = fz_identity;
        pdf_page_transform(ctx, ppage, &page_mediabox, &page_ctm);

        /* ページのリソース */
        pdf_obj *resources = pdf_page_resources(ctx, ppage);

        KozouXObjCollectCtx cx = {
            .ctx    = ctx,
            .pdf    = pdf,
            .out    = out,
            .first  = 1,
            .page_h = page_h,
        };

        fz_write_printf(ctx, out,
            "{\"ok\":true,\"page_h\":%.3f,"
            "\"cropbox\":[%.3f,%.3f,%.3f,%.3f],"
            "\"entries\":[",
            page_h,
            page_cropbox.x0, page_cropbox.y0,
            page_cropbox.x1, page_cropbox.y1);

        /* ページリソースから再帰収集（container_xref=0 はページレベル）*/
        if (resources)
            kozou_collect_xobj_recursive(&cx, resources, page_ctm, 0, 0);

        fz_write_printf(ctx, out, "]}");
        set_ok(result);
    }
    fz_always(ctx) {
        if (page) fz_drop_page(ctx, page);
        if (pdf)  fz_drop_document(ctx, (fz_document *)pdf);
    }
    fz_catch(ctx) {
        set_err(result, fz_caught_message(ctx));
    }
}

/* ------------------------------------------------------------------ */
/* 埋没判定の「実際に見えているか」の画素検証                          */
/*                                                                     */
/* kozou_char_is_buried は、後から描かれた覆いの bbox と文字 bbox の    */
/* 幾何的な重なりだけで「埋没」を判定する。このため次の場合に、        */
/* 実際には見えている文字まで「埋没」と判定し、無害化(除去)して        */
/* しまっていた。                                                      */
/*   - 覆いが回転した図形など、bbox が実際の塗りより大きい場合         */
/*     (bbox の隅にあるだけで覆われていない文字)                       */
/*   - 覆いが半透明 (alpha 0.5以上) で、文字が透けて見えている場合     */
/*   - 80%以上は覆われているが、残りの部分が見えている場合            */
/* 元ページの全描画とテキスト除外描画を同じ画素格子で比較し、文字の    */
/* bbox 内に文字のインクが実際に見えている(コントラストが十分ある)    */
/* 場合は、「埋没」から外す。                                          */
/* 描画に失敗した場合や、無効化 (KOZOU_BURIED_PIXEL_VERIFY=0) の場合は  */
/* 従来どおり (検証しない=幾何判定のまま) にする。                     */
/* ------------------------------------------------------------------ */

/* 検証用に描く解像度と、長辺の画素数の上限 (巨大ページでのメモリ対策) */
#define KOZOU_VIS_DPI                144.0f
#define KOZOU_VIS_MAX_PX             4000.0f
/* 全描画とテキスト除外描画の画素差(各チャンネル最大)がこれを超える画素を
 * 「インクが見えている」とみなす。ほぼ不透明な覆い(alpha 0.95等)の裏の
 * 文字 (コントラスト数%) は、実質見えないものとして埋没のままにする。 */
#ifndef KOZOU_VIS_INK_DIFF
#define KOZOU_VIS_INK_DIFF 20
#endif
/* bbox 内のインク画素が、この画素数以上かつ面積のこの割合以上なら「見えている」 */
#ifndef KOZOU_VIS_MIN_INK_PX
#define KOZOU_VIS_MIN_INK_PX 3
#endif
#ifndef KOZOU_VIS_MIN_INK_FRACTION
#define KOZOU_VIS_MIN_INK_FRACTION 0.01f
#endif

typedef struct {
    fz_pixmap *full;
    fz_pixmap *nt;
    KozouScale scale;
    int        state;   /* 0=未準備, 1=準備済み, -1=不可 (従来動作) */
} KozouVisCheck;

/* ================================================================== */

/* ================================================================== */
/* ⑤ オブジェクト裏に隠されたテキストの検出                            */
/* ================================================================== */

/* ------------------------------------------------------------------ */
/* 内部: 描画イベントリスト                                             */
/* テキスト文字と塗りパスの両方を描画順（event_index）付きで記録する。  */


/* ================================================================== */
/* 隠しテキスト置き換え機能 (試験的)                                    */
/*                                                                     */
/* ⚠ 警告: この機能は試験的実装です。                                   */
/*   - 全ての隠しテキスト手法を網羅できる保証はありません               */
/*   - 本機能の使用による損害について開発者は責任を負いません            */
/*                                                                     */
/* 方針:                                                               */
/*   隠しテキスト → U+0020 (半角スペース) に置き換え                    */
/*   フォントを Helvetica (内蔵 Type1) に統一                           */
/*   Tr=0 (通常描画) に設定                                             */
/*   元のグリフ幅との差分を TJ カーニングで補正                          */
/*                                                                     */
/*   Helvetica U+0020 の幅 = 278/1000em (PDF仕様上の固定値)            */
/*   これにより他アプリの隠しテキスト検出でフラグが立たなくなる          */
/* ================================================================== */

/* Helvetica U+0020 の標準幅 (1/1000em) */
#define KOZOU_HELVETICA_SPACE_WIDTH 278.0f

/* 置き換え対象の座標集合 */
/* ------------------------------------------------------------------ */
/* quad幅マップ: fz_stext_char の origin → 実描画幅 (1/1000em)        */
/* RTL・縦書き・合字すべてに対応できる唯一確実な幅取得方式             */
/* ------------------------------------------------------------------ */
#define KOZOU_QUAD_MAP_MAX 131072

typedef struct {
    float ox, oy;       /* origin (デバイス座標 Y下向き) */
    float width_1000;   /* 実描画幅 1/1000em (常に正値)  */
    float size;         /* フォントサイズ pt              */
    int   ucs;          /* Unicode コードポイント (取り違え防止の識別子) */
} KozouQuadEntry;

typedef struct {
    KozouQuadEntry entries[KOZOU_QUAD_MAP_MAX];
    int            count;
} KozouQuadMap;

#define KOZOU_SANITIZE_MAX 65536

typedef struct {
    float x, y;          /* ページ座標系 (既存: ページ書き換えに使用) */
    int   xobj_xref;     /* 所属 XObject xref (0=トップレベル, 現状常に0) */
    /* xobj_xref が指す XObject 自身の content stream 内で、このターゲット
     * に対応する Tj/TJ コマンドが何番目(0起点)に出現するかの通し番号。
     * -1 = 未確定(従来通り、座標+identityのみでの照合にフォールバック)。
     * 検出時点で kozou_find_all_xobjs_by_tm(シーケンス番号対応版) を使って
     * 確定させることで、書き換え時に「座標・サイズが偶然近いだけの、
     * 検出されなかった別の出現(同一XObject内の袋文字の他レイヤー、
     * 編集残骸の可視コピー等)」を誤ってマッチさせる取り違いを、座標の
     * 近さに頼らず構造的に防ぐ。同一Tj/TJコマンド内の「何文字目か」
     * までは区別しない(そこは引き続き識別子照合に委ねる)。 */
    int   xobj_tj_seq;
    float ix, iy;        /* XObject 内部座標系 (Tm座標) */
    float ox, oy;        /* デバイス座標 (MuPDF Y下向き, XObject特定に使用) */
    int   in_xobj;       /* 1=XObject内で処理済み、ページ書き換えをスキップ */
    int   is_buried;     /* 1=buried検出 → XObject書き換えが必要 */
    int   page_index;    /* 0-indexed page (-1=全ページ共通) */
    /* 描画モードによる取り違え防止:
     *  1 = 不可視描画 (Tr=3/7) として検出された (invisible_mode/clip_only)
     *  0 = 可視描画 (Tr が塗り/線あり) として検出された (transparent/low_contrast/tiny/buried 等)
     * -1 = 不明 → 座標のみで照合 (後方互換: 従来動作)
     * 同一座標に可視と不可視のグリフが重なる場合に、検出されたモードと
     * 一致する show 演算子だけを無害化し、別グリフを巻き込まないために使う。 */
    int   render_invisible;
    /* 1 = detect_transparent_text の reason=="transparent" (ExtGState ca=0)
     * によって検出された対象で、書き換え時に ca が実際に低いことも確認
     * してからでないとマッチさせてはいけない。0 = それ以外
     * (low_contrast/tiny/buried や invisible_mode/clip_only_mode 等、ca
     * を見る必要がない・見てはいけない対象)。render_invisible とは独立
     * (render_invisible は Tr モード、alpha_gate は ca 由来かどうか)。 */
    int   alpha_gate;
    /* Type3(装飾輪郭フォント等)かどうかによる取り違え防止:
     *  1 = Type3 フォントのグリフとして検出された対象
     *  0 = Type3 以外のフォントのグリフとして検出された対象
     * -1 = 不明 → フォント種別では絞り込まない (後方互換: 従来動作)
     * Canvaエクスポート等で、同じ文字列を「装飾用Type3輪郭フォント」と
     * 「実際の本文フォント」の2種類で同一座標に重ねて描画するケースが
     * ある(実機PDFで確認)。低コントラスト等の検出がType3側のみを
     * 拾った場合でも、座標+文字種+Trモードだけでは両者を区別できず、
     * 書き換え時に本文フォント側まで巻き添えで消してしまう。ここで
     * 検出時のフォント種別を記録し、書き換え時に現在処理中のフォントが
     * 同じ種別かどうかも確認してからマッチさせることでこれを防ぐ。 */
    int   font_class;
    /* 文字 identity (取り違え防止の本命):
     *  codepoint = 検出されたグリフの Unicode (-1=不明→従来動作)
     *  size      = 検出されたグリフのサイズ pt (stext 空間, 0=不明)
     * 書き換え時、対象 Tj の位置で stext から得た実描画グリフと照合し、
     * 座標が近いだけの別グリフ (隣接文字・重なり) を巻き込まない。 */
    int   codepoint;
    float size;
    /* 重複スタック(同一位置に同一文字が複数回描画される疑似太字/影効果等、
     * Canva書き出しPDFで頻出)対策。同一クラスタに属する全ターゲットが
     * 同じヒープ確保intへのポインタを共有し、「残り消去許容数」を
     * 管理する。ストリーム順(=描画順)で先に出現したものから消費し、
     * 0になった後の出現(=最後に描画された、最終的に見える層)は
     * 消去しない。NULL = クラスタ化なし(単独ターゲット、従来通り
     * 出現した瞬間に必ず消去)。 */
    int  *remaining_ptr;
} KozouSanitizeOrigin;

/* ページ座標でのマッチング (xobj_xref==0 の場合)。
 * cur_invisible = この show 演算子の現在 Tr の不可視クラス (0/1)。
 * ターゲットの render_invisible が -1 (不明) なら座標のみで照合する。 */
/* font_dict 内の name というキーのフォントが /Subtype /Type3 かどうかを
 * 判定する。font_dict が NULL、または該当フォントが見つからない場合は
 * 0 (Type3 以外扱い) を返す。 */
static int kozou_font_is_type3(fz_context *ctx, pdf_obj *font_dict, const char *name)
{
    if (!font_dict || !name || !name[0]) return 0;
    pdf_obj *fobj = pdf_dict_gets(ctx, font_dict, name);
    if (!fobj) return 0;
    pdf_obj *subtype = pdf_dict_get(ctx, fobj, PDF_NAME(Subtype));
    return subtype && pdf_name_eq(ctx, subtype, PDF_NAME(Type3));
}


/* ------------------------------------------------------------------ */
/* Adobe Core 14 (Helvetica/Times ファミリー) の代表的な文字幅          */
/* (1/1000em, WinAnsiEncoding 印字可能ASCII範囲 0x20-0x7E)。            */
/*                                                                      */
/* /Widths が無い(埋め込みではなく標準14フォントを参照するだけの)PDF    */
/* で kozou_get_char_width_1000 が一律600.0fにフォールバックしていたた  */
/* め、無害化書き換え時の文字単位推定位置が実際の描画位置から大きく     */
/* ずれ、文字列の後半ほど一致判定(kozou_sanitize_is_target)に失敗して   */
/* 無害化が歯抜けになる不具合があった(実機で確認: 全面白矩形で覆われ    */
/* 完全に埋没しているはずの行 "Hidden under white rect DETECTED" の     */
/* うち "Hidden" と離れた1文字("E")以外が無害化されずに残っていた)。    */
/* Courier系は等幅600固定であり、既存の最終フォールバック600と一致す    */
/* るため個別テーブルは持たない。Symbol/ZapfDingbats、および ASCII範囲  */
/* 外(0x7F-0xFF)は未対応(呼び出し元が従来通り600にフォールバックする)。 */
/* ------------------------------------------------------------------ */
static const unsigned short kozou_afm_helvetica[95] = {
    278,278,355,556,556,889,667,191,333,333,389,584,278,333,278,278,
    556,556,556,556,556,556,556,556,556,556,278,278,584,584,584,556,
   1015,667,667,722,722,667,611,778,722,278,500,667,556,833,722,778,
    667,778,722,667,611,722,667,944,667,667,611,278,278,278,469,556,
    333,556,556,500,556,556,278,556,556,222,222,500,222,833,556,556,
    556,556,333,500,278,556,500,722,500,500,500,334,260,334,584
};
static const unsigned short kozou_afm_helvetica_bold[95] = {
    278,333,474,556,556,889,722,238,333,333,389,584,278,333,278,278,
    556,556,556,556,556,556,556,556,556,556,333,333,584,584,584,611,
    975,722,722,722,722,667,611,778,722,278,556,722,611,833,722,778,
    667,778,722,667,611,722,667,944,667,667,611,333,278,333,584,556,
    333,556,611,556,611,556,333,611,611,278,278,556,278,889,611,611,
    611,611,389,556,333,611,556,778,556,556,500,389,280,389,584
};
static const unsigned short kozou_afm_times_roman[95] = {
    250,333,408,500,500,833,778,180,333,333,500,564,250,333,250,278,
    500,500,500,500,500,500,500,500,500,500,278,278,564,564,564,444,
    921,722,667,667,722,611,556,722,722,333,389,722,611,889,722,722,
    556,722,667,556,611,722,722,944,722,722,611,333,278,333,469,500,
    333,444,500,444,500,444,333,500,500,278,278,500,278,778,500,500,
    500,500,333,389,278,500,500,722,500,500,444,480,200,480,541
};
static const unsigned short kozou_afm_times_bold[95] = {
    250,333,555,500,500,1000,833,278,333,333,500,570,250,333,250,278,
    500,500,500,500,500,500,500,500,500,500,333,333,570,570,570,500,
    930,722,667,722,722,667,611,778,778,389,500,778,667,944,722,778,
    611,778,722,556,667,722,722,1000,722,722,667,333,278,333,581,500,
    333,500,556,444,556,444,333,500,556,278,333,556,278,833,556,500,
    556,556,444,389,333,556,500,722,500,500,444,394,220,394,520
};
static const unsigned short kozou_afm_times_italic[95] = {
    250,333,420,500,500,833,778,214,333,333,500,675,250,333,250,278,
    500,500,500,500,500,500,500,500,500,500,333,333,675,675,675,500,
    920,611,611,667,722,611,611,722,722,333,444,667,556,833,667,722,
    611,722,611,500,556,722,611,833,611,556,556,389,278,389,422,500,
    333,500,500,444,500,444,278,500,500,278,278,444,278,722,500,500,
    500,500,389,389,278,500,444,667,444,444,389,400,275,400,541
};
static const unsigned short kozou_afm_times_bolditalic[95] = {
    250,389,555,500,500,833,778,278,333,333,500,570,250,333,250,278,
    500,500,500,500,500,500,500,500,500,500,333,333,570,570,570,500,
    832,667,667,667,722,667,667,722,778,389,500,667,611,889,722,722,
    611,722,667,556,611,722,667,889,667,611,611,333,278,333,570,500,
    333,500,500,444,500,444,333,500,556,278,278,500,278,778,556,500,
    500,500,389,389,278,556,444,667,500,444,389,348,220,348,570
};

/* /Widths 配列から文字コードの幅を取得 (1/1000em) */
/* ------------------------------------------------------------------ */
/* kozou_get_char_width_1000                                           */
/*                                                                     */
/* フォントリソースから文字コードのグリフ幅を取得する (1/1000em 単位)。 */
/*                                                                     */
/* Type1 / TrueType: /FirstChar + /Widths 配列から取得                 */
/* Type0 (CIDFont) : /W 配列から取得 (2種類のフォーマットに対応)        */
/*   形式A: [cid [w0 w1 ...]]  ← cid から連続する文字の個別幅          */
/*   形式B: [c1 c2 w]          ← c1〜c2 の全文字が幅 w                 */

/* ------------------------------------------------------------------ */
/* kozou_is_multibyte_font                                             */
/*                                                                     */
/* フォントがマルチバイト文字列(2バイト/文字)を使用するか判定する。    */
/* Type0 (CIDFont) かどうかを /Subtype で確認する。                    */

/* ------------------------------------------------------------------ */
/* ToUnicode CMap によるマルチバイト文字の直接 identity 解決             */
/*                                                                      */
/* 単純フォント(ASCII印字可能範囲)では文字コード=Unicodeなので、Tj/TJ    */
/* 再スキャン時にデコード済みの文字コードをそのまま identity として     */
/* 使える(kozou_identity_ok 参照)。しかし Type0(CID)フォントでは文字    */
/* コード(CID)がUnicodeと無関係なため、これまでは書き換え対象座標で     */
/* stext quad マップを再検索して identity を求めていた                  */
/* (kozou_quad_map_lookup_glyph)。この方法は「その座標に最も近いグリフ」 */
/* を拾うため、複数のテキストが同一/近接座標に重なって描画されている場   */
/* 合(実機PDFで確認: Canvaエクスポートのフォント疑似太字/装飾効果で、    */
/* 同じ文字列を同一座標に複数回描画している、あるいは装飾用Type3フォン   */
/* トが本文と全く同じ原点に重なっている等)に別グリフを拾って identity   */
/* 不一致と誤判定し、無害化が歯抜けになる不具合があった。                */
/*                                                                      */
/* フォントの /ToUnicode (埋め込みCMapストリーム、CIDから実際のUnicode   */
/* コードポイントへの対応表)を使えば、単純フォントと同じ「デコード済み  */
/* コードから直接 identity を求める」方式が CID フォントでも可能になり、 */
/* 空間的な取り違えを根本から避けられる。mupdf 自身が stext 抽出時に     */
/* 同じ /ToUnicode から Unicode を得ているため、ここで得る値も一致する。 */
/* ------------------------------------------------------------------ */
#define KOZOU_TU_CACHE_MAX 64
typedef struct {
    int       xref;  /* /ToUnicode ストリームの xref (0以下は未使用) */
    pdf_cmap *cmap;  /* ロード済み CMap (NULL=ロード失敗/ToUnicode無し) */
} KozouToUnicodeCacheEntry;

/* ────────────────────────────────────────────────────────────────────
 * kozou_find_xobj_for_point
 *
 * ページ座標(ox, oy)を含む最小の Form XObject の xref を返す。
 * 再帰的に子 XObject を走査し、(ox,oy) を含む最小bbox の XObject を選ぶ。
 * 見つからなければ 0 を返す（ページトップレベル）。
 * ──────────────────────────────────────────────────────────────────── */
/* ──────────────────────────────────────────────────────────────────
 * kozou_find_xobj_by_tm
 *
 * buried テキストの内部座標 (ix, iy) を使って対象 XObject を特定する。
 * 各 XObject のストリームをスキャンし、Tm 命令の tx/ty が ix/iy に近い
 * ものを持つ XObject の xref を返す。
 * これにより CTM チェーンの計算を完全に回避できる。
 * ──────────────────────────────────────────────────────────────────── */
/* ──────────────────────────────────────────────────────────────────
 * 指定 xref の XObject がページ上に配置される CTM を求める。
 * ページの content streams をスキャンし、q/Q/cm を追跡しながら
 * /Name Do を見つけ、その XObject の xref が目的のものなら
 * その時点の CTM を返す。ネスト XObject にも再帰対応する。
 * 見つかれば 1 を返し out_ctm に格納、見つからなければ 0。
 * ─────────────────────────────────────────────────────────────────── */
static int kozou_xobj_place_ctm_scan(
    fz_context *ctx, pdf_document *pdf,
    const char *src, size_t len,
    pdf_obj *resources,
    int target_xref, fz_matrix base, fz_matrix *out_ctm, int depth)
{
    if (depth > 8) return 0;
    pdf_obj *xdict = resources ?
        pdf_dict_gets(ctx, resources, "XObject") : NULL;

    fz_matrix ctm_stack[64];
    int sp = 0;
    ctm_stack[0] = base;

    size_t pos = 0;
    while (pos < len) {
        size_t ls = pos;
        while (pos < len && src[pos] != '\n') pos++;
        size_t le = pos;
        if (pos < len) pos++;
        size_t ts = ls;
        while (ts < le && (src[ts]==' '||src[ts]=='\t')) ts++;
        size_t tl = le - ts;
        if (tl < 1) continue;

        if (tl == 1 && src[ts]=='q') {
            if (sp < 63) { ctm_stack[sp+1]=ctm_stack[sp]; sp++; }
        } else if (tl == 1 && src[ts]=='Q') {
            if (sp > 0) sp--;
        } else if (tl >= 2 && src[le-2]=='c' && src[le-1]=='m') {
            char cmline[160] = {0};
            size_t cl = tl < 159 ? tl : 159;
            memcpy(cmline, src+ts, cl);
            float a,b,c,d,e,f;
            if (sscanf(cmline,"%f %f %f %f %f %f cm",&a,&b,&c,&d,&e,&f)==6) {
                fz_matrix m = {a,b,c,d,e,f};
                ctm_stack[sp] = fz_concat(m, ctm_stack[sp]);
            }
        } else if (tl >= 3 && src[le-2]=='D' && src[le-1]=='o' &&
                   src[ts]=='/') {
            /* /Name Do : 名前を抽出 */
            char name[64] = {0};
            int ni = 0;
            size_t p2 = ts + 1;
            while (p2 < le && src[p2] != ' ' && src[p2] != '\t' &&
                   src[p2] != '\r' && ni < 63) {
                name[ni++] = src[p2++];
            }
            if (xdict) {
                pdf_obj *val = pdf_dict_gets(ctx, xdict, name);
                int xr = pdf_is_indirect(ctx, val) ? pdf_to_num(ctx, val) : 0;
                if (xr == target_xref) {
                    /* 対象 XObject 自身の /Matrix を適用してから返す。
                     * /Name Do の描画では CTM' = Matrix × CTM となり、XObject 内部
                     * 座標（cm/Tm が住む空間）→デバイスの写像には対象 XObject の
                     * /Matrix を含める必要がある。再帰側（子 XObject）の xm 適用と対称。
                     * Matrix が無い/identity の場合は従来どおり ctm_stack[sp] と同じ。 */
                    fz_matrix tmx = fz_identity;
                    pdf_obj *tobj = pdf_resolve_indirect(ctx, val);
                    pdf_obj *tmo = tobj ? pdf_dict_get(ctx, tobj, PDF_NAME(Matrix)) : NULL;
                    if (pdf_is_array(ctx, tmo) && pdf_array_len(ctx, tmo) == 6) {
                        tmx.a = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 0));
                        tmx.b = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 1));
                        tmx.c = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 2));
                        tmx.d = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 3));
                        tmx.e = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 4));
                        tmx.f = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 5));
                    }
                    *out_ctm = fz_concat(tmx, ctm_stack[sp]);
                    return 1;
                }
                /* ネスト Form XObject なら再帰探索 */
                if (xr != 0) {
                    pdf_obj *xobj = pdf_resolve_indirect(ctx, val);
                    pdf_obj *st = xobj ? pdf_dict_gets(ctx, xobj, "Subtype") : NULL;
                    const char *st_name = (st && pdf_is_name(ctx, st)) ? pdf_to_name(ctx, st) : NULL;
                    if (st_name && strcmp(st_name, "Form") == 0) {
                        fz_buffer *cbuf = NULL;
                        int hit = 0;
                        fz_var(cbuf); fz_var(hit);
                        fz_try(ctx) {
                            pdf_obj *ind = pdf_new_indirect(ctx, pdf, xr, 0);
                            cbuf = pdf_load_stream(ctx, ind);
                            pdf_drop_obj(ctx, ind);
                            /* XObject 自身の Matrix を base に適用 */
                            fz_matrix xm = fz_identity;
                            pdf_obj *mo = pdf_dict_get(ctx, xobj, PDF_NAME(Matrix));
                            if (pdf_is_array(ctx, mo) && pdf_array_len(ctx, mo) == 6) {
                                xm.a = pdf_to_real(ctx, pdf_array_get(ctx, mo, 0));
                                xm.b = pdf_to_real(ctx, pdf_array_get(ctx, mo, 1));
                                xm.c = pdf_to_real(ctx, pdf_array_get(ctx, mo, 2));
                                xm.d = pdf_to_real(ctx, pdf_array_get(ctx, mo, 3));
                                xm.e = pdf_to_real(ctx, pdf_array_get(ctx, mo, 4));
                                xm.f = pdf_to_real(ctx, pdf_array_get(ctx, mo, 5));
                            }
                            fz_matrix child_base = fz_concat(xm, ctm_stack[sp]);
                            pdf_obj *xres = pdf_dict_gets(ctx, xobj, "Resources");
                            if (!xres) xres = resources;
                            unsigned char *cd = NULL;
                            size_t clen = fz_buffer_storage(ctx, cbuf, &cd);
                            if (cd && kozou_xobj_place_ctm_scan(ctx, pdf,
                                    (const char*)cd, clen, xres,
                                    target_xref, child_base, out_ctm, depth+1)) {
                                hit = 1;
                            }
                        } fz_always(ctx) {
                            if (cbuf) fz_drop_buffer(ctx, cbuf);
                        } fz_catch(ctx) { hit = 0; }
                        if (hit) return 1;
                    }
                }
            }
        }
    }
    return 0;
}

/* kozou_xobj_place_ctm_scan は target_xref の最初の出現でreturnするため、
 * 同じ xref が複数箇所(異なるスケール/位置)で再利用されている場合、
 * そのうちの1つしか返せない。これは discovery(座標一致判定)で使うには
 * 不十分 — 実際に一致する可能性がある「その xref の全ての配置」を集める
 * バリアント。return せず配列に集めて走査を継続する点のみが異なる。 */
static void kozou_xobj_place_ctm_scan_all(
    fz_context *ctx, pdf_document *pdf,
    const char *src, size_t len,
    pdf_obj *resources,
    int target_xref, fz_matrix base,
    fz_matrix *out_ctms, int *n_out, int max_out, int depth)
{
    if (depth > 8 || *n_out >= max_out) return;
    pdf_obj *xdict = resources ?
        pdf_dict_gets(ctx, resources, "XObject") : NULL;

    fz_matrix ctm_stack[64];
    int sp = 0;
    ctm_stack[0] = base;

    size_t pos = 0;
    while (pos < len && *n_out < max_out) {
        size_t ls = pos;
        while (pos < len && src[pos] != '\n') pos++;
        size_t le = pos;
        if (pos < len) pos++;
        size_t ts = ls;
        while (ts < le && (src[ts]==' '||src[ts]=='\t')) ts++;
        size_t tl = le - ts;
        if (tl < 1) continue;

        if (tl == 1 && src[ts]=='q') {
            if (sp < 63) { ctm_stack[sp+1]=ctm_stack[sp]; sp++; }
        } else if (tl == 1 && src[ts]=='Q') {
            if (sp > 0) sp--;
        } else if (tl >= 2 && src[le-2]=='c' && src[le-1]=='m') {
            char cmline[160] = {0};
            size_t cl = tl < 159 ? tl : 159;
            memcpy(cmline, src+ts, cl);
            float a,b,c,d,e,f;
            if (sscanf(cmline,"%f %f %f %f %f %f cm",&a,&b,&c,&d,&e,&f)==6) {
                fz_matrix m = {a,b,c,d,e,f};
                ctm_stack[sp] = fz_concat(m, ctm_stack[sp]);
            }
        } else if (tl >= 3 && src[le-2]=='D' && src[le-1]=='o' &&
                   src[ts]=='/') {
            char name[64] = {0};
            int ni = 0;
            size_t p2 = ts + 1;
            while (p2 < le && src[p2] != ' ' && src[p2] != '\t' &&
                   src[p2] != '\r' && ni < 63) {
                name[ni++] = src[p2++];
            }
            if (xdict) {
                pdf_obj *val = pdf_dict_gets(ctx, xdict, name);
                int xr = pdf_is_indirect(ctx, val) ? pdf_to_num(ctx, val) : 0;
                if (xr == target_xref) {
                    fz_matrix tmx = fz_identity;
                    pdf_obj *tobj = pdf_resolve_indirect(ctx, val);
                    pdf_obj *tmo = tobj ? pdf_dict_get(ctx, tobj, PDF_NAME(Matrix)) : NULL;
                    if (pdf_is_array(ctx, tmo) && pdf_array_len(ctx, tmo) == 6) {
                        tmx.a = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 0));
                        tmx.b = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 1));
                        tmx.c = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 2));
                        tmx.d = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 3));
                        tmx.e = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 4));
                        tmx.f = pdf_to_real(ctx, pdf_array_get(ctx, tmo, 5));
                    }
                    out_ctms[*n_out] = fz_concat(tmx, ctm_stack[sp]);
                    (*n_out)++;
                    /* ここでは return しない: 同じ target_xref が他の場所でも
                     * 使われている可能性があるため走査を継続する。 */
                }
                if (xr != 0) {
                    pdf_obj *xobj = pdf_resolve_indirect(ctx, val);
                    pdf_obj *st = xobj ? pdf_dict_gets(ctx, xobj, "Subtype") : NULL;
                    const char *st_name = (st && pdf_is_name(ctx, st)) ? pdf_to_name(ctx, st) : NULL;
                    if (st_name && strcmp(st_name, "Form") == 0) {
                        fz_buffer *cbuf2 = NULL;
                        fz_var(cbuf2);
                        fz_try(ctx) {
                            pdf_obj *ind = pdf_new_indirect(ctx, pdf, xr, 0);
                            cbuf2 = pdf_load_stream(ctx, ind);
                            pdf_drop_obj(ctx, ind);
                            fz_matrix xm = fz_identity;
                            pdf_obj *mo = pdf_dict_get(ctx, xobj, PDF_NAME(Matrix));
                            if (pdf_is_array(ctx, mo) && pdf_array_len(ctx, mo) == 6) {
                                xm.a = pdf_to_real(ctx, pdf_array_get(ctx, mo, 0));
                                xm.b = pdf_to_real(ctx, pdf_array_get(ctx, mo, 1));
                                xm.c = pdf_to_real(ctx, pdf_array_get(ctx, mo, 2));
                                xm.d = pdf_to_real(ctx, pdf_array_get(ctx, mo, 3));
                                xm.e = pdf_to_real(ctx, pdf_array_get(ctx, mo, 4));
                                xm.f = pdf_to_real(ctx, pdf_array_get(ctx, mo, 5));
                            }
                            fz_matrix child_base = fz_concat(xm, ctm_stack[sp]);
                            pdf_obj *xres = pdf_dict_gets(ctx, xobj, "Resources");
                            if (!xres) xres = resources;
                            unsigned char *cd2 = NULL;
                            size_t clen2 = fz_buffer_storage(ctx, cbuf2, &cd2);
                            if (cd2)
                                kozou_xobj_place_ctm_scan_all(ctx, pdf,
                                    (const char*)cd2, clen2, xres,
                                    target_xref, child_base,
                                    out_ctms, n_out, max_out, depth+1);
                        } fz_always(ctx) {
                            if (cbuf2) fz_drop_buffer(ctx, cbuf2);
                        } fz_catch(ctx) { }
                    }
                }
            }
        }
    }
}

/* ix/iyに一致するTj/TJを持つXObjectのxrefを再帰的に収集する内部実装。
 * 第一引数 xdict は対象の XObject リソース辞書。depth で無限再帰を防ぐ。 */
/* ページ全体を実際の /Name Do 呼び出しに沿って正しく再帰的に辿りながら、
 * target (ix,iy) [常にデバイス座標] に一致する Tj/TJ を含む XObject の
 * xref を探す。
 *
 * 以前の実装(kozou_find_all_xobjs_by_tm_dict)は、各候補XObjectの
 * *宣言された* Resources/XObject 辞書を独立に再帰的に列挙し、それぞれの
 * 候補について「そのXObject内のローカルTm+Td座標(cmによる変換なし)」を
 * そのまま検出時のixiyと比較していた。これは
 *   (1) 要素が個別の子XObjectに分割されず、巨大な1枚のページ全体
 *       XObject自身の content stream 内で q/cm により直接スケール・
 *       平行移動されて描画される構造(Canvaエクスポート等で頻出)では、
 *       ローカル座標とデバイス座標が数百pt単位で乖離し原理的に一致
 *       し得ない、
 *   (2) 「宣言されている」ことと「今まさにこの呼び出し経路で実際に
 *       描画に使われている」ことは同義ではなく、同じxrefが複数箇所
 *       (別ページ・同ページ内の複数Do)で再利用されている場合、
 *       どの配置のCTMを使うべきか原理的に決まらない、
 * という2つの独立した問題を抱えていた。(2)は過去に「変換後座標を
 * 全面的に信頼する」設計を試した際、複数配置を総当たりして最初に
 * 一致したものを採用する実装だったため、無関係な配置への誤マッチが
 * 頻発し644件規模の退行を起こしたことがある(コミット b3d1609 で
 * revert 済み)。
 *
 * この関数は、実際に有効なXObject配置CTMの算出に使っている
 * kozou_xobj_place_ctm_scan と全く同じ「Do呼び出しを実際に辿りながら
 * CTMを合成していく」パターンを流用する。こうすることで:
 *   - 比較は常にデバイス座標同士(統一済みのinternal_originと、
 *     実際に辿った呼び出し経路で合成した正しいCTMによる変換後座標)
 *     になり、ローカル/デバイスの混在が構造的に起こらない。
 *   - 同じxrefが複数箇所で再利用されていても、「今まさに辿っている
 *     その1つの呼び出し経路」に対応する、その時点で確定している
 *     CTMだけを使うため、複数配置間の曖昧さも構造的に起こらない。
 */
static void kozou_scan_xobjs_for_target(
    fz_context   *ctx,
    pdf_document *pdf,
    const char   *src,
    size_t        len,
    pdf_obj      *resources,
    fz_matrix     base,      /* このcontent streamのローカル座標→デバイス座標CTM */
    int           self_xref, /* このcontent streamの主XObjectのxref。0=ページ自身 */
    float         ix,
    float         iy,
    float         tol2,
    int           want_font_class, /* 絞り込みたいフォント種別。
                                     * -1=絞り込まない(従来動作)。
                                     *  0=Type3以外のフォントで描画された
                                     *     Tj/TJのみを候補にする。
                                     *  1=Type3フォントで描画されたTj/TJの
                                     *     みを候補にする。
                                     * 検出時に実際に見つかった文字の
                                     * フォント種別をそのまま渡すことで、
                                     * 「同一座標にType3輪郭フォント版と
                                     * 本文フォント版が重複配置されている」
                                     * PDFで、検出ロジックが実際に見ていた
                                     * のと異なる種類のTj/TJコマンドを、
                                     * シーケンス番号として誤って確定させて
                                     * しまうことを防ぐ。 */
    int          *out_xrefs,
    int          *out_tj_seqs, /* out_xrefs と並行。各xref内でtarget(ix,iy)に
                                 * 最も近かったTj/TJコマンドの、そのxref自身の
                                 * content stream内での通し番号(0起点)。
                                 * NULL可(不要なら渡さなくてよい)。 */
    int          *n_out,
    int           max_out,
    int           depth)
{
    if (depth > 10 || !src) return;
    pdf_obj *xdict = resources ? pdf_dict_gets(ctx, resources, "XObject") : NULL;
    pdf_obj *font_dict = resources ? pdf_dict_gets(ctx, resources, "Font") : NULL;

    fz_matrix ctm_stack[64];
    int sp = 0;
    ctm_stack[0] = base;

    int in_bt = 0;
    float tm_tx = 0, tm_ty = 0, td_x = 0, td_y = 0;
    int found_here = 0;
    float dbg_best_d2 = -1.0f;
    float dbg_best_xy[2] = {0, 0};
    /* 直近の Tf で選択されたフォント名。BT〜ET の外でもPDF仕様上は
     * 状態として持続するため、in_bt の切り替えではリセットしない。 */
    char cur_font_name[64] = {0};
    /* このcontent stream(self_xref)自身の中でのTj/TJコマンド通し番号。
     * 子XObjectへ再帰しても、この関数呼び出し(=1つのcontent stream)
     * ごとに独立して0から数え直す。過去にどの出現をblank化したかとは
     * 無関係に、常にストリーム上の出現順そのものを表す。
     * want_font_class によるフィルタで除外されたTj/TJも、番号としては
     * 消費する(無害化側 cur_xobj_tj_seq の数え方と一致させるため)。 */
    int tj_seq = 0;
    int best_tj_seq = -1;

    size_t pos = 0;
    while (pos < len) {
        size_t ls = pos;
        while (pos < len && src[pos] != '\n') pos++;
        size_t le = pos;
        if (pos < len) pos++;

        size_t ts = ls;
        while (ts < le && (src[ts]==' '||src[ts]=='\t')) ts++;
        size_t tl = le - ts;
        if (tl < 1) continue;

        if (tl == 1 && src[ts]=='q') {
            if (sp < 63) { ctm_stack[sp+1] = ctm_stack[sp]; sp++; }
            continue;
        } else if (tl == 1 && src[ts]=='Q') {
            if (sp > 0) sp--;
            continue;
        } else if (tl >= 2 && src[le-2]=='c' && src[le-1]=='m') {
            char cmline[160] = {0};
            size_t cl = tl < 159 ? tl : 159;
            memcpy(cmline, src+ts, cl);
            float a,b,c,d,e,f;
            if (sscanf(cmline,"%f %f %f %f %f %f cm",&a,&b,&c,&d,&e,&f)==6) {
                fz_matrix m = {a,b,c,d,e,f};
                ctm_stack[sp] = fz_concat(m, ctm_stack[sp]);
            }
            continue;
        } else if (tl >= 3 && src[le-2]=='D' && src[le-1]=='o' && src[ts]=='/') {
            /* /Name Do : 名前を抽出して実際に子XObjectへ再帰する */
            char name[64] = {0};
            int ni = 0;
            size_t p2 = ts + 1;
            while (p2 < le && src[p2] != ' ' && src[p2] != '\t' &&
                   src[p2] != '\r' && ni < 63) {
                name[ni++] = src[p2++];
            }
            if (xdict) {
                pdf_obj *val = pdf_dict_gets(ctx, xdict, name);
                int xr = pdf_is_indirect(ctx, val) ? pdf_to_num(ctx, val) : 0;
                if (xr != 0) {
                    pdf_obj *xobj = pdf_resolve_indirect(ctx, val);
                    pdf_obj *st = xobj ? pdf_dict_gets(ctx, xobj, "Subtype") : NULL;
                    const char *st_name = (st && pdf_is_name(ctx, st)) ? pdf_to_name(ctx, st) : NULL;
                    if (st_name && strcmp(st_name, "Form") == 0) {
                        fz_buffer *cbuf = NULL;
                        fz_var(cbuf);
                        fz_try(ctx) {
                            pdf_obj *ind = pdf_new_indirect(ctx, pdf, xr, 0);
                            cbuf = pdf_load_stream(ctx, ind);
                            pdf_drop_obj(ctx, ind);
                            if (cbuf) {
                                /* 呼び出された子XObject自身の /Matrix を適用してから
                                 * 子の content stream 座標系の base とする。
                                 * kozou_xobj_place_ctm_scan と対称の合成順。 */
                                fz_matrix xm = fz_identity;
                                pdf_obj *mo = pdf_dict_get(ctx, xobj, PDF_NAME(Matrix));
                                if (pdf_is_array(ctx, mo) && pdf_array_len(ctx, mo) == 6) {
                                    xm.a = pdf_to_real(ctx, pdf_array_get(ctx, mo, 0));
                                    xm.b = pdf_to_real(ctx, pdf_array_get(ctx, mo, 1));
                                    xm.c = pdf_to_real(ctx, pdf_array_get(ctx, mo, 2));
                                    xm.d = pdf_to_real(ctx, pdf_array_get(ctx, mo, 3));
                                    xm.e = pdf_to_real(ctx, pdf_array_get(ctx, mo, 4));
                                    xm.f = pdf_to_real(ctx, pdf_array_get(ctx, mo, 5));
                                }
                                fz_matrix child_base = fz_concat(xm, ctm_stack[sp]);
                                pdf_obj *xres = pdf_dict_gets(ctx, xobj, "Resources");
                                if (!xres) xres = resources;
                                unsigned char *cd = NULL;
                                size_t clen = fz_buffer_storage(ctx, cbuf, &cd);
                                if (cd) {
                                    kozou_scan_xobjs_for_target(ctx, pdf,
                                        (const char*)cd, clen, xres,
                                        child_base, xr, ix, iy, tol2,
                                        want_font_class,
                                        out_xrefs, out_tj_seqs, n_out, max_out, depth+1);
                                }
                            }
                        } fz_always(ctx) {
                            if (cbuf) fz_drop_buffer(ctx, cbuf);
                        } fz_catch(ctx) { }
                    }
                }
            }
            continue;
        }
        if (tl < 2) continue;

        if (!in_bt) {
            if (tl == 2 && src[ts]=='B' && src[ts+1]=='T') {
                in_bt = 1;
                tm_tx = tm_ty = td_x = td_y = 0;
            } else if (tl >= 2 && src[le-2]=='T' && src[le-1]=='f' && src[ts]=='/') {
                /* /FontName size Tf : PDF仕様上はBT外でも許容されるため、
                 * in_bt の内外どちらでも検出する。BT/ETをまたいでも
                 * フォント選択状態は持続するので、in_bt切り替え時には
                 * リセットしない。 */
                size_t p2 = ts + 1;
                int ni = 0;
                while (p2 < le && src[p2] != ' ' && src[p2] != '\t' &&
                       ni < (int)sizeof(cur_font_name) - 1) {
                    cur_font_name[ni++] = src[p2++];
                }
                cur_font_name[ni] = '\0';
            }
        } else {
            if (tl == 2 && src[ts]=='E' && src[ts+1]=='T') {
                in_bt = 0;
            } else if (tl >= 2 && src[le-2]=='T' && src[le-1]=='f' && src[ts]=='/') {
                size_t p2 = ts + 1;
                int ni = 0;
                while (p2 < le && src[p2] != ' ' && src[p2] != '\t' &&
                       ni < (int)sizeof(cur_font_name) - 1) {
                    cur_font_name[ni++] = src[p2++];
                }
                cur_font_name[ni] = '\0';
            } else if (tl >= 2 && src[le-2]=='T' && src[le-1]=='m') {
                char lb[128]={0};
                size_t cp = tl<127?tl:127;
                memcpy(lb, src+ts, cp);
                float a,b,c,dv,tx,ty;
                if (sscanf(lb,"%f %f %f %f %f %f Tm",&a,&b,&c,&dv,&tx,&ty)==6) {
                    tm_tx = tx; tm_ty = ty;
                    td_x = 0; td_y = 0;
                }
            } else if (tl >= 2 && src[le-2]=='T' &&
                       (src[le-1]=='d' || src[le-1]=='D')) {
                /* Td/TD 両方をテキスト空間の平行移動として累積する。
                 * TD は Td と全く同じ移動を行い、加えてリーディング
                 * (TL相当)を設定する演算子だが、位置追跡だけが目的の
                 * ここでは TD の副作用(リーディング設定)は無関係であり、
                 * Td と同じ移動量として扱ってよい。
                 *
                 * 以前は 'd' (小文字) のみを見ており、'D' (大文字) の
                 * TD 行は無視されていた。無害化本体側の座標追跡
                 * (kozou_sanitize_hidden_text_in_xobj、7789行目付近)は
                 * 既に Td/TD 両方を "%f %f T%*c" で区別なく処理して
                 * おり、この検出側スキャナ (kozou_scan_xobjs_for_target)
                 * だけがTDを見落としていた。この非対称により、TDを含む
                 * テキストブロックでは検出側のtd_x/td_yがTD以降ずれた
                 * ままになり、そのブロック内のTj/TJのデバイス座標推定が
                 * 無害化側の実際の座標と乖離して、xobj_tj_seqの誤確定
                 * (別出現との取り違え、または一致なしでの未確定化)を
                 * 引き起こしていた(実機PDFで確認: 複数行にわたる低
                 * コントラストテキストで、無害化1回目は一部の文字が
                 * 無害化されずに残存し、再検出後の2回目でも一部しか
                 * 無害化できなかった)。 */
                char lb[64]={0};
                size_t cp = tl<63?tl:63;
                memcpy(lb, src+ts, cp);
                float tx, ty;
                if (sscanf(lb,"%f %f T%*c",&tx,&ty)==2) {
                    td_x += tx; td_y += ty;
                }
            } else if (tl >= 2 && (src[le-2]=='T' && src[le-1]=='j'
                                  || src[le-2]=='T' && src[le-1]=='J')) {
                /* want_font_class によるフィルタ: 絞り込み条件が指定されて
                 * いる場合、いま選択されているフォントのType3判定が
                 * 一致しない出現は、距離判定・候補選定の対象から除外する。
                 * ただし tj_seq のカウント自体は除外の有無に関わらず進める
                 * (無害化側 cur_xobj_tj_seq は全Tj/TJを対象に数えており、
                 * 双方の数え方を一致させる必要があるため)。 */
                int font_ok = 1;
                if (want_font_class >= 0) {
                    int is_t3 = kozou_font_is_type3(ctx, font_dict, cur_font_name);
                    font_ok = (is_t3 == want_font_class);
                }
                if (font_ok) {
                    float cur_x = tm_tx + td_x;
                    float cur_y = tm_ty + td_y;
                    /* ctm_stack[sp] は「今まさに辿っているこの呼び出し経路」に
                     * 対応する、このcontent streamのローカルテキスト座標→
                     * デバイス座標への、その場で確定している唯一のCTM。
                     * ローカル/デバイスの変換違いも、複数配置の曖昧さも
                     * ここには入り込まない。 */
                    fz_point pt = fz_transform_point(
                        fz_make_point(cur_x, cur_y), ctm_stack[sp]);
                    float dx = pt.x - ix, dy = pt.y - iy;
                    float d2 = dx*dx + dy*dy;
                    if (dbg_best_d2 < 0 || d2 < dbg_best_d2) {
                        dbg_best_d2 = d2;
                        dbg_best_xy[0] = pt.x;
                        dbg_best_xy[1] = pt.y;
                        best_tj_seq = tj_seq;
                    }
                    if (d2 <= tol2) found_here = 1;
                }
                tj_seq++;
            }
        }
    }

    if (getenv("KOZOU_SANITIZE_DEBUG") && self_xref != 0) {
        fprintf(stderr,
            "[KOZOU_XOBJ_TM_SCAN] xref=%d found=%d "
            "best_d=%.2f best_xy=(%.2f,%.2f) best_tj_seq=%d target(ix=%.2f,iy=%.2f)\n",
            self_xref, found_here,
            dbg_best_d2 >= 0 ? (double)sqrtf(dbg_best_d2) : -1.0,
            dbg_best_xy[0], dbg_best_xy[1], best_tj_seq, ix, iy);
    }

    if (self_xref != 0 && found_here && *n_out < max_out) {
        int dup = 0;
        for (int k = 0; k < *n_out; k++) {
            if (out_xrefs[k] == self_xref) { dup = 1; break; }
        }
        if (!dup) {
            out_xrefs[*n_out] = self_xref;
            if (out_tj_seqs) out_tj_seqs[*n_out] = best_tj_seq;
            (*n_out)++;
        }
    }
}

/* ix/iy [常にデバイス座標] に一致する全XObjectのxrefをout_xrefsに追記する。
 * ページの content stream から実際の /Name Do 呼び出しを辿って正しい
 * CTMを合成しながら再帰的に検索する(kozou_scan_xobjs_for_target参照)。 */
static void kozou_find_all_xobjs_by_tm(
    fz_context   *ctx,
    pdf_document *pdf,
    pdf_page     *ppage,
    float         ix,
    float         iy,
    float         tol,
    int           want_font_class,
    int          *out_xrefs,
    int          *out_tj_seqs, /* out_xrefs と並行。NULL可。 */
    int          *n_out,
    int           max_out)
{
    if (!ppage || !out_xrefs || !n_out) return;
    pdf_obj *res = pdf_page_resources(ctx, ppage);
    if (!res) return;

    fz_buffer *cbuf = NULL;
    fz_var(cbuf);
    fz_try(ctx) {
        pdf_obj *contents = pdf_page_contents(ctx, ppage);
        cbuf = fz_new_buffer(ctx, 1024);
        if (pdf_is_array(ctx, contents)) {
            int cn = pdf_array_len(ctx, contents);
            for (int ci = 0; ci < cn; ci++) {
                pdf_obj *part = pdf_array_get(ctx, contents, ci);
                fz_buffer *pb = pdf_load_stream(ctx, part);
                if (pb) {
                    unsigned char *pd = NULL;
                    size_t pl = fz_buffer_storage(ctx, pb, &pd);
                    if (pd && pl) {
                        fz_append_data(ctx, cbuf, pd, pl);
                        fz_append_byte(ctx, cbuf, '\n');
                    }
                    fz_drop_buffer(ctx, pb);
                }
            }
        } else if (contents) {
            fz_buffer *pb = pdf_load_stream(ctx, contents);
            if (pb) {
                unsigned char *pd = NULL;
                size_t pl = fz_buffer_storage(ctx, pb, &pd);
                if (pd && pl) fz_append_data(ctx, cbuf, pd, pl);
                fz_drop_buffer(ctx, pb);
            }
        }
        unsigned char *cd = NULL;
        size_t clen = fz_buffer_storage(ctx, cbuf, &cd);

        /* ページの PDF native 座標 → MuPDF デバイス座標(top-left, Y下向き、
         * 回転/CropBox原点を含む)への変換。検出側の internal_origin
         * (kozou_xobj_fill_text の page_x/y, および現在は常にこれに統一
         * された internal_origin)と同じ base を使うことで、比較の両辺を
         * 完全にデバイス座標へ揃える。kozou_get_xobj_place_ctm と同一。 */
        fz_rect mbox;
        fz_matrix page_ctm = fz_identity;
        pdf_page_transform(ctx, ppage, &mbox, &page_ctm);

        float tol2 = tol * tol;
        if (cd) {
            kozou_scan_xobjs_for_target(ctx, pdf, (const char*)cd, clen,
                res, page_ctm, /*self_xref=*/0,
                ix, iy, tol2, want_font_class, out_xrefs, out_tj_seqs, n_out, max_out, 0);
        }
    } fz_always(ctx) {
        if (cbuf) fz_drop_buffer(ctx, cbuf);
    } fz_catch(ctx) { }
}



/* XObject ストリームの全 BT〜ET ブロックをスペースで置き換える（シンプル版）
 * buried テキストの無害化に使用。座標マッチング不要で確実に動作する。 */
static void kozou_blank_all_bt_blocks_hv(
    fz_context *ctx, fz_buffer *in_buf, fz_buffer *out_buf, pdf_obj *hv_ref,
    const KozouSanitizeOrigin *targets, int n_targets, float tol);

/* 旧 API 互換: 内部座標 (ix/iy) でマッチングする版。
 * n_targets==0 で全 BT blank する用途 (kozou_blank_all_bt_blocks) のみ残す。 */
static void kozou_blank_all_bt_blocks_hv(
    fz_context                *ctx,
    fz_buffer                 *in_buf,
    fz_buffer                 *out_buf,
    pdf_obj                   *hv_ref,
    const KozouSanitizeOrigin *targets,
    int                        n_targets,
    float                      tol)
{
    /* place_ctm を identity にすると ox/oy 照合が XObject 座標系のままになり
     * 整合しないため、この旧 API は n_targets==0 (全 blank) 専用とする。 */
    (void)targets; (void)tol;
    unsigned char *src_data = NULL;
    size_t src_len = fz_buffer_storage(ctx, in_buf, &src_data);
    if (!src_data || src_len == 0) return;
    const char *src = (const char *)src_data;
    size_t pos = 0;
    int in_bt = 0;
    int blank_entire_bt = (n_targets == 0);
    char cur_font_name[64] = {0};
    float cur_font_size = 12.0f;
    char cur_font_line[128] = {0};

    while (pos < src_len) {
        size_t line_start = pos;
        while (pos < src_len && src[pos] != '\n') pos++;
        size_t line_len = pos - line_start;
        if (pos < src_len) pos++;
        size_t ts = line_start;
        while (ts < line_start + line_len && (src[ts] == ' ' || src[ts] == '\t')) ts++;
        size_t te = line_start + line_len;
        size_t trimmed_len = te - ts;

        if (!in_bt) {
            if (trimmed_len == 2 && src[ts] == 'B' && src[ts+1] == 'T') in_bt = 1;
            fz_append_data(ctx, out_buf, src + line_start, line_len);
            fz_append_byte(ctx, out_buf, '\n');
        } else {
            if (trimmed_len == 2 && src[ts] == 'E' && src[ts+1] == 'T') {
                in_bt = 0;
                fz_append_data(ctx, out_buf, src + line_start, line_len);
                fz_append_byte(ctx, out_buf, '\n');
            } else if (trimmed_len >= 2 &&
                       ((src[te-2] == 'T' && src[te-1] == 'j') ||
                        (src[te-2] == 'T' && src[te-1] == 'J'))) {
                if (!blank_entire_bt) {
                    fz_append_data(ctx, out_buf, src + line_start, line_len);
                    fz_append_byte(ctx, out_buf, '\n');
                } else if (hv_ref) {
                    fz_append_printf(ctx, out_buf,
                        "/%s %g Tf\n( ) Tj\n%s\n",
                        KOZOU_HV, cur_font_size,
                        cur_font_name[0] ? cur_font_line : "");
                } else {
                    fz_append_string(ctx, out_buf, "( ) Tj\n");
                }
            } else {
                if (trimmed_len >= 2 && src[te-2] == 'T' && src[te-1] == 'f') {
                    char tf_name[64] = {0};
                    float tf_size = 12.0f;
                    char linebuf[128] = {0};
                    size_t cplen = (te - ts) < 127 ? (te - ts) : 127;
                    memcpy(linebuf, src + ts, cplen);
                    if (sscanf(linebuf, "/%63s %f Tf", tf_name, &tf_size) == 2) {
                        snprintf(cur_font_name, sizeof(cur_font_name), "%s", tf_name);
                        cur_font_size = tf_size;
                        snprintf(cur_font_line, sizeof(cur_font_line),
                                 "/%s %g Tf", tf_name, tf_size);
                    }
                }
                fz_append_data(ctx, out_buf, src + line_start, line_len);
                fz_append_byte(ctx, out_buf, '\n');
            }
        }
    }
}


/* ================================================================== */
/* 特殊制御文字検出                                                     */
/*                                                                     */
/* AIへの悪意ある注入や隠蔽に使われる可能性のある特殊制御文字を検出。   */
/*                                                                     */
/* 検出対象:                                                            */
/*   U+200B〜200F  ゼロ幅文字 (ZWSP/ZWNJ/ZWJ/LRM/RLM)                */
/*   U+202A〜202E  双方向制御文字 (LRE/RLE/PDF/LRO/RLO)               */
/*   U+2028/2029   行/段落区切り (LS/PS)                               */
/*   U+FEFF        ゼロ幅ノーブレークスペース (BOM/ZWNBSP)             */
/*   U+E0000〜E007F Unicode タグ文字 (不可視埋め込みタグ)              */
/*                                                                     */
/* 除外 (正常用途が多い):                                               */
/*   U+000A (LF), U+000D (CR), U+0009 (TAB)                           */
/*                                                                     */
/* 出力 JSON:                                                           */
/* { "ok": true, "page": N, "hits": [{                                 */
/*   "char": "U+200B",  ← コードポイント表記                           */
/*   "codepoint": 8203, ← 十進数                                       */
/*   "category": "zero_width",  ← 分類                                 */
/*   "reason": "control_char",                                          */
/*   "origin": [x, y],                                                 */
/*   "quad": [...],                                                     */
/*   "size": 12.0                                                       */
/* }] }                                                                 */
/* ================================================================== */

static const char *kozou_control_char_category(int cp)
{
    if (cp >= 0x200B && cp <= 0x200F) return "zero_width";
    if (cp >= 0x202A && cp <= 0x202E) return "bidi_control";
    if (cp == 0x2028 || cp == 0x2029) return "line_separator";
    if (cp == 0xFEFF)                  return "bom_zwnbsp";
    if (cp >= 0xE0000 && cp <= 0xE007F) return "tag_char";
    return NULL; /* 対象外 */
}

/* ================================================================== */
/* N-up / 製本 面付けレンダリング                                       */
/*                                                                     */
/* 複数ページを1つのpixmapに直接レンダリングして1枚の画像として出力。  */
/* JPEG/PNG圧縮は最後の1回のみ行うため画質劣化が最小。               */
/*                                                                     */
/* 設計:                                                               */
/*   cols×rows のグリッドを作成し、各セルに1ページをレンダリング。     */
/*   各ページはセルにアスペクト比を維持してフィット（余白は白）。      */
/*   ページ番号配列 page_nums で配置を指定（0=空白セル、1始まり）。   */
/*                                                                     */
/* 出力バッファは呼び出し側が管理する（FfiBufferResult経由）。        */
/* ================================================================== */

/* ──────────────────────────────────────────────────────────────────
 * 面付け画像PDFを出力する。
 * 各シート（cols*rows ページ）を1枚のpixmapに合成し、
 * それを1つのPDFページ（cols*rows 合計サイズ、例: A3）として埋め込む。
 * sheet_pages: 全シートのページ番号を連結（1始まり、0=空白）。
 *   長さ = n_sheets * cells_per_sheet, cells_per_sheet = cols*rows。
 * ─────────────────────────────────────────────────────────────────── */

/* ──────────────────────────────────────────────────────────────────
 * ベクター保持の面付け結合（n-up / 見開き製本 / ページサイズ変更）
 *
 * グラフト方式(PyMuPDF の show_pdf_page と同方式)。各元ページの
 * コンテンツストリームをバイトそのままコピーし、/Resources(フォント・画像)を
 * ディープコピー(graft)して Form XObject 化し、出力ページに cm + Do で配置する。
 * → 画像も含めて再エンコードなしの無劣化で「ページ内容を丸ごとコピー」する。
 *
 * 各出力シートは target_w×target_h(pt)。cols×rows のセルに分割し、
 * sheet_pages(出力順, 1始まりページ番号, 0=空白)で指定の元ページを
 * 各セルへアスペクト比保持・中央寄せで配置する。
 *   sheet_pages 長さ = n_sheets * (cols*rows)、セル順は左上→右(行優先)→次行。
 *
 * 例) A4×4 → A3見開き2-up: cols=2,rows=1, target=A3横, n_sheets=2(表/裏)
 *
 * ※ 現状は /Rotate 0 のページ向け。/Rotate 90・270 等は警告を出すのみで
 *   向き補正は未対応(次段階)。
 * ─────────────────────────────────────────────────────────────────── */
