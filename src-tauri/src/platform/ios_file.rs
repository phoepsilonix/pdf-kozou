// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src-tauri/src/platform/ios_file.rs
//
// iOS: ファイルを開くピッカー(UIDocumentPickerViewController, asCopy:NO)の呼び出し。
//
// 実体は Objective-C (ios/kozou_file_picker.m の `kozou_ios_pick_files`) で、
// build.rs が `cc` で Rust ライブラリへ一緒にコンパイル・リンクする。
// 選んだファイルは Objective-C 側でアプリの一時ディレクトリへコピー済みの状態で返り、
// 元の場所の URL(file://...)も一緒に返る。tauri-plugin-dialog 経由だと
// 元の場所が分からないため、重複判定とビューワの場所表示のために自前で選ぶ。

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::sync::mpsc;

unsafe extern "C" {
    fn kozou_ios_pick_files(
        ctx: *mut c_void,
        callback: extern "C" fn(*mut c_void, i32, *const c_char),
        multiple: i32,
        extensions: *const c_char,
        dest_root: *const c_char,
    );
}

type Reply = (i32, String);

/// Objective-C 側から1回だけ呼ばれる。`ctx` は `pick_files` が Box 化した Sender。
extern "C" fn on_result(ctx: *mut c_void, status: i32, json: *const c_char) {
    // SAFETY: ctx は pick_files が Box::into_raw で渡したもので、ここで一度だけ回収する。
    let tx = unsafe { Box::from_raw(ctx as *mut mpsc::Sender<Reply>) };
    let text = if json.is_null() {
        String::new()
    } else {
        // SAFETY: Objective-C 側が呼び出し中のみ有効な NUL 終端文字列を渡す。即座にコピーする。
        unsafe { CStr::from_ptr(json) }
            .to_string_lossy()
            .into_owned()
    };
    let _ = tx.send((status, text));
}

pub struct PickedFile {
    /// アプリの一時ディレクトリへコピーした実パス
    pub path: PathBuf,
    /// 元の場所の URL (file://...)。取得できなければ空
    pub uri: String,
}

/// ファイル選択ピッカーを表示し、選ばれたファイルを返す。キャンセル時は空の Vec。
/// `extensions` は選べる拡張子(ドット無し)。
pub async fn pick_files(multiple: bool, extensions: &[&str]) -> Result<Vec<PickedFile>, String> {
    let exts =
        CString::new(extensions.join(",")).map_err(|e| format!("拡張子の指定が不正です: {e}"))?;
    let root = CString::new(
        crate::tempdir::kozou_temp_dir()
            .to_string_lossy()
            .as_bytes(),
    )
    .map_err(|e| format!("一時フォルダのパスが不正です: {e}"))?;

    let (tx, rx) = mpsc::channel::<Reply>();
    let ctx = Box::into_raw(Box::new(tx)) as *mut c_void;
    // SAFETY: コールバックは1回だけ呼ばれ、ctx はそこで回収される。exts / root は
    // 呼び出し中のみ参照され(ObjC側が即座に NSString へコピーする)、この関数のスコープで生存する。
    unsafe {
        kozou_ios_pick_files(
            ctx,
            on_result,
            multiple as i32,
            exts.as_ptr(),
            root.as_ptr(),
        )
    };

    let (status, json) = tauri::async_runtime::spawn_blocking(move || rx.recv())
        .await
        .map_err(|e| format!("ファイル選択が中断されました: {e}"))?
        .map_err(|e| format!("ファイル選択の結果を受け取れませんでした: {e}"))?;

    match status {
        0 => {
            let v: serde_json::Value = serde_json::from_str(&json)
                .map_err(|e| format!("ファイル選択の結果を解析できません: {e}"))?;
            let files = v["files"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|f| {
                            let path = f["path"].as_str().filter(|p| !p.is_empty())?;
                            Some(PickedFile {
                                path: PathBuf::from(path),
                                uri: f["uri"].as_str().unwrap_or_default().to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(files)
        }
        1 => Ok(vec![]),
        _ => {
            let msg = serde_json::from_str::<serde_json::Value>(&json)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or_else(|| "ファイル選択に失敗しました".to_string());
            Err(msg)
        }
    }
}
