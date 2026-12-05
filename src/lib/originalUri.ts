// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/originalUri.ts
//
// モバイルで取り込んだファイルの「元の URI」から、人が読める場所の表記を作る。
//
// Android のファイル選択は content:// の URI を返す。多くは
// `content://com.android.providers.media.documents/document/msf%3A1000000123` のような
// 不透明な ID で、場所は読み取れない（その場合は null を返し、表示しない）。
// 内蔵ストレージ・SDカードを直接指す形式 (com.android.externalstorage.documents) だけは、
// `primary:Download/foo.pdf` のように場所が入っているので、読める形にする。
// file:// の URI (iOS で元の場所を指す場合など) はパスをそのまま返す。

function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

/** 元の場所を表す文字列。読み取れない（不透明な ID など）場合は null。 */
export function describeOriginalUri(uri: string): string | null {
  let u: URL;
  try {
    u = new URL(uri);
  } catch {
    return null;
  }
  if (u.protocol === "file:") {
    const p = safeDecode(u.pathname);
    return p || null;
  }
  if (u.protocol === "content:" && u.hostname === "com.android.externalstorage.documents") {
    // /document/primary%3ADownload%2Ffoo.pdf → /document/primary:Download/foo.pdf
    const decoded = safeDecode(u.pathname);
    const m = decoded.match(/\/document\/([^:/]+):(.*)$/);
    if (!m) return null;
    const [, volume, rest] = m;
    return volume === "primary" ? `/${rest}` : `[${volume}] /${rest}`;
  }
  return null;
}
