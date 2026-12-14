// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/store/useBusyStore.ts
//
// 「ファイルの読み込み・変換が進行中」の記録。
// SVG の変換や大きなファイルの読み込みは時間がかかることがあり、画面に何も出ないと
// 固まったように見える。重い呼び出し (lib/tauri.ts の getPdfInfo / convertToPdf) が
// begin() / end() で出入りを知らせ、BusyOverlay が、一定時間を超えたときだけスピナーを出す。
//
// 画面ごとに読み込み中の状態を持たせると漏れるので、呼び出し側 (tauri.ts) で一括して記録する。
//
// スピナーを出すまでの時間は、処理の種類ごとに決める。大きな PDF を開くだけでも、1 秒近くかかることが
// あり、そのたびにスピナーが出ると鬱陶しい。変換 (SVG など) は、通常の読み込みより、待たされることが多く、
// 変換中と分かる表示が役に立つので、短めにする。

import { create } from "zustand";

/** PDF の読み込みで、スピナーを出すまでの時間 (ms)。20MB 前後の PDF の通常の読み込みでは、出さない */
export const BUSY_DELAY_LOAD_MS = 1500;
/** 非 PDF の変換 (SVG・画像・EPUB など) で、スピナーを出すまでの時間 (ms) */
export const BUSY_DELAY_CONVERT_MS = 800;

export interface BusyItem {
  id: number;
  /** i18n のキー (例: "busy.loading_file") */
  key: string;
  vars?: Record<string, string>;
  /** 始まった時刻 (Date.now()) */
  since: number;
  /** この時間を超えても終わらなければ、スピナーを出す (ms) */
  delayMs: number;
}

/** 始まってから `delayMs` を超えている (スピナーを出す対象の) 処理 */
export function dueItems(items: BusyItem[], now: number): BusyItem[] {
  return items.filter((i) => now - i.since >= i.delayMs);
}

/** 次に、スピナーを出す対象になるまでの時間 (ms)。まだ対象になっていない処理が無ければ null */
export function nextDueIn(items: BusyItem[], now: number): number | null {
  let wait: number | null = null;
  for (const i of items) {
    const left = i.delayMs - (now - i.since);
    if (left > 0 && (wait === null || left < wait)) wait = left;
  }
  return wait;
}

interface BusyState {
  /** 進行中の処理 (開始が古い順) */
  items: BusyItem[];
  /** 開始を記録する。返す id を end() に渡す */
  begin: (key: string, vars?: Record<string, string>, delayMs?: number) => number;
  end: (id: number) => void;
}

let seq = 0;

export const useBusyStore = create<BusyState>((set) => ({
  items: [],
  begin: (key, vars, delayMs = BUSY_DELAY_CONVERT_MS) => {
    const id = ++seq;
    set((s) => ({ items: [...s.items, { id, key, vars, since: Date.now(), delayMs }] }));
    return id;
  },
  end: (id) => set((s) => ({ items: s.items.filter((i) => i.id !== id) })),
}));

/** `fn` を実行している間を「処理中」として記録する。成功・失敗のどちらでも終了を記録する。 */
export async function withBusy<T>(
  key: string,
  vars: Record<string, string> | undefined,
  fn: () => Promise<T>,
  delayMs?: number,
): Promise<T> {
  const { begin, end } = useBusyStore.getState();
  const id = begin(key, vars, delayMs);
  try {
    return await fn();
  } finally {
    end(id);
  }
}
