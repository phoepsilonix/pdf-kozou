// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src-tauri/src/diag_log.rs
//
// アプリ内の診断ログ。モバイル(特に iOS の TestFlight 版)は、Mac に接続しないと
// 標準出力を見られないため、ファイル取り込み・重複判定などの要点だけを
// メモリ上のリングバッファに溜め、アプリ内の「診断ログ」画面から見られるようにする。
// ファイルへは保存しない(アプリを終了すると消える)。古い行から捨てる。
// Rust 側 (`push`) とフロントエンド (`diag_log_push` コマンド) のどちらからも書ける。

use serde::Serialize;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// 保持する行数の上限。超えたら古い行から捨てる。
const MAX_ENTRIES: usize = 500;
/// 1行の最大文字数。超えた分は切り捨てる。
const MAX_MSG_CHARS: usize = 2000;

#[derive(Clone, Serialize)]
pub struct DiagEntry {
    /// 記録した時刻 (UNIX エポックからのミリ秒)。表示はフロントエンドが現地時刻で整形する。
    pub ms: u64,
    pub msg: String,
}

static LOG: Mutex<VecDeque<DiagEntry>> = Mutex::new(VecDeque::new());

/// 診断ログへ1行追記する。標準エラーにも同じ内容を出す(Xcode のコンソール等で見られる)。
#[allow(dead_code)] // iOS のファイル選択からのみ Rust 側で呼ぶ。他は diag_log_push 経由。
pub fn push(msg: impl Into<String>) {
    let mut msg: String = msg.into();
    if msg.chars().count() > MAX_MSG_CHARS {
        msg = msg.chars().take(MAX_MSG_CHARS).collect();
    }
    eprintln!("[diag] {msg}");
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    if let Ok(mut log) = LOG.lock() {
        if log.len() >= MAX_ENTRIES {
            log.pop_front();
        }
        log.push_back(DiagEntry { ms, msg });
    }
}

/// フロントエンドから1行追記する。
#[tauri::command]
pub fn diag_log_push(msg: String) {
    push(msg);
}

/// 溜まっているログを古い順に返す。
#[tauri::command]
pub fn get_diag_log() -> Vec<DiagEntry> {
    LOG.lock()
        .map(|log| log.iter().cloned().collect())
        .unwrap_or_default()
}

/// ログを空にする。
#[tauri::command]
pub fn clear_diag_log() {
    if let Ok(mut log) = LOG.lock() {
        log.clear();
    }
}
