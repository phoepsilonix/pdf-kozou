// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/pageItems.ts
//
// 結合画面のページ単位の並び（全ファイルのページを1列に並べたもの）を扱う純粋関数群。
// 並びの先頭から順が出力順で、`excluded` のページは出力に含めない。
// UI の状態を持たないので、単体で検証できる。

export interface PageItem {
  /** 一意なキー (`${entryId}:${orig}`) */
  key: string;
  /** 元のファイル(エントリ)の id */
  entryId: number;
  /** 元ファイル内でのページ位置 (0始まり) */
  orig: number;
  /** true なら出力から除外する */
  excluded: boolean;
}

export type MoveMode = "front" | "earlier" | "later" | "back";

export const itemKey = (entryId: number, orig: number) => `${entryId}:${orig}`;

/** ファイルのページを元の順に並べた並びを作る */
export function itemsForEntry(entryId: number, pageCount: number): PageItem[] {
  return Array.from({ length: pageCount }, (_, orig) => ({
    key: itemKey(entryId, orig),
    entryId,
    orig,
    excluded: false,
  }));
}

/** from 番目を to 番目へ移す（範囲外・同位置は変更しない） */
export function moveItem<T>(list: T[], from: number, to: number): T[] {
  if (from === to || from < 0 || to < 0 || from >= list.length || to >= list.length) {
    return list;
  }
  const a = [...list];
  const [item] = a.splice(from, 1);
  a.splice(to, 0, item);
  return a;
}

/** 並びの中で、あるファイルのページが占める位置（先頭からの添字）の一覧 */
export function entrySlots(items: PageItem[], entryId: number): number[] {
  const slots: number[] = [];
  items.forEach((it, i) => {
    if (it.entryId === entryId) slots.push(i);
  });
  return slots;
}

/**
 * あるファイルのページだけを並べ直す。そのファイルのページが占めていた位置は
 * そのままで、中身だけが fn の結果に入れ替わる（他ファイルのページとの間に挟まった
 * 並びを保つ）。
 */
export function remapEntry(
  items: PageItem[],
  entryId: number,
  fn: (sub: PageItem[]) => PageItem[],
): PageItem[] {
  const slots = entrySlots(items, entryId);
  const sub = fn(slots.map((i) => items[i]));
  const out = [...items];
  slots.forEach((slot, k) => {
    out[slot] = sub[k];
  });
  return out;
}

/** 選択したページ（selected のキー）をまとめて動かす。選択内の相対順は保つ。 */
export function moveSelected(items: PageItem[], selected: ReadonlySet<string>, mode: MoveMode) {
  const sel = (it: PageItem) => selected.has(it.key);
  if (!items.some(sel)) return items;
  if (mode === "front") return [...items.filter(sel), ...items.filter((it) => !sel(it))];
  if (mode === "back") return [...items.filter((it) => !sel(it)), ...items.filter(sel)];
  const a = [...items];
  if (mode === "earlier") {
    for (let i = 1; i < a.length; i++) {
      if (sel(a[i]) && !sel(a[i - 1])) [a[i - 1], a[i]] = [a[i], a[i - 1]];
    }
  } else {
    for (let i = a.length - 2; i >= 0; i--) {
      if (sel(a[i]) && !sel(a[i + 1])) [a[i], a[i + 1]] = [a[i + 1], a[i]];
    }
  }
  return a;
}

/** 選択したページを、targetKey のページの直後へまとめて移す（対象が選択内なら変更なし） */
export function moveSelectedAfter(
  items: PageItem[],
  selected: ReadonlySet<string>,
  targetKey: string,
): PageItem[] {
  if (selected.has(targetKey)) return items;
  const moving = items.filter((it) => selected.has(it.key));
  if (moving.length === 0) return items;
  const rest = items.filter((it) => !selected.has(it.key));
  const ti = rest.findIndex((it) => it.key === targetKey);
  if (ti < 0) return items;
  return [...rest.slice(0, ti + 1), ...moving, ...rest.slice(ti + 1)];
}

/** 選択したページの除外を、まとめて切り替える。全て除外済みなら戻し、それ以外は除外にする。 */
export function toggleExcludeSelected(items: PageItem[], selected: ReadonlySet<string>) {
  const targets = items.filter((it) => selected.has(it.key));
  if (targets.length === 0) return items;
  const exclude = !targets.every((it) => it.excluded);
  return items.map((it) => (selected.has(it.key) ? { ...it, excluded: exclude } : it));
}

/** ファイルの並び（entryIds）の順に、ファイルごとのまとまりへ並べ直す。各ファイル内の順は保つ。 */
export function regroup(items: PageItem[], entryIds: number[]): PageItem[] {
  return entryIds.flatMap((id) => items.filter((it) => it.entryId === id));
}

/** ファイルごとにまとまった並び（ファイルの並び順どおり）か。false ならファイルをまたいで混ざっている */
export function isGrouped(items: PageItem[], entryIds: number[]): boolean {
  const grouped = regroup(items, entryIds);
  return grouped.every((it, i) => it.key === items[i]?.key);
}

/** 元のまま（ファイル順・ページ順・除外なし）か */
export function isPristine(items: PageItem[], entryIds: number[]): boolean {
  return items.every((it) => !it.excluded) && isGrouped(items, entryIds) && inOrigOrder(items);
}

function inOrigOrder(items: PageItem[]): boolean {
  const last = new Map<number, number>();
  for (const it of items) {
    if (it.orig < (last.get(it.entryId) ?? -1)) return false;
    last.set(it.entryId, it.orig);
  }
  return true;
}

/** 出力に含まれるページ（除外を除いた並び） */
export const includedItems = (items: PageItem[]) => items.filter((it) => !it.excluded);
