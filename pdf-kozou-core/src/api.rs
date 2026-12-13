// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/api.rs
//
// GUI (Tauri) や他の Rust クレートから直接呼び出すための公開 API。
// 元々は CLI バイナリ (main.rs) の中で stdin/stdout 経由（sidecar 方式）
// のためだけに実装されていたが、Android/iOS では外部プロセスの起動が
// できないため、ライブラリ内の純粋な関数として切り出した。
//
// CLI (main.rs) 側は run_json_mode() から dispatch_json() を呼ぶだけの
// 薄いラッパーになっており、挙動は変わらない。

/// 画像 (JPEG・PNG・BMP・GIF・TIFF・WebP・SVG) の拡張子か。ページサイズ固定は、画像入力のときだけ適用する。
pub fn is_image_path(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "bmp" | "gif" | "tiff" | "tif" | "webp" | "svg"
    )
}

/// 変換結果のキャッシュのキーに入れる、変換の違い。
/// 画像・SVG は、ページサイズ指定の有無 (と向き自動) だけで決まる。それ以外 (EPUB・DOCX など、
/// 文書を流し込むもの) は、レイアウトの指定 (幅・高さ・文字サイズ) で決まる。
fn convert_variant(
    input: &str,
    layout: (Option<f32>, Option<f32>, Option<f32>),
    fit: Option<(f32, f32)>,
    auto_orient: bool,
) -> String {
    if is_image_path(input) {
        match fit {
            Some((w, h)) => format!("fit:{w}x{h}:{auto_orient}"),
            None => "natural".to_string(),
        }
    } else {
        let (w, h, em) = layout;
        format!("layout:{w:?}x{h:?}x{em:?}")
    }
}

/// ページサイズの指定 (幅と高さが両方とも正) を取り出す
fn page_fit(page_w_pt: Option<f32>, page_h_pt: Option<f32>) -> Option<(f32, f32)> {
    match (page_w_pt, page_h_pt) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
        _ => None,
    }
}

/// 非 PDF を PDF にしたものを、キャッシュから返す (無ければ作る)。同じファイル (パス・サイズ・更新時刻)
/// と同じ変換の指定なら、2 回目以降は変換しない。作れなかったときは None。
///
/// ページサイズの固定は画像・SVG のときだけ、レイアウトの指定は文書のときだけ有効 (`auto_convert_if_needed` と同じ)。
fn cached_conversion(
    input: &str,
    layout: (Option<f32>, Option<f32>, Option<f32>),
    fit: Option<(f32, f32)>,
    auto_orient: bool,
) -> Option<std::sync::Arc<crate::image_pdf::TempPdf>> {
    use crate::convert::{ConvertRequest, convert_to_pdf};

    let is_image = is_image_path(input);
    let layout = if is_image { (None, None, None) } else { layout };
    let fit = if is_image { fit } else { None };
    let ao = fit.is_some() && auto_orient;

    let key = crate::image_pdf::file_cache_key(input, &convert_variant(input, layout, fit, ao))?;
    crate::image_pdf::cached_pdf(key, |out| {
        convert_to_pdf(&ConvertRequest {
            input: input.to_string(),
            output: out.to_string(),
            layout_w: layout.0,
            layout_h: layout.1,
            layout_em: layout.2,
            page_w_pt: fit.map(|f| f.0),
            page_h_pt: fit.map(|f| f.1),
            auto_orient: fit.map(|_| ao),
        })
        .map(|_| ())
        .map_err(|e| format!("{input}: convert: {e}"))
    })
}

/// 画像を PDF にしたものを、キャッシュから返す (無ければ作る)。ビューワーの描画 (1 ページごとに
/// 呼ばれる) 用。`auto_convert_if_needed` と同じ変換だが、一時ファイルを使い回すので、
/// 同じ画像を何度も変換し直さない。
///
/// - ページサイズの指定 (`page_w_pt` と `page_h_pt` が両方とも正) があれば、その寸法に、縦横比を保って
///   収める (向き自動 = `auto_orient`)。
/// - 指定が無いときは、SVG だけを自然サイズで変換する (MuPDF が SVG を直接開くと、透過が黒くなるため)。
///   ほかの画像は None (そのまま描く。lopdf・hayro は 1 画素 = 1pt で扱う)。
/// - 画像でないときと、作れなかったときも None。
pub fn converted_copy_for_render(
    input: &str,
    page_w_pt: Option<f32>,
    page_h_pt: Option<f32>,
    auto_orient: Option<bool>,
) -> Option<std::sync::Arc<crate::image_pdf::TempPdf>> {
    use crate::convert::is_svg;

    if !is_image_path(input) {
        return None;
    }
    let fit = page_fit(page_w_pt, page_h_pt);
    if fit.is_none() && !is_svg(input) {
        return None;
    }
    cached_conversion(input, (None, None, None), fit, auto_orient.unwrap_or(false))
}

/// 非 PDF (SVG・画像・EPUB・DOCX など) を PDF にしたものを、キャッシュから返す。ファイルの情報の取得
/// (`info`) 用。ビューワーは、ファイルを切り替えたり設定を変えたりするたびに情報を取り直すので、
/// 毎回変換し直すと、SVG などの重い変換のたびに待たされる。描画 (`converted_copy_for_render`) とキャッシュを
/// 共有する (同じファイルで同じ変換の指定なら、どちらかが作ったものを、もう一方が使う)。
///
/// PDF・対応していない形式・作れなかったときは None。そのときは、呼び出し側が `auto_convert_if_needed` を
/// 使う (PDF の補正と、変換の失敗の報告は、そちらが行う)。
pub fn converted_copy_cached(
    input: &str,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    page_w_pt: Option<f32>,
    page_h_pt: Option<f32>,
    auto_orient: Option<bool>,
) -> Option<std::sync::Arc<crate::image_pdf::TempPdf>> {
    use crate::convert::{is_mupdf_supported, is_pdf};

    if is_pdf(input) || !is_mupdf_supported(input) {
        return None;
    }
    cached_conversion(
        input,
        (layout_w, layout_h, layout_em),
        page_fit(page_w_pt, page_h_pt),
        auto_orient.unwrap_or(false),
    )
}

pub fn auto_convert_if_needed(
    input: &str,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    page_w_pt: Option<f32>,
    page_h_pt: Option<f32>,
    auto_orient: Option<bool>,
) -> anyhow::Result<Option<(tempfile::NamedTempFile, String)>> {
    use crate::convert::{ConvertRequest, convert_to_pdf, is_mupdf_supported, is_pdf};

    if is_pdf(input) {
        // PDF は、文字コードが GID の CID キー付き CFF フォント (◀ など) があれば、直した一時コピーを
        // 入力にする (lopdf・MuPDF のどちらの実装でも、読み込みの時点で直った状態になる)。
        // 直すものが無い・補正がオフのときは、そのまま。
        return Ok(crate::font_gidfix_lopdf::fixed_tempfile(input).map(|t| {
            let p = t.path().to_string_lossy().to_string();
            (t, p)
        }));
    }
    if !is_mupdf_supported(input) {
        anyhow::bail!("unsupported file format: {input}");
    }

    // ページサイズ固定は画像入力のときのみ適用する。
    // DOCX/EPUB 等の reflowable 文書は layout で制御し、ここでは固定しない。
    let is_image = is_image_path(input);
    let (pw, ph, ao) = if is_image {
        (page_w_pt, page_h_pt, auto_orient)
    } else {
        (None, None, None)
    };

    // <system_temp>/pdf-kozou/ 内に一時ファイルを作成
    // Tauri 側の kozou_temp_dir() と同じディレクトリで統一する
    let kozou_tmp_dir = std::env::temp_dir().join("pdf-kozou");
    let _ = std::fs::create_dir_all(&kozou_tmp_dir);

    let tmp = tempfile::Builder::new()
        .prefix("auto_convert_")
        .suffix(".pdf")
        .tempfile_in(&kozou_tmp_dir)
        .map_err(|e| anyhow::anyhow!("tempfile: {e}"))?;
    let tmp_path = tmp.path().to_string_lossy().to_string();

    eprintln!("[auto-convert] converting {input} → {tmp_path}");
    let req = ConvertRequest {
        input: input.to_string(),
        output: tmp_path.clone(),
        layout_w,
        layout_h,
        layout_em,
        page_w_pt: pw,
        page_h_pt: ph,
        auto_orient: ao,
    };
    convert_to_pdf(&req).map_err(|e| anyhow::anyhow!("convert failed: {e}"))?;

    Ok(Some((tmp, tmp_path)))
}

/// 直した一時コピーを入力にしたときの、レスポンスの `input_bytes` (と `ratio`) を、元のファイルのサイズに
/// 戻す。`replaced` が偽 (コピーを使っていない) なら、何もしない。
fn restore_input_size(json: String, original: &str, replaced: bool) -> String {
    if !replaced {
        return json;
    }
    let Ok(orig_bytes) = std::fs::metadata(original).map(|m| m.len()) else {
        return json;
    };
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&json) else {
        return json;
    };
    let Some(obj) = v.as_object_mut() else {
        return json;
    };
    if !obj.contains_key("input_bytes") {
        return json;
    }
    obj.insert("input_bytes".into(), orig_bytes.into());
    if let (Some(out), true) = (
        obj.get("output_bytes").and_then(|x| x.as_u64()),
        obj.contains_key("ratio"),
    ) {
        let ratio = if orig_bytes > 0 {
            out as f64 / orig_bytes as f64
        } else {
            1.0
        };
        obj.insert("ratio".into(), serde_json::json!(ratio));
    }
    serde_json::to_string(&v).unwrap_or(json)
}

/// JSON リクエストをディスパッチして JSON レスポンスを返す
pub fn dispatch_json(line: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Tagged {
        cmd: String,
    }

    let tag: Tagged = match serde_json::from_str(line) {
        Ok(t) => t,
        Err(e) => return err_json(&format!("JSON parse error: {e}")),
    };

    // ? を使うためにクロージャで包んで即時実行する
    let result: anyhow::Result<String> = (|| {
        // JSON から layout パラメータを取り出す共通ヘルパー
        // 各コマンドの JSON に layout_w/h/em が含まれていれば使用する
        #[derive(serde::Deserialize, Default)]
        struct LayoutParams {
            #[serde(default)]
            layout_w: Option<f32>,
            #[serde(default)]
            layout_h: Option<f32>,
            #[serde(default)]
            layout_em: Option<f32>,
            #[serde(default)]
            page_w_pt: Option<f32>,
            #[serde(default)]
            page_h_pt: Option<f32>,
            #[serde(default)]
            auto_orient: Option<bool>,
        }
        let lp: LayoutParams = serde_json::from_str(line).unwrap_or_default();
        let (lw, lh, lem) = (lp.layout_w, lp.layout_h, lp.layout_em);
        let (pw_pt, ph_pt) = (lp.page_w_pt, lp.page_h_pt);
        let auto_orient = lp.auto_orient;

        match tag.cmd.as_str() {
            "info" => {
                #[derive(serde::Deserialize)]
                struct Req {
                    path: String,
                    #[serde(default)]
                    fonts: bool,
                }
                let r: Req = serde_json::from_str(line)?;

                // 非 PDF は lw/lh/lem を考慮して一時 PDF に変換してから info 取得
                // ページサイズの指定 (ビューワー) があれば、画像はその寸法に収めた PDF のページ情報を返す。
                // 指定が無ければ自然サイズ (1 画素 = 1pt)。
                // 変換結果はキャッシュを使う (同じファイル・同じ指定なら、2 回目以降は変換しない)。
                let cached = converted_copy_cached(&r.path, lw, lh, lem, pw_pt, ph_pt, auto_orient);
                let cached_path = cached.as_ref().map(|c| c.path());
                let _tmp = if cached.is_some() {
                    None
                } else {
                    auto_convert_if_needed(&r.path, lw, lh, lem, pw_pt, ph_pt, auto_orient)?
                };
                let converted = cached.is_some() || _tmp.is_some();
                let actual_path = if let Some(ref p) = cached_path {
                    p.as_str()
                } else if let Some((_, ref p)) = _tmp {
                    p.as_str()
                } else {
                    &r.path
                };

                let mut resp = if r.fonts {
                    crate::info::info_with_fonts(actual_path)?
                } else {
                    crate::info::info(actual_path)?
                };

                // 変換した場合は file_size を元ファイルのサイズに戻す
                if converted {
                    resp.file_size = std::fs::metadata(&r.path).map(|m| m.len()).unwrap_or(0);
                }

                Ok(serde_json::to_string(&resp)?)
            }
            "render" => {
                let req: crate::render::RenderRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::render::render(&req)?)?)
            }
            "trim" => {
                let mut req: crate::trim::TrimRequest = serde_json::from_str(line)?;
                /* トリムは自然サイズで変換してから行う。ページサイズへのフィットは
                 * トリム後にフロント側で compose_imposition_pdf(1-up) で行う
                 * （マージンを自然サイズ基準のまま使えるようにするため）。 */
                let orig_in = req.input.clone();
                let _tmp = auto_convert_if_needed(&orig_in, lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                let json = serde_json::to_string(&crate::trim::trim(&req)?)?;
                Ok(restore_input_size(
                    json,
                    &orig_in,
                    _tmp.is_some() && crate::convert::is_pdf(&orig_in),
                ))
            }
            "crop_to_page" => {
                let mut req: crate::trim::CropToPageRequest = serde_json::from_str(line)?;
                let orig_in = req.input.clone();
                let fixed = crate::font_gidfix_lopdf::fixed_tempfile(&orig_in);
                if let Some(t) = &fixed {
                    req.input = t.path().to_string_lossy().to_string();
                }
                let json = serde_json::to_string(&crate::trim::crop_to_page(&req)?)?;
                Ok(restore_input_size(json, &orig_in, fixed.is_some()))
            }
            "compress" => {
                #[derive(serde::Deserialize)]
                struct Req {
                    #[serde(default)]
                    rewrite: bool,
                    #[serde(default)]
                    rewrite_options: Option<String>,
                    #[serde(default)]
                    fallback_gc: Option<i32>,
                    #[serde(default)]
                    fallback_clean: bool,
                    #[serde(default)]
                    fallback_sanitize: bool,
                    #[serde(default)]
                    fallback_compress_images: Option<bool>,
                    #[serde(default)]
                    fallback_compress_fonts: Option<bool>,
                    /// Type3 検出時のラスタライズ DPI（省略時 150）
                    #[serde(default)]
                    rasterize_dpi: Option<f32>,
                    /// Type3 検出時の JPEG 品質（省略時 85）
                    #[serde(default)]
                    rasterize_quality: Option<i32>,
                    #[serde(flatten)]
                    inner: crate::compress::CompressRequest,
                }
                let mut r: Req = serde_json::from_str(line)?;
                let orig_in = r.inner.input.clone();
                let _tmp = auto_convert_if_needed(&orig_in, lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    r.inner.input = tmp_path.clone();
                }

                let resp = if r.rewrite {
                    let opts = r
                        .rewrite_options
                        .as_deref()
                        .unwrap_or(crate::compress::REWRITE_OPTIONS_DEFAULT);
                    let fallback = {
                        use crate::compress::{
                            RewriteFallbackParams, parse_rewrite_opt_bool, parse_rewrite_opt_i32,
                        };
                        RewriteFallbackParams {
                            garbage_level: r
                                .fallback_gc
                                .or_else(|| parse_rewrite_opt_i32(opts, "garbage")),
                            clean: r.fallback_clean
                                || parse_rewrite_opt_bool(opts, "clean").unwrap_or(false),
                            sanitize: r.fallback_sanitize
                                || parse_rewrite_opt_bool(opts, "sanitize").unwrap_or(false),
                            compress_images: r
                                .fallback_compress_images
                                .or_else(|| parse_rewrite_opt_bool(opts, "compress-images")),
                            compress_fonts: r
                                .fallback_compress_fonts
                                .or_else(|| parse_rewrite_opt_bool(opts, "compress-fonts")),
                            merge_fonts: Some(
                                parse_rewrite_opt_bool(opts, "merge_fonts").unwrap_or(false),
                            ),
                            object_stream: Some(
                                parse_rewrite_opt_bool(opts, "object_stream").unwrap_or(false),
                            ),
                            rasterize_dpi: r.rasterize_dpi,
                            rasterize_quality: r.rasterize_quality,
                        }
                    };
                    crate::compress::rewrite(&r.inner.input, &r.inner.output, opts, &fallback)?
                } else {
                    crate::compress::compress(&r.inner)?
                };
                Ok(restore_input_size(
                    serde_json::to_string(&resp)?,
                    &orig_in,
                    _tmp.is_some() && crate::convert::is_pdf(&orig_in),
                ))
            }
            "split" => {
                let mut req: crate::split::SplitRequest = serde_json::from_str(line)?;
                let _tmp =
                    auto_convert_if_needed(&req.input.clone(), lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(&crate::split::split(&req)?)?)
            }
            "merge" => {
                // merge は複数入力。各ファイルをチェックして非 PDF を変換する
                let mut req: crate::merge::MergeRequest = serde_json::from_str(line)?;
                let mut tmps: Vec<(tempfile::NamedTempFile, String)> = Vec::new();
                for input in req.inputs.iter_mut() {
                    if let Some(converted) =
                        auto_convert_if_needed(input, lw, lh, lem, pw_pt, ph_pt, auto_orient)?
                    {
                        *input = converted.1.clone();
                        tmps.push(converted);
                    }
                }
                let res = crate::merge::merge(&req)?;
                drop(tmps); // 一時ファイルを削除
                Ok(serde_json::to_string(&res)?)
            }
            "rotate" => {
                let mut req: crate::rotate::RotateRequest = serde_json::from_str(line)?;
                let _tmp = auto_convert_if_needed(
                    &req.input.clone(),
                    lw,
                    lh,
                    lem,
                    pw_pt,
                    ph_pt,
                    auto_orient,
                )?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(&crate::rotate::rotate(&req)?)?)
            }
            "reorder" => {
                let mut req: crate::reorder::ReorderRequest = serde_json::from_str(line)?;
                let _tmp = auto_convert_if_needed(
                    &req.input.clone(),
                    lw,
                    lh,
                    lem,
                    pw_pt,
                    ph_pt,
                    auto_orient,
                )?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(&crate::reorder::reorder(&req)?)?)
            }
            "sanitize_hidden" => {
                let mut req: crate::stext::SanitizeRequest = serde_json::from_str(line)?;
                // 文字コードが GID の CID フォントがあれば、直した一時コピーを入力にする
                // (スレッドの終了まで、一時ファイルを持つ)
                let fixed = crate::font_gidfix_lopdf::fixed_tempfile(&req.input);
                if let Some(t) = &fixed {
                    req.input = t.path().to_string_lossy().to_string();
                }
                // スタックサイズを 32MB に増やして実行（Windows デフォルト 1MB では不足）
                let result = std::thread::Builder::new()
                    .stack_size(32 * 1024 * 1024)
                    .spawn(move || crate::stext::sanitize_hidden_text(&req))
                    .map_err(|e| anyhow::anyhow!("thread spawn: {e}"))?
                    .join()
                    .map_err(|_| anyhow::anyhow!("thread panicked"))??;
                drop(fixed);
                Ok(serde_json::to_string(&result)?)
            }

            "render_imposition" => {
                let req: crate::stext::RenderImpositionRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::stext::render_imposition(
                    &req,
                )?)?)
            }

            "rasterize_imposition" => {
                let mut req: crate::stext::RasterizeImpositionRequest = serde_json::from_str(line)?;
                let _tmp =
                    auto_convert_if_needed(&req.input.clone(), lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(&crate::stext::rasterize_imposition(
                    &req,
                )?)?)
            }

            "split_imposition_pdf" => {
                let mut req: crate::stext::SplitImpositionPdfRequest = serde_json::from_str(line)?;
                let _tmp =
                    auto_convert_if_needed(&req.input.clone(), lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(&crate::stext::split_imposition_pdf(
                    &req,
                )?)?)
            }

            "compose_imposition_pdf" => {
                let mut req: crate::stext::ComposeImpositionPdfRequest =
                    serde_json::from_str(line)?;
                let _tmp =
                    auto_convert_if_needed(&req.input.clone(), lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(
                    &crate::stext::compose_imposition_pdf(&req)?,
                )?)
            }

            "compose_imposition_pdf_keep_text" => {
                let mut req: crate::stext::ComposeImpositionPdfKeepTextRequest =
                    serde_json::from_str(line)?;
                let _tmp =
                    auto_convert_if_needed(&req.input.clone(), lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(
                    &crate::stext::compose_imposition_pdf_keep_text(&req)?,
                )?)
            }

            "split_cell_render" => {
                let mut req: crate::stext::SplitCellRenderRequest = serde_json::from_str(line)?;
                let _tmp =
                    auto_convert_if_needed(&req.input.clone(), lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    req.input = tmp_path.clone();
                }
                Ok(serde_json::to_string(&crate::stext::split_cell_render(
                    &req,
                )?)?)
            }

            "detect_control_chars" => {
                let req: crate::stext::DetectControlCharsRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::stext::detect_control_chars(
                    &req,
                )?)?)
            }

            "detect_buried" => {
                let req: crate::stext::DetectBuriedRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::stext::detect_buried_text(
                    &req,
                )?)?)
            }

            "detect_tiny" => {
                let req: crate::stext::DetectTinyRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::stext::detect_tiny_text(
                    &req,
                )?)?)
            }

            "detect_low_contrast" => {
                let req: crate::stext::DetectLowContrastRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(
                    &crate::stext::detect_low_contrast_text(&req)?,
                )?)
            }

            "detect_transparent" => {
                let req: crate::stext::DetectTransparentRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(
                    &crate::stext::detect_transparent_text(&req)?,
                )?)
            }

            "page_text" => {
                let req: crate::stext::PageTextRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::stext::get_page_text(&req)?)?)
            }
            "search" => {
                let req: crate::stext::SearchRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::stext::search_page(&req)?)?)
            }
            "page_links" => {
                let req: crate::stext::PageLinksRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::stext::get_page_links(&req)?)?)
            }
            "convert" => {
                let req: crate::convert::ConvertRequest = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&crate::convert::convert_to_pdf(
                    &req,
                )?)?)
            }
            "rasterize" => {
                #[derive(serde::Deserialize)]
                struct Req {
                    input: String,
                    output: String,
                    #[serde(default)]
                    dpi: Option<f32>,
                    #[serde(default)]
                    quality: Option<i32>,
                    /// true=PNG埋め込み（可逆）, false/省略=JPEG埋め込み
                    #[serde(default)]
                    use_png: Option<bool>,
                    /// "1-3,5" 形式の1ベースページ指定。省略時は全ページ。
                    #[serde(default)]
                    pages: Option<String>,
                    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。
                    /// 1以下/省略=無効(既定)。2〜6でdpi<300の場合のみ有効化。
                    #[serde(default)]
                    supersample: Option<i32>,
                }
                let mut r: Req = serde_json::from_str(line)?;
                let orig_in = r.input.clone();
                let _tmp = auto_convert_if_needed(&orig_in, lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    r.input = tmp_path.clone();
                }
                let pages = r.pages.as_deref().map(parse_page_list).transpose()?;
                let json = serde_json::to_string(&crate::compress::rasterize_with_quality(
                    &r.input,
                    &r.output,
                    r.dpi.unwrap_or(150.0),
                    r.quality.unwrap_or(85),
                    r.use_png.unwrap_or(false),
                    pages.as_deref(),
                    r.supersample.unwrap_or(1),
                )?)?;
                Ok(restore_input_size(
                    json,
                    &orig_in,
                    _tmp.is_some() && crate::convert::is_pdf(&orig_in),
                ))
            }
            "rasterize_no_text" => {
                // 画像PDF化(フォント保持版) Stage 1 検証用コマンド。
                // rasterize と同じ入出力形式で、テキスト(Type3含む)を
                // 除外した背景画像のみを生成する。まだ元のテキストとの
                // 合成(Stage 2)は行わないため、出力PDFにテキストは無い。
                #[derive(serde::Deserialize)]
                struct Req {
                    input: String,
                    output: String,
                    #[serde(default)]
                    dpi: Option<f32>,
                    #[serde(default)]
                    quality: Option<i32>,
                    #[serde(default)]
                    use_png: Option<bool>,
                    #[serde(default)]
                    pages: Option<String>,
                }
                let mut r: Req = serde_json::from_str(line)?;
                let orig_in = r.input.clone();
                let _tmp = auto_convert_if_needed(&orig_in, lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    r.input = tmp_path.clone();
                }
                let pages = r.pages.as_deref().map(parse_page_list).transpose()?;
                let json =
                    serde_json::to_string(&crate::compress::rasterize_no_text_with_quality(
                        &r.input,
                        &r.output,
                        r.dpi.unwrap_or(150.0),
                        r.quality.unwrap_or(85),
                        r.use_png.unwrap_or(false),
                        pages.as_deref(),
                    )?)?;
                Ok(restore_input_size(
                    json,
                    &orig_in,
                    _tmp.is_some() && crate::convert::is_pdf(&orig_in),
                ))
            }
            "compose_image_pdf_keep_text" => {
                // 画像PDF化(フォント保持版) Stage 2。
                // 非テキスト要素を背景画像に焼き込み、前面テキスト
                // (Type3含む)はベクターのまま保持する。
                #[derive(serde::Deserialize)]
                struct Req {
                    input: String,
                    output: String,
                    #[serde(default)]
                    dpi: Option<f32>,
                    #[serde(default)]
                    quality: Option<i32>,
                    #[serde(default)]
                    use_png: Option<bool>,
                    #[serde(default)]
                    pages: Option<String>,
                    /// 高品質アンチエイリアス(スーパーサンプリング)倍率。
                    /// 1以下/省略=無効(既定)。2〜6でdpi<300の場合のみ有効化。
                    #[serde(default)]
                    supersample: Option<i32>,
                }
                let mut r: Req = serde_json::from_str(line)?;
                let orig_in = r.input.clone();
                let _tmp = auto_convert_if_needed(&orig_in, lw, lh, lem, None, None, None)?;
                if let Some((_, ref tmp_path)) = _tmp {
                    r.input = tmp_path.clone();
                }
                let pages = r.pages.as_deref().map(parse_page_list).transpose()?;
                let json = serde_json::to_string(
                    &crate::compress::compose_image_pdf_keep_text_with_quality(
                        &r.input,
                        &r.output,
                        r.dpi.unwrap_or(150.0),
                        r.quality.unwrap_or(85),
                        r.use_png.unwrap_or(false),
                        pages.as_deref(),
                        r.supersample.unwrap_or(1),
                    )?,
                )?;
                Ok(restore_input_size(
                    json,
                    &orig_in,
                    _tmp.is_some() && crate::convert::is_pdf(&orig_in),
                ))
            }
            "is_pdf" => {
                #[derive(serde::Deserialize)]
                struct Req {
                    path: String,
                }
                let r: Req = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&serde_json::json!({
                    "ok": true,
                    "result": crate::convert::is_pdf(&r.path)
                }))?)
            }
            "is_mupdf_supported" => {
                #[derive(serde::Deserialize)]
                struct Req {
                    path: String,
                }
                let r: Req = serde_json::from_str(line)?;
                Ok(serde_json::to_string(&serde_json::json!({
                    "ok": true,
                    "result": crate::convert::is_mupdf_supported(&r.path)
                }))?)
            }
            "set_metadata" => {
                #[derive(serde::Deserialize)]
                struct MetaField {
                    key: String,
                    value: String,
                }
                #[derive(serde::Deserialize)]
                struct Req {
                    path: String,
                    metadata: Vec<MetaField>,
                }
                //eprintln!("set_metadata");
                let r: Req = serde_json::from_str(line)?;
                let pairs: Vec<(String, String)> =
                    r.metadata.into_iter().map(|f| (f.key, f.value)).collect();
                crate::compress::set_metadata(&r.path, &pairs)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(serde_json::to_string(&serde_json::json!({ "ok": true }))?)
            }
            "get_image_metadata" => {
                #[derive(serde::Deserialize)]
                struct Req {
                    path: String,
                }
                let r: Req = serde_json::from_str(line)?;
                let pairs = crate::render::read_image_metadata(&r.path);
                let metadata: Vec<serde_json::Value> = pairs
                    .into_iter()
                    .map(|(k, v)| serde_json::json!({ "key": k, "value": v }))
                    .collect();
                Ok(serde_json::to_string(
                    &serde_json::json!({ "metadata": metadata }),
                )?)
            }
            "set_image_metadata" => {
                #[derive(serde::Deserialize)]
                struct MetaField {
                    key: String,
                    value: String,
                }
                #[derive(serde::Deserialize)]
                struct Req {
                    path: String,
                    metadata: Vec<MetaField>,
                    /// true の場合: 指定しなかったフィールドは既存値を保持（マージ）
                    /// false/省略: 渡したフィールドのみ書き込む（GUI のデフォルト動作）
                    #[serde(default)]
                    merge: bool,
                }
                let r: Req = serde_json::from_str(line)?;
                let mut pairs: Vec<(String, String)> =
                    r.metadata.into_iter().map(|f| (f.key, f.value)).collect();
                if r.merge {
                    // 既存メタデータを読み込んで new_fields でマージ
                    let existing = crate::render::read_image_metadata(&r.path);
                    let mut merged = existing;
                    for (new_key, new_val) in &pairs {
                        if new_val.trim().is_empty() {
                            merged.retain(|(k, _)| k != new_key);
                        } else if let Some(entry) = merged.iter_mut().find(|(k, _)| k == new_key) {
                            entry.1 = new_val.clone();
                        } else {
                            merged.push((new_key.clone(), new_val.clone()));
                        }
                    }
                    pairs = merged;
                }
                crate::render::write_image_metadata(&r.path, &pairs)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(serde_json::to_string(&serde_json::json!({ "ok": true }))?)
            }
            "sanitize_type3" => {
                let req: crate::stext::SanitizeType3Request = serde_json::from_str(line)?;
                let resp = crate::stext::sanitize_type3_text(&req)?;
                Ok(serde_json::to_string(&resp)?)
            }
            "embed_image_metadata" => {
                #[derive(serde::Deserialize)]
                struct Req {
                    image_path: String,
                    source_path: String,
                    #[serde(default)]
                    format: Option<String>,
                }
                let r: Req = serde_json::from_str(line)?;
                let metadata = crate::compress::collect_metadata(&r.source_path);
                if !metadata.is_empty() {
                    // 画像ファイルを読み込んでメタデータを埋め込んで上書き
                    let img_bytes = std::fs::read(&r.image_path)
                        .map_err(|e| anyhow::anyhow!("read image: {e}"))?;
                    let fmt = r.format.as_deref().unwrap_or("jpeg");
                    let out_bytes = if fmt == "png" {
                        crate::render::embed_metadata_png(img_bytes, &metadata)
                    } else {
                        crate::render::embed_metadata_jpeg(img_bytes, &metadata)
                    };
                    std::fs::write(&r.image_path, &out_bytes)
                        .map_err(|e| anyhow::anyhow!("write image: {e}"))?;
                }
                Ok(serde_json::to_string(&serde_json::json!({ "ok": true }))?)
            }
            cmd => Err(anyhow::anyhow!("unknown command: {cmd}")),
        }
    })();

    match result {
        Ok(s) => s,
        Err(e) => err_json(&e.to_string()),
    }
}

fn err_json(msg: &str) -> String {
    format!(
        r#"{{"ok":false,"error":{}}}"#,
        serde_json::to_string(msg).unwrap()
    )
}

pub fn parse_page_list(s: &str) -> anyhow::Result<Vec<i32>> {
    let mut pages = Vec::new();
    for part in s.split(',') {
        let part = part.trim();
        if let Some((a, b)) = part.split_once('-') {
            let start: i32 = a.trim().parse()?;
            let end: i32 = b.trim().parse()?;
            pages.extend(start..=end);
        } else {
            pages.push(part.parse()?);
        }
    }
    Ok(pages)
}

/// "1", "1-3", "1,3,5", "1-3,5,7" → 0始まりインデックスの Vec
pub fn parse_string_pages(s: &str) -> anyhow::Result<Vec<i32>> {
    let mut indices = Vec::new();
    for part in s.split(',') {
        let part = part.trim();
        if let Some((a, b)) = part.split_once('-') {
            let start: i32 = a.trim().parse()?;
            let end: i32 = b.trim().parse()?;
            for p in start..=end {
                indices.push(p - 1); // 1始まり → 0始まり
            }
        } else {
            let p: i32 = part.parse()?;
            indices.push(p - 1);
        }
    }
    Ok(indices)
}

// ── バッチレンダリング(export_images 用) ──────────────────────────────────────
// 元は main.rs の render_to_dir だったが、GUI (Tauri) からも直接呼べるように
// ライブラリ側へ移動。CLI 版は stdout に println! していたが、こちらは
// 呼び出し元が JSON を自由に扱えるよう Value を返す形にしている。

fn resolve_name_prefix_and_start(
    name_prefix: Option<&str>,
    start_number: Option<u32>,
    input_path: &str,
    _total: u32,
) -> (String, u32) {
    let raw = match name_prefix {
        Some(p) => p.to_string(),
        None => {
            let stem = std::path::Path::new(input_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("page");
            format!("{}_p", stem)
        }
    };

    // 末尾の連続する数字を取り出す
    let tail_digits: String = raw
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();

    if let Some(start) = start_number {
        // --page-start 明示: プレフィックスから末尾数字を除いてベースにする
        let base = if !tail_digits.is_empty() {
            raw[..raw.len() - tail_digits.len()].to_string()
        } else {
            raw
        };
        (base, start)
    } else if !tail_digits.is_empty() {
        // 末尾数字を開始番号として使う
        let start: u32 = tail_digits.parse().unwrap_or(1);
        let base = raw[..raw.len() - tail_digits.len()].to_string();
        (base, start)
    } else {
        // 末尾が区切り文字 or 純粋な文字列: 1始まり
        (raw, 1)
    }
}

/// 数値を表現するのに必要な桁数 (最低3桁)
fn digit_width(max_num: u32) -> u32 {
    let natural = if max_num == 0 {
        1
    } else {
        (max_num as f64).log10().floor() as u32 + 1
    };
    natural.max(3)
}

/// 複数ページをファイルとして書き出し、結果一覧を JSON (Value) で返す
#[allow(clippy::too_many_arguments)]
pub fn render_to_dir(
    path: &str,
    indices: &[i32],
    _total: u32,
    start_number: Option<u32>,
    name_prefix: Option<&str>,
    out_dir: &str,
    format: &str,
    quality: u8,
    dpi: u32,
    ext: &str,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    supersample_max: Option<i32>,
) -> anyhow::Result<serde_json::Value> {
    let (base, start_num) = resolve_name_prefix_and_start(
        name_prefix,
        start_number,
        path,
        indices.len() as u32, // ← 重要：今回の出力ページ数を使う
    );
    let mut file_list = Vec::new();

    let output_count = indices.len() as u32;
    let max_num = start_num + output_count.saturating_sub(1);
    let width = digit_width(max_num);

    for (seq, &page_index) in indices.iter().enumerate() {
        let num = start_num + seq as u32;
        let out_path = format!(
            "{}/{}{:0>width$}.{}",
            out_dir.trim_end_matches('/'),
            base,
            num,
            ext,
            width = width as usize
        );

        let req = crate::render::RenderRequest {
            path: path.to_string(),
            page_index,
            dpi,
            format: Some(format.to_string()),
            quality: Some(quality),
            output: Some(out_path.clone()),
            layout_w,
            layout_h,
            layout_em,
            supersample_max,
            engine: None,
            preview: None,
        };

        let resp = crate::render::render(&req)?;

        file_list.push(serde_json::json!({
            "page":     page_index + 1,
            "file":     out_path,
            "width_px": resp.width_px,
            "height_px": resp.height_px,
        }));
    }

    Ok(serde_json::json!({ "ok": true, "files": file_list }))
}

#[cfg(test)]
mod convert_cache_tests {
    use super::{convert_variant, page_fit};

    const NONE3: (Option<f32>, Option<f32>, Option<f32>) = (None, None, None);

    #[test]
    fn variant_of_images_depends_only_on_the_page_fit() {
        // 画像・SVG は、レイアウトの指定に影響されない
        let a = convert_variant("a.svg", (Some(450.0), Some(600.0), Some(12.0)), None, false);
        assert_eq!(a, convert_variant("b.PNG", NONE3, None, false));
        assert_eq!(a, "natural");
        // ページサイズの指定と向き自動で、別の変換になる
        let fit = Some((595.28, 841.89));
        let f1 = convert_variant("a.png", NONE3, fit, false);
        let f2 = convert_variant("a.png", NONE3, fit, true);
        assert_ne!(f1, a);
        assert_ne!(f1, f2);
        assert!(f1.starts_with("fit:"));
    }

    #[test]
    fn variant_of_documents_depends_only_on_the_layout() {
        let l1 = convert_variant(
            "a.epub",
            (Some(450.0), Some(600.0), Some(12.0)),
            None,
            false,
        );
        let l2 = convert_variant(
            "a.epub",
            (Some(450.0), Some(600.0), Some(14.0)),
            None,
            false,
        );
        assert_ne!(l1, l2);
        // 文書は、ページサイズの指定に影響されない
        let fit = Some((595.28, 841.89));
        assert_eq!(
            l1,
            convert_variant("a.epub", (Some(450.0), Some(600.0), Some(12.0)), fit, true)
        );
        assert!(l1.starts_with("layout:"));
    }

    #[test]
    fn page_fit_needs_both_sides_to_be_positive() {
        assert_eq!(page_fit(Some(10.0), Some(20.0)), Some((10.0, 20.0)));
        assert_eq!(page_fit(Some(10.0), None), None);
        assert_eq!(page_fit(Some(0.0), Some(20.0)), None);
        assert_eq!(page_fit(Some(-1.0), Some(20.0)), None);
        assert_eq!(page_fit(None, None), None);
    }
}
