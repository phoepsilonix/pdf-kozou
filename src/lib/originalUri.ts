// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/originalUri.ts
//
// モバイルで取り込んだファイルの「元の URI」から、人が読める場所の表記を作る。
//
// Android のファイル選択は content:// の URI を返す。多くは
// `content://com.android.providers.media.documents/document/msf%3A1000000123` のような
// 不透明な ID で、ファイルの場所そのものは読み取れない。そこで、
//   1. 場所が URI に入っている形式（内蔵ストレージ・SDカード・ダウンロードの実パス・file://）
//      は、その場所を `path` として返す
//   2. 提供元（ダウンロード・メディア・Google ドライブ・OneDrive・Dropbox・iCloud Drive 等）
//      が分かるものは、`provider` として返す（表示名は呼び出し側が翻訳する）
//   3. どちらも分からなければ null（何も表示しない。誤解を招く表示は出さない）
// 提供元の判定表は、実機の URI を見ながら増やせるよう、下の表だけを直せばよい作りにしている。

export type SourceProvider =
  | "downloads"
  | "media"
  | "gdrive"
  | "onedrive"
  | "dropbox"
  | "icloud"
  | "file_provider";

export interface OriginalLocation {
  /** ファイルの場所（読み取れた場合） */
  path: string | null;
  /** 提供元（判定できた場合） */
  provider: SourceProvider | null;
}

// content:// の authority（前方一致）→ 提供元
const AUTHORITY_PROVIDERS: [prefix: string, provider: SourceProvider][] = [
  ["com.android.providers.downloads.documents", "downloads"],
  ["com.android.providers.media.documents", "media"],
  ["com.google.android.apps.docs.storage", "gdrive"],
  ["com.microsoft.skydrive", "onedrive"],
  ["com.dropbox", "dropbox"],
];

// file:// のパスに含まれる印 → 提供元（iOS のファイル App 経由など）
const PATH_PROVIDERS: [needle: string, provider: SourceProvider][] = [
  ["/com~apple~CloudDocs/", "icloud"],
  ["/Mobile Documents/", "icloud"],
  ["/File Provider Storage/", "file_provider"],
];

// Android の取り込み時に、Rust 側が元の URI の末尾へ付ける「場所」のフラグメント。
// ダウンロード等の URI は不透明な ID で場所が読めないため、MediaStore から調べた
// フォルダ込みの場所をここに入れて持ち回る (src-tauri/src/platform/mod.rs と揃える)。
const LOCATION_FRAGMENT = "kozou-loc=";

/**
 * 元の URI の「同じファイルか」の比較に使うキー。場所のフラグメントは表示用の付加情報で、
 * 取得できたかどうかで変わりうるので、比較からは外す。
 */
export function sourceUriKey(uri: string): string {
  const i = uri.indexOf(`#${LOCATION_FRAGMENT}`);
  return i < 0 ? uri : uri.slice(0, i);
}

function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

/** 元の URI から、場所・提供元を読み取る。何も分からなければ null。 */
export function describeOriginalUri(uri: string): OriginalLocation | null {
  let u: URL;
  try {
    u = new URL(uri);
  } catch {
    return null;
  }

  if (u.protocol === "file:") {
    const path = safeDecode(u.pathname);
    if (!path) return null;
    const hit = PATH_PROVIDERS.find(([needle]) => path.includes(needle));
    if (!hit) return { path, provider: null };
    // iOS の実パスは /private/var/mobile/Library/Mobile Documents/com~apple~CloudDocs/… のように
    // 長い内部パスなので、提供元の中の場所（印より後ろ）だけを見せる。
    const rest = path.slice(path.indexOf(hit[0]) + hit[0].length);
    return { path: rest ? `/${rest}` : null, provider: hit[1] };
  }

  if (u.protocol !== "content:") return null;

  const host = u.hostname;
  const decoded = safeDecode(u.pathname); // /document/primary:Download/foo.pdf など
  const doc = decoded.match(/\/document\/([^:/]+):(.*)$/);

  // 内蔵ストレージ・SDカード: ボリューム + パスが入っている
  if (host === "com.android.externalstorage.documents") {
    if (!doc) return null;
    const [, volume, rest] = doc;
    return { path: volume === "primary" ? `/${rest}` : `[${volume}] /${rest}`, provider: null };
  }

  const hit = AUTHORITY_PROVIDERS.find(([prefix]) => host.startsWith(prefix));
  const provider = hit ? hit[1] : null;

  // ダウンロード: raw:/storage/emulated/0/Download/foo.pdf の形なら実パスが入っている
  if (provider === "downloads" && doc && doc[1] === "raw") {
    return { path: doc[2], provider };
  }
  // 取り込み時に MediaStore から調べた、フォルダ込みの場所 (取れたときだけ付いている)
  const loc = u.hash.startsWith(`#${LOCATION_FRAGMENT}`)
    ? safeDecode(u.hash.slice(LOCATION_FRAGMENT.length + 1))
    : "";
  if (loc) return { path: loc, provider };
  return provider ? { path: null, provider } : null;
}
