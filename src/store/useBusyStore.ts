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

import { create } from "zustand";

export interface BusyItem {
  id: number;
  /** i18n のキー (例: "busy.loading_file") */
  key: string;
  vars?: Record<string, string>;
}

interface BusyState {
  /** 進行中の処理 (開始が古い順) */
  items: BusyItem[];
  /** 開始を記録する。返す id を end() に渡す */
  begin: (key: string, vars?: Record<string, string>) => number;
  end: (id: number) => void;
}

let seq = 0;

export const useBusyStore = create<BusyState>((set) => ({
  items: [],
  begin: (key, vars) => {
    const id = ++seq;
    set((s) => ({ items: [...s.items, { id, key, vars }] }));
    return id;
  },
  end: (id) => set((s) => ({ items: s.items.filter((i) => i.id !== id) })),
}));

/** `fn` を実行している間を「処理中」として記録する。成功・失敗のどちらでも終了を記録する。 */
export async function withBusy<T>(
  key: string,
  vars: Record<string, string> | undefined,
  fn: () => Promise<T>,
): Promise<T> {
  const { begin, end } = useBusyStore.getState();
  const id = begin(key, vars);
  try {
    return await fn();
  } finally {
    end(id);
  }
}
