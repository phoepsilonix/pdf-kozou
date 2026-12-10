// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src-tauri/src/commands/core.rs
//
// pdf-kozou-core を直接リンクして呼び出す Tauri コマンド群。
//
// 以前は別プロセス(sidecar)として起動し、stdin/stdout 経由で JSON をやり取り
// していたが、Android/iOS では外部プロセスの起動ができないため廃止した。
// 現在は pdf_kozou_core クレートを rlib として直接リンクし、
// pdf_kozou_core::api::dispatch_json() をそのままインプロセスで呼び出す。
// JSON のプロトコル(cmd フィールドを持つリクエスト/レスポンス)は
// sidecar 時代と完全に同じなので、各 #[tauri::command] 関数側の実装は
// 変更していない。

use crate::error::{Error, Result};
use serde_json::Value;

/// 通常の core 呼び出しの待ち時間の上限。
const CORE_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// JSON モードで core を呼ぶ（旧: stdin 経由 → 現: 直接関数呼び出し）
///
/// MuPDF 処理は CPU バウンドで時間がかかりうるため、tokio の非同期ランタイムを
/// ブロックしないよう spawn_blocking の中で実行する。
/// 120 秒を超えるとタイムアウトとして Err を返す(軽い処理向け)。
async fn call_core_json(cmd: &str, payload: Value) -> Result<Value> {
    call_core_json_with_timeout(cmd, payload, Some(CORE_CALL_TIMEOUT)).await
}

/// 時間制限なしで core を呼ぶ。
///
/// 圧縮・画像PDF化・キープテキストなど、ページ数や画像の大きさに応じて数分かかる
/// 処理向け。タイムアウトしても spawn_blocking 側の処理は止まらず、出力ファイルは
/// 後から書き上がるのに画面上はエラー扱いになってしまうため、処理の終了まで待つ。
async fn call_core_json_long(cmd: &str, payload: Value) -> Result<Value> {
    call_core_json_with_timeout(cmd, payload, None).await
}

async fn call_core_json_with_timeout(
    cmd: &str,
    mut payload: Value,
    timeout: Option<std::time::Duration>,
) -> Result<Value> {
    payload["cmd"] = serde_json::Value::String(cmd.to_string());
    let json_line = serde_json::to_string(&payload).map_err(|e| Error::Core(e.to_string()))?;

    let task = tokio::task::spawn_blocking(move || pdf_kozou_core::api::dispatch_json(&json_line));
    let response = match timeout {
        Some(limit) => tokio::time::timeout(limit, task)
            .await
            .map_err(|_| Error::Core(format!("core call timed out ({}s)", limit.as_secs())))?,
        None => task.await,
    }
    .map_err(|e| Error::Core(format!("core task join error: {e}")))?;

    if response.trim().is_empty() {
        return Err(Error::Core("core returned empty output".into()));
    }

    let value: Value = serde_json::from_str(&response)
        .map_err(|e| Error::Core(format!("JSON parse error: {e}\nraw: {response}")))?;

    if value.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown core error");
        return Err(Error::Core(msg.to_string()));
    }

    Ok(value)
}

// ── Tauri コマンド ────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn get_pdf_info(
    path: String,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    page_w_pt: Option<f32>,
    page_h_pt: Option<f32>,
    auto_orient: Option<bool>,
) -> Result<Value> {
    // dispatch_json 側の "info" ハンドラが auto_convert_if_needed を内部で
    // 呼んでおり、PDF の場合は no-op になるため、PDF/非PDF を区別せず
    // 常に layout パラメータを渡してよい（sidecar 時代の --convert 分岐は不要）。
    call_core_json(
        "info",
        serde_json::json!({
            "path": path,
            "fonts": false,
            "layout_w": layout_w,
            "layout_h": layout_h,
            "layout_em": layout_em,
            // 画像のページサイズ指定 (ビューワー)。無ければ自然サイズ
            "page_w_pt": page_w_pt,
            "page_h_pt": page_h_pt,
            "auto_orient": auto_orient,
        }),
    )
    .await
}

/// 描画エンジン (MuPDF / hayro) の切替状態。
/// `available`: このビルドで選べるエンジン。hayro feature 無しなら ["mupdf"] のみ。
#[tauri::command]
pub fn get_render_engine_info() -> Value {
    let mut available = vec!["mupdf"];
    if pdf_kozou_core::render::hayro_available() {
        available.extend(["auto", "hayro"]);
    }
    serde_json::json!({
        "available": available,
        "current": pdf_kozou_core::render::default_engine_name(),
    })
}

/// PDF 操作 (結合・分割・回転・トリミング・情報・メタデータ・面付け) の実装エンジンの状態。
/// auto = lopdf を試し失敗時 MuPDF へ / mupdf = MuPDF のみ / lopdf = lopdf のみ (フォールバックなし)
#[tauri::command]
pub fn get_backend_info() -> Value {
    serde_json::json!({
        "available": ["auto", "mupdf", "lopdf"],
        "current": pdf_kozou_core::backend::current_name(),
    })
}

/// PDF 操作の実装エンジンを設定する ("auto" | "mupdf" | "lopdf")。
#[tauri::command]
pub fn set_pdf_backend(backend: String) -> Result<()> {
    pdf_kozou_core::backend::set_backend(&backend).map_err(Error::Core)
}

/// 補正 (文字コードが GID の CID キー付き CFF フォント — Canva の PDF の ◀ ★ など — の charset を
/// 直し、MuPDF・Firefox・モバイルのブラウザなど、charset で CID を引くビューワでも表示できるようにする。
/// 行列が壊れたグラデーション — Canva の影など — も直し、Windows の Edge でも文字が出るようにする)
/// のオン・オフの状態。lopdf・MuPDF のどちらのモードでも、同じ設定で動く。
/// `current`: "on" | "off"。
#[tauri::command]
pub fn get_gid_fix_info() -> Value {
    serde_json::json!({
        "current": pdf_kozou_core::gid_fix::current_name(),
    })
}

/// MuPDF 実装のテキスト保持版の、覆い層の出力方式の状態。
/// `current`: "classic" (覆い層を RGBA の画像にして重ねる。従来) | "vector" (覆い層を元の部品のまま重ねる)。
#[tauri::command]
pub fn get_keeptext_mode_info() -> Value {
    serde_json::json!({
        "current": pdf_kozou_core::keeptext_mode::current_name(),
    })
}

/// MuPDF 実装のテキスト保持版の、覆い層の出力方式を設定する ("classic" | "vector")。
#[tauri::command]
pub fn set_keeptext_mode(mode: String) -> Result<()> {
    pdf_kozou_core::keeptext_mode::set_mode(&mode).map_err(Error::Core)
}

/// 補正が必要なものの数 (文字コードが GID のフォント + 行列が壊れたグラデーション。補正のオン・オフにかかわらず数える)。PDF でない・読めないときは 0。
/// 補正がオフのときに、必要なファイルを知らせ、出力前に確認するために使う。
/// 初めて数えるときは PDF を読むので、別スレッドで実行する。
#[tauri::command]
pub async fn get_gid_fix_need(path: String) -> Result<Value> {
    let count =
        tokio::task::spawn_blocking(move || pdf_kozou_core::gid_fix::fixable_font_count(&path))
            .await
            .map_err(|e| Error::Core(format!("core task join error: {e}")))?;
    Ok(serde_json::json!({ "count": count }))
}

/// GID 補正のオン・オフを設定する ("on" | "off")。以降の読み込み・描画から反映される。
#[tauri::command]
pub fn set_gid_fix(mode: String) -> Result<()> {
    pdf_kozou_core::gid_fix::set_enabled(&mode).map_err(Error::Core)
}

/// プロセス全体の既定の描画エンジンを設定する ("mupdf" | "auto" | "hayro")。
/// 以降の render_page / export_images など render::render を通る描画に反映される。
#[tauri::command]
pub fn set_render_engine(engine: String) -> Result<()> {
    pdf_kozou_core::render::set_default_engine(&engine).map_err(Error::Core)
}

/// hayro の細線・文字の太らせ補正の状態。
/// `mode`: "on" (推奨値) | "off" (太らせない) | "custom"。
/// `path` / `text`: 現在有効な画素幅 (パス / テキスト)。
/// `recommended_path` / `recommended_text`: 「オン」の画素幅。
#[tauri::command]
pub fn get_hayro_stroke_info() -> Value {
    let st = pdf_kozou_core::render::hayro_min_stroke_state();
    serde_json::json!({
        "mode": st.mode,
        "path": st.path,
        "text": st.text,
        "recommended_path": st.recommended_path,
        "recommended_text": st.recommended_text,
    })
}

/// hayro の細線・文字の太らせ補正を設定する ("on" | "off" | "<パス>,<テキスト>" (画素幅))。
/// 以降の hayro 描画に反映される。
#[tauri::command]
pub fn set_hayro_stroke(spec: String) -> Result<()> {
    pdf_kozou_core::render::set_hayro_min_stroke(&spec).map_err(Error::Core)
}

/// hayro 描画結果の JPEG エンコード設定の状態。
/// `subsampling`: 色差サブサンプリング (444 | 422 | 420)。
/// `trellis`: トレリス量子化 (ビューワーの描画では、この設定にかかわらず使わない)。
#[tauri::command]
pub fn get_hayro_jpeg_info() -> Value {
    let st = pdf_kozou_core::render::hayro_jpeg_options_state();
    serde_json::json!({
        "subsampling": st.subsampling,
        "trellis": st.trellis,
    })
}

/// hayro 描画結果の JPEG エンコード設定を変更する ("<サブサンプリング>[,trellis]")。
/// 以降の hayro 描画に反映される。
#[tauri::command]
pub fn set_hayro_jpeg(spec: String) -> Result<()> {
    pdf_kozou_core::render::set_hayro_jpeg_options(&spec).map_err(Error::Core)
}

#[tauri::command]
// Tauri コマンドの引数名はフロントエンドとの IPC 契約のため、構造体化しない。
#[allow(clippy::too_many_arguments)]
pub async fn render_page(
    path: String,
    page: i32,
    dpi: u32,
    format: Option<String>,
    quality: Option<u8>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    page_w_pt: Option<f32>,
    page_h_pt: Option<f32>,
    auto_orient: Option<bool>,
) -> Result<Value> {
    // sidecar 時代の CLI 単ページレンダリング処理(main.rs の
    // Commands::Render 単ページ分岐)と同じ手順を踏襲する:
    //   SVG のみ事前に PDF へ変換してからレンダリングする
    //  （MuPDF が SVG を直接開くと luminance マスクを解釈できず
    //    透過部分が黒くなるため）。
    let format = format.unwrap_or_else(|| "jpeg".into());
    let quality = quality.unwrap_or(85);

    let response = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        tokio::task::spawn_blocking(move || -> std::result::Result<String, String> {
            // 画像は、ページサイズの指定 (ビューワーの設定) があれば、その寸法に収めた PDF にして描く。
            // 指定が無いときは、SVG だけを自然サイズの PDF にする。変換結果はキャッシュを使い、
            // ページ送りやズームのたびに変換し直さない。
            let is_svg = pdf_kozou_core::convert::is_svg(&path);
            let converted = pdf_kozou_core::api::converted_copy_for_render(
                &path,
                page_w_pt,
                page_h_pt,
                auto_orient,
            );
            if is_svg && converted.is_none() {
                return Err(format!("SVG の PDF 変換に失敗しました: {path}"));
            }
            let actual_path = match &converted {
                Some(t) => t.path(),
                None => path,
            };

            let req = pdf_kozou_core::render::RenderRequest {
                path: actual_path,
                page_index: page,
                dpi,
                format: Some(format),
                quality: Some(quality),
                output: None,
                layout_w,
                layout_h,
                layout_em,
                supersample_max: None,
                engine: None,
                // ビューワー等の画面表示用。トレリス量子化は使わない
                preview: Some(true),
            };
            let resp = pdf_kozou_core::render::render(&req).map_err(|e| e.to_string())?;
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }),
    )
    .await
    .map_err(|_| Error::Core("render call timed out (120s)".into()))?
    .map_err(|e| Error::Core(format!("core task join error: {e}")))?
    .map_err(Error::Core)?;

    serde_json::from_str(&response)
        .map_err(|e| Error::Core(format!("JSON parse error: {e}\nraw: {response}")))
}

#[tauri::command]
pub async fn trim_pdf(request: Value) -> Result<Value> {
    call_core_json("trim", request).await
}

/// トリミング済み PDF のページサイズを CropBox に合わせる（MediaBox ← CropBox）。
/// CropBox が MediaBox と異なるページだけが対象。枠外の内容は消えないため、
/// 物理削除したい場合は先に compress の redact_outside_crop を通すこと。
#[tauri::command]
pub async fn crop_to_page_pdf(request: Value) -> Result<Value> {
    call_core_json("crop_to_page", request).await
}

/// 非 PDF ファイル（EPUB, XPS, HTML, CBZ, 画像等）を PDF に変換する
/// layout_w/h/em: リフロー可能文書（DOCX, EPUB, HTML）のレイアウト指定 (pt)
/// 省略時はデフォルト値（w=450, h=600, em=12）が使用される
#[tauri::command]
pub async fn convert_to_pdf(
    input: String,
    output: String,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
) -> Result<Value> {
    let mut payload = serde_json::json!({
        "input": input,
        "output": output,
    });
    if let Some(w) = layout_w {
        payload["layout_w"] = w.into();
    }
    if let Some(h) = layout_h {
        payload["layout_h"] = h.into();
    }
    if let Some(em) = layout_em {
        payload["layout_em"] = em.into();
    }
    call_core_json("convert", payload).await
}

/// MuPDF がそのファイルを開けるか確認する（sidecar 経由）
/// → pdf_kozou_core を直接リンクせず sidecar プロセス経由で呼び出す
#[tauri::command]
pub async fn is_mupdf_supported(path: String) -> Result<bool> {
    let res = call_core_json("is_mupdf_supported", serde_json::json!({ "path": path })).await?;
    Ok(res["result"].as_bool().unwrap_or(false))
}

/// ファイルが PDF かどうかを確認する（sidecar 経由）
/// → pdf_kozou_core を直接リンクせず sidecar プロセス経由で呼び出す
#[tauri::command]
pub async fn is_pdf_file(path: String) -> Result<bool> {
    let res = call_core_json("is_pdf", serde_json::json!({ "path": path })).await?;
    Ok(res["result"].as_bool().unwrap_or(false))
}
/// 隠しテキストの文字コードをスペースに置き換える（試験的機能）
///
/// ⚠ 全ての隠しテキスト手法を網羅できる保証はありません。
///   本機能の使用による損害について開発者は責任を負いません。
#[tauri::command]
pub async fn sanitize_hidden_text(request: Value) -> Result<Value> {
    call_core_json("sanitize_hidden", request).await
}

#[tauri::command]
pub async fn sanitize_type3_text(request: Value) -> Result<Value> {
    call_core_json("sanitize_type3", request).await
}

/// base64エンコードされた画像データをファイルに保存する
/// パスの区切り文字（/ と \）の混在をRustのPathで正規化する
#[tauri::command]
pub async fn save_base64_image(
    data: String,
    path: String,
    source_path: Option<String>,
) -> Result<Value> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .map_err(|e| Error::Core(format!("base64 decode: {e}")))?;

    // スラッシュ混在を正規化（Windows対応）
    let normalized = std::path::Path::new(&path);
    if let Some(parent) = normalized.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::Core(format!("mkdir: {e}")))?;
    }
    std::fs::write(normalized, &bytes)
        .map_err(|e| Error::Core(format!("write {:?}: {e}", normalized)))?;

    // メタデータ埋め込み: source_path が指定された場合は
    // コアバイナリ経由で EXIF/PNG テキストチャンクを書き込む
    if let Some(src) = source_path {
        let ext = normalized
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let fmt = if ext == "png" { "png" } else { "jpeg" };
        // fire-and-forget: メタデータ埋め込み失敗は画像保存には影響しない
        let _ = call_core_json(
            "embed_image_metadata",
            serde_json::json!({
                "image_path": path,
                "source_path": src,
                "format": fmt,
            }),
        )
        .await;
    }

    Ok(serde_json::json!({ "ok": true, "path": normalized.to_string_lossy() }))
}

/// N-up / 製本 面付けレンダリング
/// 複数ページを1枚のpixmapに直接レンダリング（JPEG/PNG圧縮1回のみ）
#[tauri::command]
pub async fn render_imposition(request: Value) -> Result<Value> {
    call_core_json("render_imposition", request).await
}

/// 面付け画像PDF出力
/// 各シート（cols*rows ページ）を1枚に合成し、1つのPDFページとして埋め込む。
/// 例: A4×4ページ booklet → A3×2ページの見開き製本PDF
#[tauri::command]
pub async fn rasterize_imposition(request: Value) -> Result<Value> {
    // 出力先ディレクトリを自動作成
    if let Some(out) = request.get("output").and_then(|v| v.as_str())
        && let Some(parent) = std::path::Path::new(out).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| Error::Core(format!("mkdir: {e}")))?;
    }
    call_core_json("rasterize_imposition", request).await
}

/// 面付け解除 → 画像PDF出力
/// A3見開きなどを左右(または2×2)に分割し、読み順に並べた画像PDFを作る。
/// 例: A3×2ページ(booklet) → A4×4ページ(読み順)
#[tauri::command]
pub async fn split_imposition_pdf(request: Value) -> Result<Value> {
    if let Some(out) = request.get("output").and_then(|v| v.as_str())
        && let Some(parent) = std::path::Path::new(out).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| Error::Core(format!("mkdir: {e}")))?;
    }
    call_core_json("split_imposition_pdf", request).await
}

/// 面付け結合（ベクター保持）→ 通常PDF出力
/// n-up / 見開き製本 / ページサイズ変更。各元ページを出力ページ上に再生するため
/// テキスト・ベクターが保持される（ラスタ化しない）。
/// 例: A4×4ページ → A3×2ページ(見開き製本)
#[tauri::command]
pub async fn compose_imposition_pdf(request: Value) -> Result<Value> {
    if let Some(out) = request.get("output").and_then(|v| v.as_str())
        && let Some(parent) = std::path::Path::new(out).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| Error::Core(format!("mkdir: {e}")))?;
    }
    call_core_json_long("compose_imposition_pdf", request).await
}

/// compose_imposition_pdf のキープテキスト版。非テキスト要素はシート単位で
/// 1枚の背景ラスタに焼き込み、テキストは保持したまま重ねる。
#[tauri::command]
pub async fn compose_imposition_pdf_keep_text(request: Value) -> Result<Value> {
    if let Some(out) = request.get("output").and_then(|v| v.as_str())
        && let Some(parent) = std::path::Path::new(out).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| Error::Core(format!("mkdir: {e}")))?;
    }
    call_core_json_long("compose_imposition_pdf_keep_text", request).await
}

/// 面付け解除した1セルを画像(JPEG/PNG/SVG)としてレンダリングし base64 で返す。
/// 個別画像ファイル出力用。
#[tauri::command]
pub async fn split_cell_render(request: Value) -> Result<Value> {
    call_core_json("split_cell_render", request).await
}

/// 特殊制御文字（ゼロ幅・双方向制御・タグ文字等）を検出
#[tauri::command]
pub async fn detect_control_chars(
    path: String,
    page: i32,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
) -> Result<Value> {
    call_core_json(
        "detect_control_chars",
        serde_json::json!({
            "path": path,
            "page": page,
            "layout_w": layout_w,
            "layout_h": layout_h,
            "layout_em": layout_em,
        }),
    )
    .await
}

/// 後から描画された不透明オブジェクトに覆われたテキストを検出
#[tauri::command]
pub async fn detect_buried_text(
    path: String,
    page: i32,
    cover_ratio: Option<f32>,
    image_alpha_threshold: Option<f32>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
) -> Result<Value> {
    call_core_json(
        "detect_buried",
        serde_json::json!({
            "path": path,
            "page": page,
            "cover_ratio": cover_ratio,
            "image_alpha_threshold": image_alpha_threshold,
            "layout_w": layout_w,
            "layout_h": layout_h,
            "layout_em": layout_em,
        }),
    )
    .await
}

/// フォントサイズが size_threshold pt 以下の文字を検出
#[tauri::command]
pub async fn detect_tiny_text(
    path: String,
    page: i32,
    size_threshold: Option<f32>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
) -> Result<Value> {
    call_core_json(
        "detect_tiny",
        serde_json::json!({
            "path": path,
            "page": page,
            "size_threshold": size_threshold,
            "layout_w": layout_w,
            "layout_h": layout_h,
            "layout_em": layout_em,
        }),
    )
    .await
}

/// 文字色と背景色のコントラスト比が contrast_threshold 以下の文字を検出
#[tauri::command]
pub async fn detect_low_contrast_text(
    path: String,
    page: i32,
    contrast_threshold: Option<f32>,
    ratio_threshold: Option<f32>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
) -> Result<Value> {
    call_core_json(
        "detect_low_contrast",
        serde_json::json!({
            "path": path,
            "page": page,
            "contrast_threshold": contrast_threshold,
            "ratio_threshold": ratio_threshold,
            "layout_w": layout_w,
            "layout_h": layout_h,
            "layout_em": layout_em,
        }),
    )
    .await
}

/// ページ内の透明テキストを検出（alpha <= alpha_threshold の文字を返す）
#[tauri::command]
pub async fn detect_transparent_text(
    path: String,
    page: i32,
    alpha_threshold: Option<u8>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
) -> Result<Value> {
    call_core_json(
        "detect_transparent",
        serde_json::json!({
            "path": path,
            "page": page,
            "alpha_threshold": alpha_threshold,
            "layout_w": layout_w,
            "layout_h": layout_h,
            "layout_em": layout_em,
        }),
    )
    .await
}

/// テキスト選択・コピーのためのオーバーレイ生成に使用
#[tauri::command]
pub async fn get_page_text(path: String, page: i32, scale: f32) -> Result<Value> {
    call_core_json(
        "page_text",
        serde_json::json!({
            "path": path,
            "page": page,
            "scale": scale,
        }),
    )
    .await
}

/// ページ内テキスト検索
#[tauri::command]
pub async fn search_page(path: String, page: i32, needle: String, scale: f32) -> Result<Value> {
    call_core_json(
        "search",
        serde_json::json!({
            "path": path,
            "page": page,
            "needle": needle,
            "scale": scale,
        }),
    )
    .await
}

/// ページのリンク一覧を取得する
#[tauri::command]
pub async fn get_page_links(path: String, page: i32, scale: f32) -> Result<Value> {
    call_core_json(
        "page_links",
        serde_json::json!({
            "path": path,
            "page": page,
            "scale": scale,
        }),
    )
    .await
}

#[tauri::command]
pub async fn compress_pdf(request: Value) -> Result<Value> {
    call_core_json_long("compress", request).await
}

#[tauri::command]
pub async fn split_pdf(request: Value) -> Result<Value> {
    call_core_json("split", request).await
}

#[tauri::command]
pub async fn merge_pdf(request: Value) -> Result<Value> {
    call_core_json("merge", request).await
}

#[tauri::command]
pub async fn rotate_pdf(request: Value) -> Result<Value> {
    call_core_json("rotate", request).await
}

#[tauri::command]
pub async fn reorder_pdf(request: Value) -> Result<Value> {
    call_core_json("reorder", request).await
}

/// 全ページを画像ファイルとして出力する
///
/// 旧: pdf-kozou-core を `render --out-dir <dir> ...` で sidecar 起動していたが、
/// 直接リンクした pdf_kozou_core::api::render_to_dir を spawn_blocking 経由で
/// 呼ぶ形に変更した。
#[tauri::command]
// Tauri コマンドの引数名はフロントエンドとの IPC 契約のため、構造体化しない。
#[allow(clippy::too_many_arguments)]
pub async fn export_images(
    path: String,
    out_dir: String,
    format: Option<String>,
    dpi: Option<u32>,
    quality: Option<u8>,
    name_prefix: Option<String>,
    pages: Option<String>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    // 高品質アンチエイリアス(スーパーサンプリング)倍率。1以下/省略=無効
    // (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化される。
    supersample: Option<i32>,
) -> Result<Value> {
    use serde_json::json;

    let fmt = format.unwrap_or_else(|| "jpeg".into());
    let dpi_val = dpi.unwrap_or(150);
    let quality_val = quality.unwrap_or(85);
    let prefix = name_prefix.unwrap_or_else(|| "page".into());
    let ext = match fmt.as_str() {
        "png" => "png",
        "svg" => "svg",
        _ => "jpg",
    };

    std::fs::create_dir_all(&out_dir).map_err(|e| Error::Core(format!("mkdir {out_dir}: {e}")))?;

    // ページ数や dpi に応じて数分かかりうるので、時間制限は付けない
    // (タイムアウトしても処理は止まらず、画像だけ書き上がってエラー表示になるため)。
    let response = tokio::task::spawn_blocking(move || -> std::result::Result<Value, String> {
        // ページ範囲指定が無い(または "all")場合は info から全ページ数を取得
        let indices: Vec<i32> = match pages.as_deref() {
            None => {
                let info = pdf_kozou_core::info::info(&path).map_err(|e| e.to_string())?;
                (0..info.page_count).collect()
            }
            Some(p) if p.is_empty() || p == "all" => {
                let info = pdf_kozou_core::info::info(&path).map_err(|e| e.to_string())?;
                (0..info.page_count).collect()
            }
            Some(p) => pdf_kozou_core::api::parse_string_pages(p).map_err(|e| e.to_string())?,
        };
        let total = indices.len() as u32;

        pdf_kozou_core::api::render_to_dir(
            &path,
            &indices,
            total,
            None,
            Some(&prefix),
            &out_dir,
            &fmt,
            quality_val,
            dpi_val,
            ext,
            layout_w,
            layout_h,
            layout_em,
            supersample,
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| Error::Core(format!("core task join error: {e}")))?
    .map_err(Error::Core)?;

    let files: Vec<String> = response["files"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|item| item["file"].as_str().map(|s| s.to_string()))
        .collect();

    Ok(json!({ "ok": true, "files": files }))
}

/// 指定ページを DPI でラスタライズして 1 つの画像 PDF に書き出す。
///
/// pages: "1-3,5" 形式の 1 ベースページ指定。None で全ページ。
/// out_path: 出力先のフルパス (.pdf)
#[tauri::command]
// Tauri コマンドの引数名はフロントエンドとの IPC 契約のため、構造体化しない。
#[allow(clippy::too_many_arguments)]
pub async fn export_image_pdf(
    path: String,
    out_path: String,
    dpi: Option<f32>,
    quality: Option<i32>,
    use_png: Option<bool>,
    pages: Option<String>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    // 高品質アンチエイリアス(スーパーサンプリング)倍率。
    // 1以下/省略=無効(既定・従来と同一挙動)。2〜6を指定すると、dpi<300の
    // 場合のみ内部を高dpiでレンダリングしてから縮小し、細い罫線/ヘアライン
    // の消失・フェードを緩和する(出力の画素数・ファイルサイズは変わらない)。
    supersample: Option<i32>,
) -> Result<Value> {
    use serde_json::json;

    // 出力先ディレクトリを自動作成
    if let Some(parent) = std::path::Path::new(&out_path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| Error::Core(format!("mkdir: {e}")))?;
    }

    let request = json!({
        "input":   path,
        "output":  out_path,
        "dpi":     dpi.unwrap_or(150.0),
        "quality": quality.unwrap_or(85),
        "use_png": use_png.unwrap_or(false),
        "pages":   pages,
        "layout_w":  layout_w,
        "layout_h":  layout_h,
        "layout_em": layout_em,
        "supersample": supersample.unwrap_or(1),
    });

    call_core_json_long("rasterize", request).await
}

/// 画像PDF化(フォント保持版・実験的機能)。
///
/// export_image_pdf と異なり、非テキスト要素のみを背景画像に焼き込み、
/// 前面テキスト(Type3含む)はベクターのまま保持する
/// (kozou_compose_image_pdf_keep_text / compose_image_pdf_keep_text)。
///
/// GUIには通常表示されないテスト用コマンド。既知の制限:
/// - Form XObject 内部の描画命令は失われる(背景画像に焼き込み済みのため
///   視覚的な欠落はない)
/// - /Rotate != 0 のページは自動的に通常の全面ラスタライズにフォールバック
#[tauri::command]
// Tauri コマンドの引数名はフロントエンドとの IPC 契約のため、構造体化しない。
#[allow(clippy::too_many_arguments)]
pub async fn export_image_pdf_keep_text(
    path: String,
    out_path: String,
    dpi: Option<f32>,
    quality: Option<i32>,
    use_png: Option<bool>,
    pages: Option<String>,
    layout_w: Option<f32>,
    layout_h: Option<f32>,
    layout_em: Option<f32>,
    // export_image_pdf と同じ意味(1以下/省略=無効・既定)。
    supersample: Option<i32>,
) -> Result<Value> {
    use serde_json::json;

    if let Some(parent) = std::path::Path::new(&out_path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| Error::Core(format!("mkdir: {e}")))?;
    }

    let request = json!({
        "input":   path,
        "output":  out_path,
        "dpi":     dpi.unwrap_or(150.0),
        "quality": quality.unwrap_or(85),
        "use_png": use_png.unwrap_or(false),
        "pages":   pages,
        "layout_w":  layout_w,
        "layout_h":  layout_h,
        "layout_em": layout_em,
        "supersample": supersample.unwrap_or(1),
    });

    call_core_json_long("compose_image_pdf_keep_text", request).await
}

#[tauri::command]
pub async fn check_path_conflict(
    input_path: String,
    out_dir: String,
    pdf_name: Option<String>,
    is_batch: bool,
    batch_files: Option<Vec<(String, String)>>,
) -> Result<Vec<String>> {
    use std::path::Path;

    let mut conflicts = Vec::new();

    let normalize = |p: &str| -> Result<String> {
        let path = Path::new(p);
        match std::fs::canonicalize(path) {
            Ok(canon) => {
                let s = canon.to_string_lossy().to_string();
                Ok(s)
            }
            Err(_e) => {
                let abs = if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    std::env::current_dir().unwrap_or_default().join(path)
                };
                let normalized = abs.to_string_lossy().replace('\\', "/").to_lowercase();
                Ok(normalized)
            }
        }
    };

    // out_dir の正規化
    let out_dir_norm = match std::fs::canonicalize(&out_dir) {
        Ok(p) => p,
        Err(_) => std::path::PathBuf::from(&out_dir),
    };

    if is_batch {
        if let Some(files) = batch_files {
            for (filename, path) in files {
                let stem = Path::new(&filename)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&filename);

                let out_path = out_dir_norm.join(format!("{}.pdf", stem));

                let input_norm = normalize(&path)?;
                let output_norm = match std::fs::canonicalize(&out_path) {
                    Ok(c) => c.to_string_lossy().to_string(),
                    Err(_) => out_path.to_string_lossy().replace('\\', "/").to_lowercase(),
                };

                if input_norm.eq_ignore_ascii_case(&output_norm) {
                    conflicts.push(filename);
                }
            }
        }
    } else {
        let name = pdf_name.unwrap_or_else(|| "output".to_string());
        let out_path = out_dir_norm.join(format!("{}.pdf", name));

        let input_norm = normalize(&input_path)?;
        let output_norm = match std::fs::canonicalize(&out_path) {
            Ok(c) => c.to_string_lossy().to_string(),
            Err(_) => out_path.to_string_lossy().replace('\\', "/").to_lowercase(),
        };

        if input_norm.eq_ignore_ascii_case(&output_norm) {
            conflicts.push(
                Path::new(&input_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("input.pdf")
                    .to_string(),
            );
        }
    }

    Ok(conflicts)
}

/// デフォルト保存ディレクトリを返す
///
/// `dirs` クレートが OS 標準 API を使って取得する:
///   - Linux   : XDG user-dirs (`~/.config/user-dirs.dirs` / xdg-user-dirs)
///   - macOS   : `NSFileManager` の `documentDirectory`
///   - Windows : `SHGetKnownFolderPath` (FOLDERID_Documents)
///
/// 優先順位: Documents → Downloads → home → temp
#[tauri::command]
pub async fn get_default_save_dir() -> Result<String> {
    // dirs::document_dir() は各 OS の標準ドキュメントフォルダを返す
    // (言語・ユーザー設定に関わらず正しいパスが得られる)
    let path = dirs::document_dir()
        .filter(|p| p.exists())
        .or_else(|| dirs::download_dir().filter(|p| p.exists()))
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir);

    Ok(path.display().to_string())
}

#[tauri::command]
pub async fn get_tmp_path(filename: String) -> Result<String> {
    let path = crate::tempdir::kozou_temp_path(&filename);
    Ok(path.display().to_string())
}

/// ファイルのメタ情報（サイズ・更新日時）を返す。
///
/// `modified` は更新日時(UNIX エポックからのミリ秒)。取得できない環境では 0。
/// モバイルでは content:// URI から一時ファイルへ取り込んだ時刻になる。
#[tauri::command]
pub async fn get_file_stat(path: String) -> Result<Value> {
    use serde_json::json;
    let meta = std::fs::metadata(&path).map_err(|e| Error::Core(format!("stat {path}: {e}")))?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    Ok(json!({ "size": meta.len(), "modified": modified }))
}

/// ファイル内容の SHA-256 (小文字16進64桁) を返す。
///
/// モバイルで元の URI が分からないファイルを一覧へ追加するとき、名前・サイズが
/// 一致する既存ファイルと「中身も同じか」を確かめるために使う（重複の誤操作防止）。
/// 64KB ずつ読み流すので、大きなファイルでもメモリを消費しない。
#[tauri::command]
pub async fn file_content_hash(path: String) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(&path).map_err(|e| Error::Core(format!("open {path}: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| Error::Core(format!("read {path}: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>())
}

/// 指定パスにファイル(またはフォルダ)が既に存在するかを返す。
///
/// デスクトップのバッチ出力で、書き出し前に同名ファイルの上書き確認を
/// 行うために使う。大文字小文字の扱いはファイルシステムに従う
/// (Windows / macOS は同一視、Linux は区別)。
#[tauri::command]
pub async fn path_exists(path: String) -> Result<bool> {
    Ok(std::path::Path::new(&path).exists())
}

/// 一時ファイルパスを返す (pdf-kozou temp dir + name)
#[tauri::command]
pub async fn get_temp_path(name: String) -> Result<String> {
    let path = crate::tempdir::kozou_temp_path(&name);
    Ok(path.display().to_string())
}

/// UUID付きの一意な一時ファイルパスを返す (`{prefix}_{uuid}.{ext}`)。
/// 固定ファイル名だと複数ウィンドウ/バッチ処理間で衝突しうる箇所で使う。
#[tauri::command]
pub async fn get_unique_temp_path(prefix: String, ext: String) -> Result<String> {
    let path = crate::tempdir::kozou_temp_unique_path(&prefix, &ext);
    Ok(path.display().to_string())
}

/// ファイルを移動 (rename → 失敗なら copy + delete)
#[tauri::command]
pub async fn move_file(src: String, dst: String) -> Result<()> {
    // 移動先のフォルダがまだ無ければ作る(バッチ出力の「入力PDFごとのサブフォルダ」等)
    if let Some(parent) = std::path::Path::new(&dst)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Core(format!("mkdir {}: {e}", parent.display())))?;
    }
    if std::fs::rename(&src, &dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(&src, &dst).map_err(|e| Error::Core(e.to_string()))?;
    let _ = std::fs::remove_file(&src);
    Ok(())
}

/// ファイルをコピー
#[tauri::command]
pub async fn copy_file(src: String, dst: String) -> Result<()> {
    std::fs::copy(&src, &dst).map_err(|e| Error::Core(e.to_string()))?;
    Ok(())
}

/// ファイルを削除 (存在しない場合はエラーにしない)
#[tauri::command]
pub async fn remove_file(path: String) -> Result<()> {
    match std::fs::remove_file(&path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Core(format!("remove {path}: {e}"))),
    }
}

/// PDF のメタデータ（タイトル・作者・件名・キーワード等）を直接編集して上書き保存する。
/// metadata は [{ key: "Title", value: "..." }, ...] 形式の JSON 配列。
/// value が空文字列のフィールドは削除扱い。
/// pdf-kozou-core sidecar の "set_metadata" コマンド経由で処理する。
#[tauri::command]
pub async fn set_pdf_metadata(path: String, metadata: Value) -> Result<()> {
    let payload = serde_json::json!({
        "path": path,
        "metadata": metadata,
    });
    call_core_json("set_metadata", payload).await?;
    Ok(())
}

/// 画像ファイル（JPEG/PNG/SVG）のメタデータを読み込む
#[tauri::command]
pub async fn get_image_metadata(path: String) -> Result<Value> {
    let payload = serde_json::json!({ "path": path });
    call_core_json("get_image_metadata", payload).await
}

/// 画像ファイル（JPEG/PNG/SVG）のメタデータを上書き保存する
#[tauri::command]
pub async fn set_image_metadata(path: String, metadata: Value) -> Result<()> {
    let payload = serde_json::json!({
        "path": path,
        "metadata": metadata,
    });
    call_core_json("set_image_metadata", payload).await?;
    Ok(())
}
