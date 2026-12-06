// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/diagLog.ts
//
// 診断ログ（アプリ内で見られる、ファイル取り込み・重複判定などの記録）。
// 実体は Rust 側のメモリ上のバッファ (src-tauri/src/diag_log.rs)。
// モバイルは Mac に接続しないと標準出力を見られないため、TestFlight 版などの
// 実機検証で、アプリだけで状況を確かめられるようにする。

import { invoke } from "@tauri-apps/api/core";

export interface DiagEntry {
  /** 記録した時刻 (UNIX エポックからのミリ秒) */
  ms: number;
  msg: string;
}

/** 1行追記する。失敗しても何もしない（ログのために本来の処理を止めない）。 */
export function diagLog(msg: string): void {
  void invoke("diag_log_push", { msg }).catch(() => {});
}

export async function getDiagLog(): Promise<DiagEntry[]> {
  return invoke<DiagEntry[]>("get_diag_log");
}

export async function clearDiagLog(): Promise<void> {
  await invoke("clear_diag_log");
}

const pad = (n: number, w = 2) => String(n).padStart(w, "0");

/** 1行を「HH:MM:SS.mmm  内容」に整形する（時刻は端末の現地時刻）。 */
export function formatDiagEntry(e: DiagEntry): string {
  const d = new Date(e.ms);
  const time = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
  return `${time}  ${e.msg}`;
}

/** 全行を改行でつないだ文字列（コピー用）。 */
export function formatDiagLog(entries: readonly DiagEntry[]): string {
  return entries.map(formatDiagEntry).join("\n");
}
