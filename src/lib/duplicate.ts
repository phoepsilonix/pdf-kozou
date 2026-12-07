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

import { diagLog } from "./diagLog";
import { sourceUriKey } from "./originalUri";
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
  // 判定結果と理由を診断ログへ残す（モバイルのみ。実機で重複判定の挙動を確かめるため）。
  const done = (result: DuplicateResult, reason: string): DuplicateResult => {
    if (mobile) {
      diagLog(
        `重複判定: ${result.duplicate ? "重複(追加しない)" : "追加"} / ${reason} / ` +
          `${candidate.filename} ${candidate.sizeBytes ?? "?"}B ` +
          `元URI=${candidate.sourceUri ?? "(なし)"} 一覧=${known.length}件`,
      );
    }
    return result;
  };

  if (known.some((f) => f.path === candidate.path)) {
    return done({ duplicate: true }, "同じパス");
  }

  if (candidate.sourceUri) {
    // 場所のフラグメント(表示用の付加情報)は比較に使わない
    const key = sourceUriKey(candidate.sourceUri);
    const same = known.some((f) => f.sourceUri !== undefined && sourceUriKey(f.sourceUri) === key);
    return done({ duplicate: same }, same ? "元URIが一致" : "元URIが一致するものなし");
  }

  if (!mobile) return { duplicate: false };

  const cands = known.filter(
    (f) => !f.sourceUri && f.filename === candidate.filename && f.sizeBytes === candidate.sizeBytes,
  );
  if (cands.length === 0) return done({ duplicate: false }, "名前・サイズが一致するものなし");

  const contentHash = await fileContentHash(candidate.path).catch(() => undefined);
  if (contentHash === undefined) return done({ duplicate: false }, "内容ハッシュを取得できない");
  for (const c of cands) {
    const h = c.contentHash ?? (await fileContentHash(c.path).catch(() => undefined));
    if (h === contentHash)
      return done({ duplicate: true, contentHash }, "名前・サイズ・内容が一致");
  }
  return done({ duplicate: false, contentHash }, "名前・サイズは同じだが内容が違う");
}
