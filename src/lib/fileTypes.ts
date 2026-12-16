// src/lib/fileTypes.ts
// 入力として受け付けるファイル形式の定義 (PDF・画像・SVG)

/**
 * Tauri のドラッグ&ドロップ/ファイル選択で受け取る File オブジェクトには、
 * ブラウザ標準の File 型にはない絶対パス文字列が `path` プロパティとして
 * 付与される。webkitRelativePath はブラウザ標準（File 型に既存）。
 */
export type FileWithPath = File & { path?: string };

/** 対応するファイル拡張子（小文字） */
export const SUPPORTED_EXTENSIONS = [
  "pdf",
  "svg",
  "jpg",
  "jpeg",
  "png",
  "bmp",
  "gif",
  "tiff",
  "tif",
  "webp",
] as const;

/** 拡張子文字列から 対応ファイルかどうかを判定する */
export function isSupportedExtension(filename: string): boolean {
  const ext = filename.split(".").pop()?.toLowerCase() ?? "";
  return (SUPPORTED_EXTENSIONS as readonly string[]).includes(ext);
}

/** ファイルパスから拡張子を除いたステム部分を返す */
export function stemName(filename: string): string {
  return filename.replace(/\.[^/.]+$/, "");
}

/** ファイルリストに非 PDF（変換が必要な）ファイルが含まれるか判定 */
export function hasNonPdf(filenames: string[]): boolean {
  return filenames.some((f) => {
    const ext = f.split(".").pop()?.toLowerCase() ?? "";
    return ext !== "pdf";
  });
}

/** 画像ファイル拡張子 */
export const IMAGE_EXTENSIONS = [
  "jpg",
  "jpeg",
  "png",
  "svg",
  "gif",
  "bmp",
  "tif",
  "tiff",
  "webp",
  "pnm",
  "pgm",
  "ppm",
  "pbm",
];

/** ファイル名リストに画像ファイルが含まれるか */
export function hasImage(filenames: string[]): boolean {
  return filenames.some((f) => {
    const ext = f.split(".").pop()?.toLowerCase() ?? "";
    return IMAGE_EXTENSIONS.includes(ext);
  });
}
