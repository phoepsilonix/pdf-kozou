// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/keepTextMode.ts — MuPDF 実装のテキスト保持版の、覆い層の出力方式の永続化とコアへの反映
//
//   classic : 覆い層を RGBA の画像にして、テキストの上に重ねる (従来。既定)
//   vector  : 覆い層を、元の部品 (画像・図形・シェーディング) のまま (ベクターで) テキストの上に重ねる
//             (試験的)。拡大しても鮮明で、SMask 付きの画像 (キラキラなど) も元の合成のまま残る。
//             再現できない描画や失敗のときは、その領域だけ classic で出力する
//
// 描画エンジンが MuPDF のとき (auto の MuPDF への切り替え時を含む) の、テキスト保持版に効く。

import { useSyncExternalStore } from "react";
import { getKeepTextModeInfo, setKeepTextModeCore } from "./tauri";

export type KeepTextMode = "classic" | "vector";

const STORAGE_KEY = "pdf-kozou-keeptext-mode";
const ALL: KeepTextMode[] = ["classic", "vector"];

function isMode(v: unknown): v is KeepTextMode {
  return typeof v === "string" && (ALL as string[]).includes(v);
}

interface State {
  mode: KeepTextMode;
}

let state: State = { mode: "classic" };
const listeners = new Set<() => void>();

function emit(next: State) {
  state = next;
  for (const l of listeners) l();
}

function loadSaved(): KeepTextMode | null {
  try {
    const s = localStorage.getItem(STORAGE_KEY);
    if (isMode(s)) return s;
  } catch {}
  return null;
}

/** 起動時に一度呼ぶ。保存済みの選択をコアへ反映する (保存値が無ければ、コアの既定 = 環境変数 → 従来) */
export async function initKeepTextMode(): Promise<void> {
  try {
    const info = await getKeepTextModeInfo();
    let mode: KeepTextMode = isMode(info.current) ? info.current : "classic";
    const saved = loadSaved();
    if (saved && saved !== mode) {
      mode = saved;
      await setKeepTextModeCore(saved);
    }
    emit({ mode });
  } catch {
    // ブラウザ単体 (vite dev) など Tauri 外: 既定のまま
    emit({ mode: "classic" });
  }
}

export async function changeKeepTextMode(mode: KeepTextMode): Promise<void> {
  if (mode === state.mode) return;
  await setKeepTextModeCore(mode);
  try {
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {}
  emit({ mode });
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

export function useKeepTextMode(): State {
  return useSyncExternalStore(subscribe, () => state);
}
