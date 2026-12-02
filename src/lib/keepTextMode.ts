// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/keepTextMode.ts — MuPDF 実装のテキスト保持版の、覆い層の出力方式の永続化とコアへの反映
//
//   vector  : (既定) 覆いを背景の一枚画像に全て焼き込み、文字の上には覆いを元の部品のまま (ベクターで)
//             文字の字形の形でクリップして重ねる。MuPDF・hayro 共通の考え方
//   classic : 従来の方式。MuPDF は覆い層を画像にして重ねる。hayro は覆いを背景から外して文字層へ残す
//
// 画像変換のテキスト保持版のタイプとして選ぶ (MuPDF・hayro とも)。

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

let state: State = { mode: "vector" };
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
    let mode: KeepTextMode = isMode(info.current) ? info.current : "vector";
    const saved = loadSaved();
    if (saved && saved !== mode) {
      mode = saved;
      await setKeepTextModeCore(saved);
    }
    emit({ mode });
  } catch {
    // ブラウザ単体 (vite dev) など Tauri 外: 既定のまま
    emit({ mode: "vector" });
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
