// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/duplicate.ts
//
// ファイルを一覧（ホーム画面・結合画面）へ追加するときの、重複判定（誤操作の防止）。
//
//  1. 同じパス → 重複
//  2. 両方が元URIを持つ → URI が一致するときだけ重複
//  3. 片方だけが元URIを持つ → 別のファイル（パスが違うと判定）
//  4. どちらも元URIが無い(モバイル、iOS 等) → 名前・サイズが一致し、さらに内容の
//     ハッシュも一致するときだけ重複。更新日時は見ない（iOS のピッカーのコピーは
//     更新日時が保たれないことがあり、同じファイルを重複と判定できなくなるため。
//     内容のハッシュが一致すれば同一内容なので、日時は判定に不要）。
//     同名でもサイズや内容が違えば別のファイルとして追加できる。
//  デスクトップは実パスなので 1 だけで足りる（別フォルダの同名ファイルは別物）。
//
// ハッシュは、名前・サイズが一致する候補があるときだけ計算する。

import { fileContentHash } from "./tauri";

export interface FileIdentity {
  path: string;
  /** モバイルで取り込んだときの元の URI */
  sourceUri?: string;
  filename: string;
  sizeBytes?: number;
  modifiedMs?: number;
  /** 求めてあれば再計算しない */
  contentHash?: string;
}

export interface DuplicateResult {
  duplicate: boolean;
  /** 判定のために求めた、候補ファイルの内容ハッシュ（追加するなら一緒に保存して再計算を避ける） */
  contentHash?: string;
}

export async function checkDuplicate(
  candidate: FileIdentity,
  known: readonly FileIdentity[],
  mobile: boolean,
): Promise<DuplicateResult> {
  if (known.some((f) => f.path === candidate.path)) return { duplicate: true };

  if (candidate.sourceUri) {
    return { duplicate: known.some((f) => f.sourceUri === candidate.sourceUri) };
  }

  if (!mobile) return { duplicate: false };

  const cands = known.filter(
    (f) =>
      !f.sourceUri &&
      f.filename === candidate.filename &&
      f.sizeBytes === candidate.sizeBytes,
  );
  if (cands.length === 0) return { duplicate: false };

  const contentHash = await fileContentHash(candidate.path).catch(() => undefined);
  if (contentHash === undefined) return { duplicate: false };
  for (const c of cands) {
    const h = c.contentHash ?? (await fileContentHash(c.path).catch(() => undefined));
    if (h === contentHash) return { duplicate: true, contentHash };
  }
  return { duplicate: false, contentHash };
}
