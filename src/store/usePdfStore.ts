// src/store/usePdfStore.ts
import { create } from "zustand";
import { persist } from "zustand/middleware";
import { type SortDirection, type SortKey, sortFileEntries } from "../lib/fileSort";
import type { PdfInfo, TrimMargins } from "../lib/tauri";

export type ImpositionMode = "1up" | "2up" | "4up" | "booklet" | "booklet-rtl";

export interface FileEntry {
  id: number;
  path: string;
  filename: string;
  pageCount: number;
  sizeBytes: number;
  /** 更新日時(UNIX エポックからのミリ秒)。不明な場合は 0/未設定。 */
  modifiedMs?: number;
  /** モバイルで取り込んだときの元の URI (content:// / file://)。重複判定に使う。 */
  sourceUri?: string;
  selected: boolean;
}

let _entryId = 1;
export function makeEntryId() {
  return _entryId++;
}

interface PdfStore {
  fileList: FileEntry[];
  addFiles: (entries: Omit<FileEntry, "id">[]) => void;
  removeFile: (id: number) => void;
  toggleSelect: (id: number) => void;
  selectAll: () => void;
  selectNone: () => void;
  clearList: () => void;
  reorderFiles: (fromId: number, toId: number) => void;
  /** ファイル名(数値順またはハッシュ名の文字コード順)または更新日時の昇順/降順に一覧を並び替える。 */
  sortFiles: (key: SortKey, direction: SortDirection) => void;

  filePath: string | null;
  pdfInfo: PdfInfo | null;
  setFile: (path: string, info: PdfInfo) => void;
  clearFile: () => void;
  redactOutsideCrop: boolean;
  setRedactOutsideCrop: (v: boolean) => void;
  /** redactOutsideCrop 有効時、CropBox 外側に持たせる余白 (pt、上下左右共通) */
  redactMarginPt: number;
  setRedactMarginPt: (v: number) => void;
  /** true = 上下左右を個別に指定するモード（false = redactMarginPt を共通で使用） */
  redactMarginLinked: boolean;
  setRedactMarginLinked: (v: boolean) => void;
  redactMarginTop: number;
  setRedactMarginTop: (v: number) => void;
  redactMarginBottom: number;
  setRedactMarginBottom: (v: number) => void;
  redactMarginLeft: number;
  setRedactMarginLeft: (v: number) => void;
  redactMarginRight: number;
  setRedactMarginRight: (v: number) => void;
  /** 埋め込み画像の再圧縮先 DPI (0 = 無効/従来通り) */
  imageRecompress: boolean;
  setImageRecompress: (v: boolean) => void;
  imageDpi: number;
  setImageDpi: (v: number) => void;
  /** image_dpi 有効時の JPEG 品質 (1-100) */
  imageJpegQuality: number;
  setImageJpegQuality: (v: number) => void;
  /** 埋め込み画像を実際に表示されている範囲だけに切り詰める */
  cropToVisibleImageArea: boolean;
  setCropToVisibleImageArea: (v: boolean) => void;
  /** 埋め込みの JPEG 画像を、無劣化でプログレッシブ化する (画素は変わらない) */
  jpegProgressive: boolean;
  setJpegProgressive: (v: boolean) => void;
  /** オブジェクトストリームを使用してPDF内部の構造をさらに圧縮する */
  objectStream: boolean;
  setObjectStream: (v: boolean) => void;
  /** トリミングのプレビュー時に、redact + オブジェクトストリーム有効の標準圧縮を掛けて表示・保存する */
  trimPreviewCompress: boolean;
  setTrimPreviewCompress: (v: boolean) => void;
  /** トリミング後の大きさをそのままページサイズにする（MediaBox ← CropBox） */
  trimResizeToCrop: boolean;
  setTrimResizeToCrop: (v: boolean) => void;

  // --- GS管理 ---
  gsAvailable: boolean;
  setGsAvailable: (v: boolean) => void;
  useGsPreference: boolean;
  setUseGsPreference: (v: boolean) => void;
  activeCompressMode: "mupdf" | "gs";
  setActiveCompressMode: (mode: "mupdf" | "gs") => void;
  initCompressMode: () => void;
  /** ユーザーが明示指定した GS 実行ファイルのパス（空文字列 = 未指定） */
  customGsPath: string;
  setCustomGsPath: (path: string) => void;

  trimMargins: TrimMargins;
  setTrimMargins: (m: TrimMargins) => void;
  previewPage: number;
  setPreviewPage: (n: number) => void;
  lastSaveDir: string | null;
  setLastSaveDir: (dir: string) => void;

  /// Android: SAF (ACTION_OPEN_DOCUMENT_TREE) で選んだ保存先フォルダを
  /// アプリ再起動後も記憶し、毎回のフォルダ選択を省くための永続化。
  /// takePersistableUriPermission 済みのURIなので、権限自体は
  /// OS側で維持されるが、どのフォルダを選んだかはこちらで覚えておく
  /// 必要がある。
  androidSaveFolder: { treeUri: string; folderName: string } | null;
  setAndroidSaveFolder: (folder: { treeUri: string; folderName: string } | null) => void;
  isProcessing: boolean;
  setProcessing: (v: boolean) => void;
  lastError: string | null;
  setError: (e: string | null) => void;
  resetTrimState: () => void;

  // --- 変換レイアウト設定（DOCX/EPUB/HTML等リフロー文書用）---
  convertLayoutW: number;
  convertLayoutH: number;
  convertLayoutEm: number;
  setConvertLayout: (w: number, h: number, em: number) => void;

  // --- 標準ページサイズ設定（画像→PDF/画像変換時に適用）---
  // 画像はページサイズ情報を持たないため、この設定で出力ページサイズを決める。
  // PDF入力など既にサイズが確定しているものには適用しない。
  pageSizeId: import("../lib/pageSize").PageSizeId;
  pageOrientation: import("../lib/pageSize").PageOrientation;
  impositionMode: ImpositionMode;
  setPageSize: (
    id: import("../lib/pageSize").PageSizeId,
    orientation: import("../lib/pageSize").PageOrientation,
  ) => void;
  setImpositionMode: (mode: ImpositionMode) => void;
  setOrientation: (orientation: import("../lib/pageSize").PageOrientation) => void;
  /// 特定ファイルのページ数を更新（レイアウト変更後に呼ぶ）
  updatePageCount: (path: string, pageCount: number) => void;

  /// 機能ごとのプレビュー表示フラグ（未設定 = true 扱い）
  previewEnabled: Record<string, boolean>;
  setPreviewEnabled: (page: string, enabled: boolean) => void;
  autoDetectOrientation: (info: PdfInfo | FileEntry[] | null) => "portrait" | "landscape";

  /// レイアウト切り替え（設定/プレビューの横並び・縦積み）を手動で強制するか。
  /// "auto" = 画面幅で自動判定（既定）、"narrow" = 常に縦積み、"wide" = 常に横並び
  layoutModeOverride: "auto" | "narrow" | "wide";
  setLayoutModeOverride: (mode: "auto" | "narrow" | "wide") => void;

  /// 上部のテーマメニュー・ツールメニューをフローティング（トグルで畳む）表示にするか。
  /// 縦積み(narrow)時／横並び(wide)時でそれぞれ独立してオン/オフを保存する。
  /// 既定: モバイル(縦積み)は ON、デスクトップ(横並び)は OFF。
  floatingMenuNarrow: boolean;
  floatingMenuWide: boolean;
  setFloatingMenuNarrow: (v: boolean) => void;
  setFloatingMenuWide: (v: boolean) => void;
}

/**
 * 一覧への追加で「ファイル名・サイズ・ページ数が同じなら同一ファイル」とみなして弾くか。
 * 毎回パスが変わる一時コピーを使うモバイルでだけ有効にする(アプリ起動時に App が設定する)。
 */
let identityDedup = false;
export function setIdentityDedup(v: boolean) {
  identityDedup = v;
}

export const usePdfStore = create<PdfStore>()(
  persist(
    (set, get) => ({
      fileList: [],
      addFiles: (entries) =>
        set((s) => {
          const existingPaths = new Set(s.fileList.map((f) => f.path));
          // モバイル(Android/iOS)では content:// / file:// URI から都度新しい
          // 一時ファイルへコピーするため(src-tauri/src/platform/mod.rs の
          // filepath_to_local)、同じファイルを再度選んでも path は毎回異なる
          // 値になり、path だけの比較では重複を検出できない。そこで:
          //  - 元の URI を取得できたものは、URI が一致するときだけ同一ファイルとみなす
          //    (別フォルダの同名ファイルは URI が違うので別ファイルとして追加される)
          //  - 元の URI を取得できなかったものは、モバイルに限り、
          //    ファイル名・サイズ・ページ数がすべて一致する場合も同一ファイルとみなして弾く。
          // デスクトップは実ファイルのパスなので path の比較だけで十分であり、
          // フォルダが違えば同名・同サイズ・同内容のファイルでも別のファイルとして追加する。
          const useIdentity = identityDedup;
          const identityOf = (f: { filename: string; sizeBytes?: number; pageCount: number }) =>
            `${f.filename}\u0000${f.sizeBytes}\u0000${f.pageCount}`;
          const existingIdentity = new Set(useIdentity ? s.fileList.map(identityOf) : []);
          const existingUris = new Set(
            s.fileList.map((f) => f.sourceUri).filter((u): u is string => !!u),
          );
          const fresh: FileEntry[] = [];
          for (const e of entries) {
            if (existingPaths.has(e.path)) continue;
            if (e.sourceUri) {
              if (existingUris.has(e.sourceUri)) continue;
              existingUris.add(e.sourceUri);
            } else if (useIdentity) {
              const identity = identityOf(e);
              if (existingIdentity.has(identity)) continue;
              existingIdentity.add(identity);
            }
            existingPaths.add(e.path);
            fresh.push({ ...e, id: makeEntryId() });
          }
          return { fileList: [...s.fileList, ...fresh] };
        }),
      removeFile: (id) => set((s) => ({ fileList: s.fileList.filter((f) => f.id !== id) })),
      toggleSelect: (id) =>
        set((s) => ({
          fileList: s.fileList.map((f) => (f.id === id ? { ...f, selected: !f.selected } : f)),
        })),
      selectAll: () =>
        set((s) => ({ fileList: s.fileList.map((f) => ({ ...f, selected: true })) })),
      selectNone: () =>
        set((s) => ({ fileList: s.fileList.map((f) => ({ ...f, selected: false })) })),
      clearList: () => set({ fileList: [] }),
      reorderFiles: (fromId, toId) =>
        set((s) => {
          const arr = [...s.fileList];
          const fi = arr.findIndex((f) => f.id === fromId);
          const ti = arr.findIndex((f) => f.id === toId);
          if (fi < 0 || ti < 0 || fi === ti) return {};
          const [item] = arr.splice(fi, 1);
          arr.splice(ti, 0, item);
          return { fileList: arr };
        }),
      sortFiles: (key, direction) =>
        set((s) => ({
          fileList: sortFileEntries(
            s.fileList,
            { name: (f) => f.filename, modified: (f) => f.modifiedMs },
            key,
            direction,
          ),
        })),

      filePath: null,
      pdfInfo: null,
      setFile: (path, info) => set({ filePath: path, pdfInfo: info }),
      clearFile: () => set({ filePath: null, pdfInfo: null }),

      // crop領域外圧縮
      redactOutsideCrop: true,
      setRedactOutsideCrop: (v) => set({ redactOutsideCrop: v }),
      redactMarginPt: 20,
      setRedactMarginPt: (v) => set({ redactMarginPt: v }),
      redactMarginLinked: true,
      setRedactMarginLinked: (v) => set({ redactMarginLinked: v }),
      redactMarginTop: 20,
      setRedactMarginTop: (v) => set({ redactMarginTop: v }),
      redactMarginBottom: 20,
      setRedactMarginBottom: (v) => set({ redactMarginBottom: v }),
      redactMarginLeft: 20,
      setRedactMarginLeft: (v) => set({ redactMarginLeft: v }),
      redactMarginRight: 20,
      setRedactMarginRight: (v) => set({ redactMarginRight: v }),
      // 画像DPI/JPEG品質 (0 = 無効)
      imageRecompress: false,
      setImageRecompress: (v) => set({ imageRecompress: v }),
      imageDpi: 144,
      setImageDpi: (v) => set({ imageDpi: v }),
      imageJpegQuality: 85,
      setImageJpegQuality: (v) => set({ imageJpegQuality: v }),
      cropToVisibleImageArea: true,
      setCropToVisibleImageArea: (v) => set({ cropToVisibleImageArea: v }),
      jpegProgressive: true,
      setJpegProgressive: (v) => set({ jpegProgressive: v }),
      objectStream: true,
      setObjectStream: (v) => set({ objectStream: v }),
      trimPreviewCompress: true,
      setTrimPreviewCompress: (v) => set({ trimPreviewCompress: v }),
      trimResizeToCrop: false,
      setTrimResizeToCrop: (v) => set({ trimResizeToCrop: v }),

      // GS初期化
      gsAvailable: false,
      setGsAvailable: (v) => set({ gsAvailable: v }),
      useGsPreference: false,
      setUseGsPreference: (v) => set({ useGsPreference: v }),
      activeCompressMode: "mupdf",
      setActiveCompressMode: (mode) => set({ activeCompressMode: mode }),
      initCompressMode: () => {
        const { gsAvailable, useGsPreference } = get();
        set({ activeCompressMode: gsAvailable && useGsPreference ? "gs" : "mupdf" });
      },
      customGsPath: "",
      setCustomGsPath: (path) => set({ customGsPath: path }),

      trimMargins: { left: 0, right: 0, top: 0, bottom: 0 },
      setTrimMargins: (m) => set({ trimMargins: m }),
      previewPage: 0,
      setPreviewPage: (n) => set({ previewPage: n }),
      lastSaveDir: null,
      setLastSaveDir: (dir) => set({ lastSaveDir: dir }),

      androidSaveFolder: null,
      setAndroidSaveFolder: (folder) => set({ androidSaveFolder: folder }),
      isProcessing: false,
      setProcessing: (v) => set({ isProcessing: v }),
      lastError: null,
      setError: (e) => set({ lastError: e }),
      resetTrimState: () => set({ trimMargins: { left: 0, right: 0, top: 0, bottom: 0 } }),

      convertLayoutW: 450,
      convertLayoutH: 600,
      convertLayoutEm: 12,
      setConvertLayout: (w, h, em) =>
        set({ convertLayoutW: w, convertLayoutH: h, convertLayoutEm: em }),

      pageSizeId: "A4",
      pageOrientation: "auto",
      impositionMode: "1up",
      setPageSize: (id, orientation) => {
        set((_state) => {
          return {
            pageSizeId: id,
            pageOrientation: orientation,
          };
        });
      },
      setImpositionMode: (mode) => set({ impositionMode: mode }),
      setOrientation: (orientation) => set({ pageOrientation: orientation }),

      updatePageCount: (path, pageCount) =>
        set((s) => ({
          fileList: s.fileList.map((f) => (f.path === path ? { ...f, pageCount } : f)),
        })),

      previewEnabled: {},
      setPreviewEnabled: (page, enabled) =>
        set((s) => ({ previewEnabled: { ...s.previewEnabled, [page]: enabled } })),

      layoutModeOverride: "auto",
      setLayoutModeOverride: (mode) => set({ layoutModeOverride: mode }),

      floatingMenuNarrow: true,
      floatingMenuWide: false,
      setFloatingMenuNarrow: (v) => set({ floatingMenuNarrow: v }),
      setFloatingMenuWide: (v) => set({ floatingMenuWide: v }),
      // 自動向き判定
      autoDetectOrientation: (input) => {
        const aspects: number[] = [];
        if (Array.isArray(input)) {
          input.forEach((f) => {
            if (f.pageCount && f.pageCount > 0) aspects.push(1.0); // 簡易
          });
        } else if (input && "pages" in input) {
          (input as PdfInfo).pages.forEach((p) => {
            const w = p.rotate === 90 || p.rotate === 270 ? p.h : p.w;
            const h = p.rotate === 90 || p.rotate === 270 ? p.w : p.h;
            aspects.push(w / h);
          });
        }
        if (aspects.length === 0) return "portrait";
        const median = aspects.sort((a, b) => a - b)[Math.floor(aspects.length / 2)];
        return median > 1.05 ? "landscape" : "portrait";
      },
    }),
    {
      name: "pdf-kozou-storage",
      partialize: (state) => ({
        useGsPreference: state.useGsPreference,
        customGsPath: state.customGsPath,
        lastSaveDir: state.lastSaveDir,
        androidSaveFolder: state.androidSaveFolder,
        convertLayoutW: state.convertLayoutW,
        convertLayoutH: state.convertLayoutH,
        convertLayoutEm: state.convertLayoutEm,
        pageSizeId: state.pageSizeId,
        pageOrientation: state.pageOrientation,
        impositionMode: state.impositionMode,
        previewEnabled: state.previewEnabled,
        layoutModeOverride: state.layoutModeOverride,
        floatingMenuNarrow: state.floatingMenuNarrow,
        floatingMenuWide: state.floatingMenuWide,
        redactMarginPt: state.redactMarginPt,
        redactMarginLinked: state.redactMarginLinked,
        redactMarginTop: state.redactMarginTop,
        redactMarginBottom: state.redactMarginBottom,
        redactMarginLeft: state.redactMarginLeft,
        redactMarginRight: state.redactMarginRight,
        imageDpi: state.imageDpi,
        imageJpegQuality: state.imageJpegQuality,
        objectStream: state.objectStream,
        trimPreviewCompress: state.trimPreviewCompress,
        trimResizeToCrop: state.trimResizeToCrop,
      }),
    },
  ),
);
