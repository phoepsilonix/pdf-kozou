// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/pages/MergePage.tsx
export default MergePage;

import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { LiveRegion } from "../components/A11yControls";
import {
  BtnBack,
  BtnPrimary,
  ErrorView,
  PageHeader,
  Spinner,
  TapRevealText,
  ThumbCard,
} from "../components/common";
import { FileSortSelect } from "../components/FileSortSelect";
import { HintPopup } from "../components/HintPopup";
import { MergePageCell } from "../components/MergePageCell";
import { MetadataEditModal } from "../components/MetadataEditModal";
import { PageSelectionBar } from "../components/PageSelectionBar";
import { PageSizeSelector } from "../components/PageSizeSelector";
import { PageZoomModal, type ZoomPage } from "../components/PageZoomModal";
import { useA11y } from "../hooks/useA11y";
import { useKeyboardShortcuts } from "../hooks/useKeyboardShortcuts";
import { useIsMobilePlatform } from "../hooks/usePlatform";
import { useSaveDialog } from "../hooks/useSaveDialog";
import { useViewport } from "../hooks/useViewport";
import { autoScrollOnDrag } from "../lib/dragAutoScroll";
import { checkDuplicate, type FileIdentity } from "../lib/duplicate";
import { invokeDialog, useProcessingGuard } from "../lib/fileDialogGuard";
import { setMergeListToolbarPosition, useMergeListToolbarPosition } from "../lib/fileListToolbar";
import { buildName, opSuffix, stem } from "../lib/filename";
import { type SortDirection, type SortKey, sortFileEntries } from "../lib/fileSort";
import { type FileWithPath, hasImage, isMupdfExtension } from "../lib/fileTypes";
import { formatModified } from "../lib/formatDate";
import { useI18n } from "../lib/i18n";
import {
  includedItems,
  isGrouped,
  isPristine,
  itemsForEntry,
  type MoveMode,
  moveItem,
  moveSelected,
  moveSelectedAfter,
  type PageItem,
  regroup,
  remapEntry,
  toggleExcludeSelected,
} from "../lib/pageItems";
import { resolvePageSizePt } from "../lib/pageSize";
import { formatFilenameForSpeech } from "../lib/speakName";
import {
  getOriginalUri,
  getPdfInfo,
  getUniqueTempPath,
  type MergeResponse,
  mergePdf,
  type PdfInfo,
  renderPage,
  reorderPdf,
} from "../lib/tauri";
//import { C, F } from "../lib/theme";
import { F } from "../lib/theme";
import { tts } from "../lib/tts";
import { FS } from "../lib/typography";
import { usePdfStore } from "../store/usePdfStore";
import { CompressPage } from "./CompressPage";

interface PdfEntry {
  id: number;
  path: string;
  filename: string;
  pageCount: number;
  modifiedMs?: number; // 更新日時(並べ替え用・重複判定用)
  /** 重複判定用: ファイルサイズ・モバイルで取り込んだときの元URI・内容ハッシュ */
  sizeBytes?: number;
  sourceUri?: string;
  contentHash?: string;
  thumbs: (string | undefined)[];
  pages?: { w: number; h: number }[]; // アスペクト比用
  /** ページを展開して並べ替えパネルを開いているか */
  expanded: boolean;
}

/** ページ展開ボタンのアイコン: 重なったページ + 開閉を示す矢印 */
function PagesIcon({ open }: { open: boolean }) {
  return (
    <svg
      width="18"
      height="18"
      viewBox="0 0 18 18"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinejoin="round"
      strokeLinecap="round"
      aria-hidden="true"
    >
      <rect x="2.5" y="1.5" width="8" height="10.5" rx="1" />
      <rect x="6.5" y="4.5" width="8" height="10.5" rx="1" fill="var(--c-bgCard)" />
      <path d={open ? "M8.8 12.2l2-2 2 2" : "M8.8 9.8l2 2 2-2"} />
    </svg>
  );
}

/** ふたつの並びが、同じページを同じ順・同じ除外状態で並べているか */
const sameItems = (a: PageItem[], b: PageItem[]) =>
  a.length === b.length && a.every((it, i) => it.key === b[i].key && it.excluded === b[i].excluded);

/** ファイルの札の色（ページ単位表示で、どのファイルのページかを見分ける） */
const fileColor = (idx: number) => `hsl(${(idx * 67) % 360} 55% 40%)`;

type Phase = "edit" | "preview" | "processing" | "result" | "error" | "compress";

let _id = 1;
const THUMB_DPI = 60;
const PREV_DPI = 60;

export function MergePage({ initPaths = [] }: { initPaths?: string[] }) {
  const { setError, convertLayoutW, convertLayoutH, convertLayoutEm, pageSizeId, pageOrientation } =
    usePdfStore();
  const { announceScreen, announceSuccess, announceError, announceKey } = useA11y();
  const { t } = useI18n();
  const toolbarPos = useMergeListToolbarPosition();
  const { isNarrow } = useViewport();
  const mobilePlatform = useIsMobilePlatform();
  const [statusMsg] = useState("");
  const [metaEditOpen, setMetaEditOpen] = useState(false);

  // 画面表示時の読み上げ
  // biome-ignore lint/correctness/useExhaustiveDependencies: マウント時に一度だけ画面名を読み上げる意図。
  useEffect(() => {
    announceScreen("screen.merge");
  }, []);

  // ショートカット
  useKeyboardShortcuts({
    "Ctrl+Enter": () => {
      if (phase === "edit") {
        tts.speak(t("shortcut.executing"));
        // edit では保存に直行せず、まずプレビュー画面へ遷移する（画面の
        // プレビューボタンと同じ）。保存はプレビュー画面で Ctrl+S / Ctrl+Shift+S。
        handlePreview();
      }
    },
    "Ctrl+S": () => {
      if (phase === "preview" || phase === "result") {
        tts.speak(t("shortcut.saving"));
        handleSave();
      }
    },
    "Ctrl+Shift+S": () => {
      if (phase === "preview" || phase === "result") {
        tts.speak(t("shortcut.compress_saving"));
        handleSaveWithCompress();
      }
    },
    "Ctrl+Shift+O": () => {
      // 圧縮せずそのまま保存（Ctrl+S と同じ直接保存。圧縮保存と対のキー）
      if (phase === "preview" || phase === "result") {
        tts.speak(t("shortcut.save_original"));
        handleSave();
      }
    },
    // biome-ignore lint/correctness/noComponentHookFactories: ショートカットマップのキー名（Escape/F1等）であり、コンポーネント定義ではない（誤検出）
    Escape: () => {
      if (phase === "result") {
        setPhase("edit");
        tts.speak(t("shortcut.back_to_edit"));
      }
    },
    // biome-ignore lint/correctness/noComponentHookFactories: ショートカットマップのキー名（Escape/F1等）であり、コンポーネント定義ではない（誤検出）
    F1: () => announceKey("shortcut.tool"),
  });
  const { pickSave, commitSave, discardSave } = useSaveDialog();

  const [phase, setPhase] = useState<Phase>("edit");
  useProcessingGuard(phase === "processing");
  const [entries, setEntries] = useState<PdfEntry[]>([]);
  // initPathsがある場合は最初のロード完了まで「ロード中」を示すフラグ
  const [initLoading, setInitLoading] = useState(initPaths.length > 0);
  const [result, setResult] = useState<MergeResponse | null>(null);
  const [errMsg, setErrMsg] = useState("");
  const [dropOver, setDropOver] = useState(false);
  const [dragId, setDragId] = useState<number | null>(null);
  const [dragOverId, setDragOverId] = useState<number | null>(null);
  const [previewThumbs, setPreviewThumbs] = useState<string[]>([]);
  // プレビューで拡大表示中のページ（結合後の通しページ位置, 0始まり）。null = 閉じている
  const [zoomIdx, setZoomIdx] = useState<number | null>(null);
  // 編集画面でページ展開パネルから開いた拡大表示（対象ファイルの id と、その並び順での位置）
  const [editZoom, setEditZoom] = useState<{ list: PageItem[]; pos: number } | null>(null);
  // 展開パネルのサムネイル読み込みが進んだことを再描画へ伝える（実体は thumbCache）
  const [, setThumbTick] = useState(0);
  // 全ファイルのページを出力順に1列に並べたもの（結合・並べ替え・除外の唯一の正）。
  // ファイルごとの展開パネルも、ページ単位表示も、これを編集する。
  const [items, setItems] = useState<PageItem[]>([]);
  const [viewMode, setViewMode] = useState<"file" | "page">("file");
  // ページ単位表示で選択中のページ（PageItem.key）
  const [selected, setSelected] = useState<Set<string>>(new Set());
  // 「指定のページの後ろへ移動」の移動先をタップで選んでいる最中か
  // 「指定のページの後ろへ」の移動先を選んでいる範囲: "all"=ページ単位表示の全体 / 数値=そのファイルの展開パネル
  const [pickScope, setPickScope] = useState<"all" | number | null>(null);
  // ドラッグ中のページ（PageItem.key）
  const [dragKey, setDragKey] = useState<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const pageScrollRef = useRef<HTMLDivElement>(null);
  const prevIdsRef = useRef<number[]>([]);
  // ページ単位 → ファイル単位でまとめ直したときの、まとめ直し後と元の並び（復元用）
  const pageSnapshot = useRef<{ grouped: PageItem[]; original: PageItem[] } | null>(null);
  // ファイル単位に切り替えたときに、まとめ直しが起きたか（お知らせ表示用）
  const [regrouped, setRegrouped] = useState(false);
  const thumbQueue = useRef<Promise<void>>(Promise.resolve());
  const loadedAll = useRef<Set<number>>(new Set());
  const [savePath, setSavePath] = useState("");
  const [mergedInfo, setMergedInfo] = useState<PdfInfo | null>(null);
  const dragCounter = useRef(0);
  // initPaths を一度だけ読み込んだかフラグ
  const initLoaded = useRef(false);
  // ページサムネイルのキャッシュ（path#pageIndex -> b64）。
  // 編集画面のサムネとプレビューは同一DPI(60)なので共用でき、
  // プレビューを押すたびに再レンダリングするのを防ぐ。
  const thumbCache = useRef<Map<string, string>>(new Map());
  const tkey = useCallback((path: string, i: number) => `${path}#${i}`, []);
  // 既に取り込み済みのパス集合。ファイル追加時に「実際に追加された分」だけを
  // 音声ガイドで読み上げるため、重複・既存を同期的に判定するのに使う。
  // entries の変化（削除を含む）に追従させる。
  const knownPaths = useRef<Set<string>>(new Set());
  // 重複判定用: 一覧にあるファイルと、このバッチで追加済みのファイル
  const knownFiles = useRef<FileIdentity[]>([]);
  useEffect(() => {
    knownPaths.current = new Set(entries.map((e) => e.path));
    knownFiles.current = entries.map((e) => ({
      path: e.path,
      sourceUri: e.sourceUri,
      filename: e.filename,
      sizeBytes: e.sizeBytes,
      modifiedMs: e.modifiedMs,
      contentHash: e.contentHash,
    }));
  }, [entries]);

  // ファイルの増減・並びの変化を items へ反映する。
  // ・追加されたファイルのページは末尾へ、削除されたファイルのページは取り除く
  // ・ファイルの並び順が入れ替わったときは、ファイルごとのまとまりに並べ直す
  //   （ページ単位で混ぜた並びは、ファイルを動かすとまとめ直される）
  useEffect(() => {
    const ids = entries.map((e) => e.id);
    const prev = prevIdsRef.current;
    const prevSet = new Set(prev);
    const idSet = new Set(ids);
    const keptPrev = prev.filter((i) => idSet.has(i));
    const keptNow = ids.filter((i) => prevSet.has(i));
    const reordered = keptPrev.some((id, k) => id !== keptNow[k]);
    setItems((cur) => {
      let next = cur.filter((it) => idSet.has(it.entryId));
      for (const e of entries) {
        if (!prevSet.has(e.id)) next = [...next, ...itemsForEntry(e.id, e.pageCount)];
      }
      return reordered ? regroup(next, ids) : next;
    });
    prevIdsRef.current = ids;
  }, [entries]);

  // 選択は、存在するページだけに保つ
  useEffect(() => {
    const keys = new Set(items.map((it) => it.key));
    setSelected((p) =>
      p.size && [...p].some((k) => !keys.has(k)) ? new Set([...p].filter((k) => keys.has(k))) : p,
    );
  }, [items]);

  // ── initPaths: マウント時に1回だけ ──────────────────────────────────────
  // biome-ignore lint/correctness/useExhaustiveDependencies: 依存配列は空: マウント時のみ
  useEffect(() => {
    if (initLoaded.current || initPaths.length === 0) return;
    initLoaded.current = true;
    loadPaths(initPaths).finally(() => setInitLoading(false));
  }, []);

  // ── ファイル追加 ─────────────────────────────────────────────────────────
  const loadPaths = useCallback(
    async (paths: string[]) => {
      // 実際に追加できたファイル名（重複・失敗を除く）。最後に音声ガイドで読み上げる。
      const added: string[] = [];
      for (const path of paths) {
        // 既存・このバッチで追加済みのパスはスキップ（同期判定）。
        if (knownPaths.current.has(path)) continue;
        try {
          const filename = path.split(/[/\\]/).pop() ?? path;
          const stat = await invoke<{ size?: number; modified?: number }>("get_file_stat", {
            path,
          }).catch(() => ({ size: 0, modified: 0 }));
          const sourceUri = (await getOriginalUri(path)) ?? undefined;
          // 重複の判定（誤操作の防止）。規則は lib/duplicate.ts を参照。
          const { duplicate, contentHash } = await checkDuplicate(
            {
              path,
              sourceUri,
              filename,
              sizeBytes: stat.size,
              modifiedMs: stat.modified ?? 0,
            },
            knownFiles.current,
            mobilePlatform,
          );
          if (duplicate) {
            announceSuccess("file.duplicate_skipped", { name: formatFilenameForSpeech(filename) });
            continue;
          }
          const info = await getPdfInfo(path, {
            layoutW: convertLayoutW,
            layoutH: convertLayoutH,
            layoutEm: convertLayoutEm,
          });
          const thumbs: (string | undefined)[] = [];
          for (let i = 0; i < Math.min(3, info.page_count); i++) {
            try {
              thumbs[i] = await renderPage(path, i, THUMB_DPI, {
                layoutW: convertLayoutW,
                layoutH: convertLayoutH,
                layoutEm: convertLayoutEm,
              });
              // プレビューと同一DPIなのでキャッシュに登録して流用する
              if (thumbs[i]) thumbCache.current.set(tkey(path, i), thumbs[i] as string);
            } catch {
              thumbs[i] = undefined;
            }
          }
          // 取り込み確定したファイルを即座に既知集合へ（連続追加時の重複防止）。
          knownPaths.current.add(path);
          knownFiles.current.push({
            path,
            sourceUri,
            filename,
            sizeBytes: stat.size,
            modifiedMs: stat.modified ?? 0,
            contentHash,
          });
          added.push(filename);
          setEntries((prev) => {
            // 同じパスの重複追加を防ぐ
            if (prev.some((e) => e.path === path)) return prev;
            return [
              ...prev,
              {
                id: _id++,
                path,
                filename,
                pageCount: info.page_count,
                modifiedMs: stat.modified ?? 0,
                sizeBytes: stat.size,
                sourceUri,
                contentHash,
                thumbs,
                pages: info.pages,
                expanded: false,
              },
            ];
          });
        } catch (e) {
          setError(`${path}: ${e}`);
        }
      }
      // 追加結果を読み上げる。1件はファイル名、複数件は件数＋ファイル名一覧。
      // ハッシュ等の不透明な英数字名は綴り読みに整形してから渡す。
      if (added.length === 1) {
        announceSuccess("voice.file_added", { name: formatFilenameForSpeech(added[0]) });
      } else if (added.length > 1) {
        announceSuccess("voice.files_added", {
          count: String(added.length),
          names: added.map(formatFilenameForSpeech).join(", "),
        });
      }
    },
    [
      setError,
      convertLayoutW,
      convertLayoutH,
      convertLayoutEm,
      announceSuccess,
      tkey,
      mobilePlatform,
    ],
  );

  const pickFiles = useCallback(async () => {
    const paths = await invokeDialog<string[]>("pick_open_files").catch(() => [] as string[]);
    if (paths.length) await loadPaths(paths);
  }, [loadPaths]);
  /*
const handleDrop = useCallback(
  async (e: React.DragEvent) => {
    e.preventDefault();
    setDropOver(false);
    dragCounter.current = 0;

    // e.dataTransfer.files からパスを取り出す
    const ps = Array.from(e.dataTransfer.files)
      .filter((f) => isMupdfExtension(f.name))
      .map((f) => (f as FileWithPath).path ?? "") // Tauri環境ではこれで絶対パスが取れる
      .filter(Boolean);

    if (ps.length) loadPaths(ps);
  },
  [loadPaths]
);*/
  // ── D&D 並べ替え ─────────────────────────────────────────────────────────
  const onDragStart = useCallback((id: number) => {
    setDragId(id);
  }, []);
  /*
  const onDragEnter = useCallback((id: number) => {
    setDragOverId(id);
  }, []);*/

  // 並べ替えロジックを「ライブ」に変更
  const onDragEnter = useCallback(
    (id: number) => {
      setDragOverId(id);

      // 掴んでいる要素と重なった要素が異なる場合、即座に入れ替える
      if (dragId !== null && dragId !== id) {
        setEntries((prev) => {
          const a = [...prev];
          const fi = a.findIndex((e) => e.id === dragId);
          const ti = a.findIndex((e) => e.id === id);
          if (fi < 0 || ti < 0) return prev;
          const [item] = a.splice(fi, 1);
          a.splice(ti, 0, item);
          return a;
        });
      }
    },
    [dragId],
  );

  const onDragEnd = useCallback(() => {
    if (dragId != null && dragOverId != null && dragId !== dragOverId) {
      setEntries((prev) => {
        const a = [...prev];
        const fi = a.findIndex((e) => e.id === dragId);
        const ti = a.findIndex((e) => e.id === dragOverId);
        if (fi < 0 || ti < 0) return prev;
        const [item] = a.splice(fi, 1);
        a.splice(ti, 0, item);
        return a;
      });
    }
    setDragId(null);
    setDragOverId(null);
  }, [dragId, dragOverId]);
  /*
// ファイル追加も Tauri のイベントで待ち受ける
useEffect(() => {
  const unlisten = listen<string[]>("tauri://drag-drop", (event) => {
    if (Array.isArray(event.payload)) {
      const ps = event.payload.filter(p => isMupdfExtension(p.split(/[\/\\]/).pop() ?? p));
      if (ps.length) loadPaths(ps);
    }
  });
  return () => { unlisten.then(f => f()); };
}, [loadPaths]);
*/
  const moveUp = (i: number) =>
    setEntries((p) => {
      if (i === 0) return p;
      const a = [...p];
      [a[i - 1], a[i]] = [a[i], a[i - 1]];
      return a;
    });
  const moveDown = (i: number) =>
    setEntries((p) => {
      if (i >= p.length - 1) return p;
      const a = [...p];
      [a[i], a[i + 1]] = [a[i + 1], a[i]];
      return a;
    });
  const remove = (id: number) => setEntries((p) => p.filter((e) => e.id !== id));
  // ファイル名(数値順またはハッシュ名の文字コード順)または更新日時の昇順/降順に並べ替える。
  const sortEntries = (key: SortKey, direction: SortDirection) => {
    setEntries((p) =>
      sortFileEntries(
        p,
        { name: (e) => e.filename, modified: (e) => e.modifiedMs },
        key,
        direction,
      ),
    );
    announceSuccess(`file.sorted_${key}_${direction}`);
  };

  const entryIds = entries.map((e) => e.id);
  const inc = includedItems(items);
  const totalPages = inc.length;
  const excludedCount = items.length - inc.length;
  // 実行できる条件: 出力にページがあり、2ファイル以上の結合、または1ファイルのページ変更
  const canRun = inc.length > 0 && (entries.length >= 2 || !isPristine(items, entryIds));

  // ── サムネイル（展開パネル・ページ単位表示用）─────────────────────────────
  // ファイル全ページのサムネイルを順に作る。ファイルごとに1回だけ、直列で処理する。
  const ensureThumbs = useCallback(
    (entry: PdfEntry) => {
      if (loadedAll.current.has(entry.id)) return;
      loadedAll.current.add(entry.id);
      thumbQueue.current = thumbQueue.current.then(async () => {
        for (let i = 0; i < entry.pageCount; i++) {
          const key = tkey(entry.path, i);
          if (thumbCache.current.has(key)) continue;
          try {
            const b64 = await renderPage(entry.path, i, THUMB_DPI, {
              layoutW: convertLayoutW,
              layoutH: convertLayoutH,
              layoutEm: convertLayoutEm,
            });
            thumbCache.current.set(key, b64);
            setThumbTick((n) => n + 1);
          } catch {}
        }
      });
    },
    [tkey, convertLayoutW, convertLayoutH, convertLayoutEm],
  );

  useEffect(() => {
    if (viewMode !== "page") return;
    for (const e of entries) ensureThumbs(e);
  }, [viewMode, entries, ensureThumbs]);

  const toggleExpand = (entry: PdfEntry) => {
    const next = !entry.expanded;
    setEntries((p) => p.map((e) => (e.id === entry.id ? { ...e, expanded: next } : e)));
    if (next) ensureThumbs(entry);
  };

  // ── ページの編集（ファイルごとの展開パネル・ページ単位表示で共通）──────────
  const toggleExclude = (key: string) =>
    setItems((p) => p.map((it) => (it.key === key ? { ...it, excluded: !it.excluded } : it)));

  // 1つ前・1つ後ろへ（各ページの ◀ ▶）。scope: ファイルの id=そのファイルのページ内 / null=全体
  const movePage = (key: string, scope: number | null, delta: -1 | 1) => {
    const list = scope === null ? items : items.filter((it) => it.entryId === scope);
    const from = list.findIndex((it) => it.key === key);
    const to = from + delta;
    if (from < 0 || to < 0 || to >= list.length) return;
    announceSuccess("merge.page_moved", { page: String(list[from].orig + 1), pos: String(to + 1) });
    setItems((p) =>
      scope === null
        ? moveItem(p, from, to)
        : remapEntry(p, scope, (sub) => moveItem(sub, from, to)),
    );
  };

  const toggleSelect = (key: string) =>
    setSelected((p) => {
      const n = new Set(p);
      if (!n.delete(key)) n.add(key);
      return n;
    });

  // 選択・移動・除外は、ファイルごとの展開パネル(scope=ファイルの id)と、ページ単位表示
  // (scope=null)で同じ操作にする。ファイルの展開パネルでは、そのファイルのページだけが対象で、
  // 他のファイルのページに入り込まない。
  const scopedSel = (scope: number | null): Set<string> =>
    scope === null
      ? selected
      : new Set(
          items.filter((it) => it.entryId === scope && selected.has(it.key)).map((it) => it.key),
        );

  const applyScoped = (
    scope: number | null,
    fn: (list: PageItem[], sel: Set<string>) => PageItem[],
  ) => {
    const sel = scopedSel(scope);
    if (sel.size === 0) return;
    setItems((p) => (scope === null ? fn(p, sel) : remapEntry(p, scope, (sub) => fn(sub, sel))));
    announceSuccess("merge.sel_moved", { count: String(sel.size) });
  };

  const doMove = (scope: number | null, mode: MoveMode) =>
    applyScoped(scope, (l, sel) => moveSelected(l, sel, mode));
  const doExclude = (scope: number | null) =>
    applyScoped(scope, (l, sel) => toggleExcludeSelected(l, sel));

  const selectAll = (scope: number | null) =>
    setSelected((p) => {
      const n = new Set(p);
      for (const it of items) if (scope === null || it.entryId === scope) n.add(it.key);
      return n;
    });
  const clearSel = (scope: number | null) => {
    setSelected((p) => {
      if (scope === null) return new Set();
      const n = new Set(p);
      for (const it of items) if (it.entryId === scope) n.delete(it.key);
      return n;
    });
    setPickScope(null);
  };
  const togglePick = (scope: number | null) =>
    setPickScope((v) => (v === (scope ?? "all") ? null : (scope ?? "all")));

  // サムネイルのタップ（展開パネル・ページ単位表示で共通）: 通常は選択の切り替え。
  // 「指定のページの後ろへ」の移動先選択中は、そのページの後ろへ選択を移す。
  const onCellThumb = (key: string, scope: number | null) => {
    if (pickScope !== null && pickScope === (scope ?? "all")) {
      const sel = scopedSel(scope);
      if (sel.has(key)) return;
      setItems((p) =>
        scope === null
          ? moveSelectedAfter(p, sel, key)
          : remapEntry(p, scope, (sub) => moveSelectedAfter(sub, sel, key)),
      );
      setPickScope(null);
      announceSuccess("merge.sel_moved", { count: String(sel.size) });
      return;
    }
    toggleSelect(key);
  };

  // ドラッグ（PC のマウス・タッチの長押し）。掴んだページは、重なったページの位置へ即座に入れ替わる。
  // scopeEntryId を指定すると、そのファイル内のページどうしでだけ入れ替える（展開パネル用）。
  const dragFor = (key: string, scopeEntryId: number | null, scrollEl: HTMLElement | null) => ({
    onDragStart: (e: React.DragEvent) => {
      e.stopPropagation();
      e.dataTransfer.effectAllowed = "move";
      e.dataTransfer.setData("mergePage", key);
      setDragKey(key);
    },
    onDragEnter: (e: React.DragEvent) => {
      if (dragKey === null || dragKey === key) return;
      e.stopPropagation();
      setItems((p) => {
        const from = p.findIndex((it) => it.key === dragKey);
        const to = p.findIndex((it) => it.key === key);
        if (from < 0 || to < 0) return p;
        if (scopeEntryId === null) return moveItem(p, from, to);
        if (p[from].entryId !== scopeEntryId || p[to].entryId !== scopeEntryId) return p;
        return remapEntry(p, scopeEntryId, (sub) =>
          moveItem(
            sub,
            sub.findIndex((it) => it.key === dragKey),
            sub.findIndex((it) => it.key === key),
          ),
        );
      });
    },
    onDragOver: (e: React.DragEvent) => {
      if (dragKey === null) return;
      e.preventDefault();
      e.stopPropagation();
      autoScrollOnDrag(e.clientY, scrollEl);
    },
    onDragEnd: () => {
      const it = items.find((x) => x.key === dragKey);
      if (it) {
        const pos =
          scopeEntryId === null
            ? items.indexOf(it)
            : items.filter((x) => x.entryId === scopeEntryId).indexOf(it);
        announceSuccess("merge.page_moved", { page: String(it.orig + 1), pos: String(pos + 1) });
      }
      setDragKey(null);
    },
  });

  // 拡大表示用: ページ一覧（除外ページも含む）と開く位置
  const openZoom = (list: PageItem[], key: string) =>
    setEditZoom({
      list,
      pos: Math.max(
        0,
        list.findIndex((it) => it.key === key),
      ),
    });

  // 並べ替え・除外を反映して結合する。
  // ・1ファイルで除外なし: 並べ替えた結果をそのまま出力（しおり等を保てる）
  // ・それ以外: 取り込むページと順序を core の merge に渡す（ファイルをまたいだ並びも可）
  const runMerge = useCallback(
    async (output: string): Promise<MergeResponse> => {
      const lay = [convertLayoutW, convertLayoutH, convertLayoutEm] as const;
      const keep = includedItems(items);
      if (entries.length === 1 && keep.length === items.length) {
        return reorderPdf(
          entries[0].path,
          output,
          keep.map((it) => it.orig + 1),
          ...lay,
        );
      }
      const idxOf = new Map(entries.map((e, i) => [e.id, i]));
      const pages = isPristine(
        items,
        entries.map((e) => e.id),
      )
        ? undefined
        : keep.map((it) => ({ input: idxOf.get(it.entryId) ?? 0, page: it.orig + 1 }));
      const psize = resolvePageSizePt(pageSizeId, pageOrientation);
      return mergePdf(
        entries.map((e) => e.path),
        output,
        ...lay,
        psize?.w,
        psize?.h,
        pageOrientation === "auto" && pageSizeId !== "image",
        pages,
      );
    },
    [entries, items, convertLayoutW, convertLayoutH, convertLayoutEm, pageSizeId, pageOrientation],
  );

  // ── プレビュー ────────────────────────────────────────────────────────────
  const handlePreview = useCallback(async () => {
    if (!canRun) return;
    setZoomIdx(null);
    setPhase("preview");
    await new Promise((resolve) => requestAnimationFrame(resolve));
    await new Promise((resolve) => setTimeout(resolve, 0));
    const all: string[] = [];
    for (const it of includedItems(items)) {
      const e = entries.find((x) => x.id === it.entryId);
      if (!e) {
        all.push("");
        continue;
      }
      const key = tkey(e.path, it.orig);
      const cached = thumbCache.current.get(key);
      if (cached !== undefined) {
        // キャッシュ命中（編集画面のサムネ含む）→ 再レンダリングしない
        all.push(cached);
        continue;
      }
      try {
        const b64 = await renderPage(e.path, it.orig, PREV_DPI, {
          layoutW: convertLayoutW,
          layoutH: convertLayoutH,
          layoutEm: convertLayoutEm,
        });
        thumbCache.current.set(key, b64);
        all.push(b64);
      } catch {
        all.push("");
      }
    }
    setPreviewThumbs(all);
    announceSuccess("voice.preview_shown");
  }, [
    entries,
    items,
    convertLayoutW,
    convertLayoutH,
    convertLayoutEm,
    announceSuccess,
    tkey,
    canRun,
  ]);

  // ── 保存 ─────────────────────────────────────────────────────────────────
  const [tmpMergedPath, setTmpMergedPath] = useState("");

  // そのまま保存: 最終パスに直接結合
  const handleSaveDirect = useCallback(async () => {
    const sp = await pickSave(
      entries.length
        ? buildName(entries[0].path, [entries.length === 1 ? "reordered" : "merged"])
        : "merged.pdf",
    );
    if (!sp) return;
    setSavePath(sp);
    setPhase("processing");
    await new Promise((resolve) => requestAnimationFrame(resolve));
    await new Promise((resolve) => setTimeout(resolve, 0));
    try {
      const res = await runMerge(sp);
      await commitSave(sp);
      setResult(res);
      if (entries.length === 1) {
        announceSuccess("done.reorder", { count: String(res.page_count) });
      } else {
        announceSuccess("done.merge", { count: String(entries.length) });
      }
      setPhase("result");
    } catch (e) {
      announceError(String(e));
      setErrMsg(String(e));
      setPhase("error");
      setError(String(e));
    }
  }, [entries, pickSave, commitSave, setError, announceSuccess, announceError, runMerge]);

  // 圧縮して保存: まず tmp に結合し、CompressPage へ
  const handleSaveWithCompress = useCallback(async () => {
    setPhase("processing");
    await new Promise((resolve) => requestAnimationFrame(resolve));
    await new Promise((resolve) => setTimeout(resolve, 0));
    try {
      const tmp = await getUniqueTempPath("kozou_merge_tmp", "pdf");
      const res = await runMerge(tmp);
      setResult(res);
      //setMergedInfo({ page_count: res.page_count, pages: Array.from({length:res.page_count},()=>({w:595,h:842,rotate:0,x:0,y:0})) });
      // 修正後（全フィールド追加）
      setMergedInfo({
        page_count: res.page_count,
        pdf_version: "1.4", // 仮値（マージ後のバージョンとして適当なものを）
        encrypted: false,
        linearized: false,
        metadata: {},
        pages: Array.from({ length: res.page_count }, () => ({
          w: 595,
          h: 842,
          rotate: 0,
          x: 0,
          y: 0,
          // PageBounds に他に必須フィールドがあれば追加
        })),
      });
      setTmpMergedPath(tmp);
      setPhase("compress");
    } catch (e) {
      announceError(String(e));
      setErrMsg(String(e));
      setPhase("error");
      setError(String(e));
    }
  }, [setError, announceError, runMerge]);

  // 後方互換: handleSave
  const handleSave = useCallback(
    (withCompress = false) => {
      if (withCompress) return handleSaveWithCompress();
      return handleSaveDirect();
    },
    [handleSaveDirect, handleSaveWithCompress],
  );

  if (initLoading) return <Spinner label={t("merge.loading")} />;
  if (phase === "processing") return <Spinner label={t("merge.processing")} />;
  if (phase === "error")
    return (
      <ErrorView
        msg={errMsg}
        onBack={() => {
          setPhase("edit");
          setErrMsg("");
        }}
      />
    );

  // 続けて圧縮 (tmpMergedPath → 圧縮 → 最終保存)
  if (phase === "compress" && tmpMergedPath && mergedInfo)
    return (
      <CompressPage
        filePath={tmpMergedPath}
        pdfInfo={mergedInfo}
        sourceFile={tmpMergedPath}
        outputBaseName={
          entries.length
            ? stem(entries[0].path) + opSuffix(entries.length === 1 ? "reordered" : "merged")
            : "merged"
        }
        onBack={() => setPhase("preview")}
      />
    );

  // ── 結果 ─────────────────────────────────────────────────────────────────
  if (phase === "result" && result) {
    const mb = (result.output_bytes / 1048576).toFixed(2);
    return (
      <div style={s.root}>
        <PageHeader>
          <BtnBack
            onClick={() => {
              discardSave(savePath);
              setPhase("edit");
              setResult(null);
            }}
          />
          <span style={s.title}>
            {t(entries.length === 1 ? "merge.reorder_done_title" : "merge.done_title")}
          </span>
        </PageHeader>
        <div style={s.resultBody}>
          <div style={s.resultIcon}>✓</div>
          <div style={s.resultStat}>
            {t("common.pages", { count: String(result.page_count) })} / {mb} MB
          </div>
          <div style={s.resultSub}>{savePath.split(/[/\\]/).pop()}</div>
          <div style={s.resultDetail}>
            {entries.length === 1
              ? t("merge.reorder_done_detail", {
                  count: String(items.filter((it, i) => it.excluded || it.orig !== i).length),
                })
              : t("merge.done_detail", { count: String(entries.length) })}
          </div>
          <button
            type="button"
            style={s.btnMeta}
            onClick={() => setMetaEditOpen(true)}
            aria-label={t("meta_edit.title")}
          >
            ✏️ {t("meta_edit.title")}
          </button>
        </div>
        {metaEditOpen && savePath && (
          <MetadataEditModal
            filePath={savePath}
            onClose={() => setMetaEditOpen(false)}
            onSaved={() => {
              commitSave(savePath);
            }}
            isOutputFile
          />
        )}
      </div>
    );
  }

  // ── プレビュー確認（全ページを1ペインに統合） ──────────────────────────
  if (phase === "preview") {
    // 全サムネイルをフラットに表示（区切り線でファイル境界を示す）
    // 連続する同じファイルのページを1つのまとまりにする（ファイルをまたいで並べた場合は、
    // 同じファイルでも別のまとまりになる）
    const segments: {
      entryIdx: number;
      entry: PdfEntry;
      pages: { b64: string; globalNum: number; localNum: number }[];
    }[] = [];
    // 拡大表示で前後に移動できるよう、結合後の通しページ順に並べた一覧
    const zoomPages: ZoomPage[] = [];
    inc.forEach((it, k) => {
      const entryIdx = entries.findIndex((e) => e.id === it.entryId);
      const entry = entries[entryIdx];
      if (!entry) return;
      let seg = segments[segments.length - 1];
      if (!seg || seg.entry.id !== entry.id) {
        seg = { entryIdx, entry, pages: [] };
        segments.push(seg);
      }
      seg.pages.push({ b64: previewThumbs[k] ?? "", globalNum: k + 1, localNum: it.orig + 1 });
      zoomPages.push({
        path: entry.path,
        page: it.orig,
        caption: `${entryIdx + 1}. ${entry.filename} · ${t("merge.local_page", { n: String(it.orig + 1) })}`,
      });
    });
    return (
      <div style={s.root}>
        <PageHeader>
          <BtnBack
            onClick={(e) => {
              setPhase("edit");
              (e.currentTarget as HTMLButtonElement).blur();
            }}
          />
          <span style={s.title}>{t("merge.preview_title")}</span>
          <span style={s.sub}>{t("merge.preview_sub", { pages: String(totalPages) })}</span>
          <div style={{ flex: 1 }} />
          {/* 狭幅ではヘッダーの複製ボタンは出さず、下の previewFooter だけに委ねる
              (52px 固定高のヘッダーにタイトル・サブ・ボタン2つを詰めると狭幅で潰れるため)。 */}
          {!isNarrow && (
            <>
              <BtnPrimary onClick={() => handleSave(true)} ariaLabel={t("aria.compress_save_btn")}>
                {t("merge.save_compress")}
              </BtnPrimary>
              <BtnPrimary onClick={() => handleSave(false)} ariaLabel={t("aria.save_btn")}>
                {t("merge.save")}
              </BtnPrimary>
            </>
          )}
        </PageHeader>

        {/* 統合プレビュー: 大枠で「1つのPDF」を強調 */}
        <div style={s.previewBody}>
          {/* 結合後の全体を囲む大枠 */}
          <div
            style={{
              margin: "0 12px 8px",
              border: `2px solid var(--c-accent)`,
              borderRadius: 12,
              padding: "6px 10px 10px",
              background: "var(--c-accentBg)",
            }}
          >
            {/* 大枠ラベル */}
            <div
              style={{
                fontSize: FS.small,
                color: "var(--c-accent)",
                fontWeight: 700,
                letterSpacing: "0.08em",
                marginBottom: 6,
                display: "flex",
                alignItems: "center",
                gap: 6,
              }}
            >
              <span>{t("merge.result_label", { pages: String(totalPages) })}</span>
            </div>
            {/* ファイルごとのブロック */}
            {segments.map((seg, si) => (
              <div
                key={seg.pages[0]?.globalNum ?? si}
                style={{ marginBottom: si < segments.length - 1 ? 10 : 0 }}
              >
                {/* ファイル区切り帯 */}
                <div style={s.segDivider}>
                  <div style={s.segLine} />
                  <span style={s.segLabel}>
                    {seg.entryIdx + 1}. {seg.entry.filename}
                    <span style={s.segPageCount}>
                      {" "}
                      ({t("common.pages", { count: String(seg.pages.length) })})
                    </span>
                  </span>
                  <div style={s.segLine} />
                </div>
                {/* サムネイル行 */}
                <div style={s.previewThumbs}>
                  {seg.pages.map((p) => {
                    const pb = seg.entry.pages?.[p.localNum - 1];
                    const srcAspect = pb ? pb.w / pb.h : undefined;
                    // 結合後のページ枠アスペクト比。pageSizeId が固定サイズなら
                    // そのターゲットサイズ(向き auto は元ページの縦横で判定)の枠を使い、
                    // 元ページを contain でフィットさせて実際の余白を見せる。
                    // "image" は元サイズ維持なので従来どおり元ページ比。
                    let frameAspect = srcAspect;
                    let pageColor: string | undefined;
                    if (pb && pageSizeId !== "image") {
                      const pt = resolvePageSizePt(pageSizeId, pageOrientation, srcAspect);
                      if (pt) {
                        frameAspect = pt.w / pt.h;
                        pageColor = "#ffffff"; // 余白を実際のページ色(白)で表示
                      }
                    }
                    return (
                      <div key={p.globalNum} style={s.prevThumbWrap}>
                        <ThumbCard
                          b64={p.b64 || undefined}
                          pageNum={p.globalNum}
                          width={110}
                          aspectRatio={frameAspect}
                          pageColor={pageColor}
                          onClick={() => setZoomIdx(p.globalNum - 1)}
                          ariaLabel={t("merge.zoom_aria", { n: String(p.globalNum) })}
                        />
                        <span style={s.prevLocalNum}>
                          {t("merge.local_page", { n: String(p.localNum) })}
                        </span>
                      </div>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
        </div>

        <div style={s.previewFooter}>
          <BtnBack
            onClick={(e) => {
              setPhase("edit");
              (e.currentTarget as HTMLButtonElement).blur();
            }}
          />
          <div style={{ display: "flex", gap: 8 }}>
            <BtnPrimary onClick={() => handleSave(true)} ariaLabel={t("aria.compress_save_btn")}>
              {t("merge.save_compress")}
            </BtnPrimary>
            <BtnPrimary onClick={() => handleSave(false)} ariaLabel={t("aria.save_btn")}>
              {t("merge.save")}
            </BtnPrimary>
          </div>
        </div>
        {zoomIdx !== null && (
          <PageZoomModal
            pages={zoomPages}
            index={Math.min(zoomIdx, zoomPages.length - 1)}
            onIndexChange={setZoomIdx}
            onClose={() => setZoomIdx(null)}
            layout={{ layoutW: convertLayoutW, layoutH: convertLayoutH, layoutEm: convertLayoutEm }}
          />
        )}
      </div>
    );
  }

  // 狭幅ではサムネイルを1枚だけに絞って縮小し、ファイル名の表示幅を確保する。
  // 実行ボタン列は横並びだと3つで幅を取りすぎるため縦積みにする。
  const thumbCount = isNarrow ? 1 : 3;
  const thumbWidth = isNarrow ? 44 : 68;
  const execBtnsStyle: React.CSSProperties = isNarrow ? s.execBtns : s.execBtns;
  const summaryRowStyle: React.CSSProperties = isNarrow
    ? { ...s.summaryRow, flexWrap: "wrap" }
    : s.summaryRow;

  // ── 編集画面 ─────────────────────────────────────────────────────────────
  // 追加・並べ替え・クリア。一覧の上(標準)か下。ホーム画面とは別に覚える。
  // ファイル行に出す、並べ替え・除外の件数
  const statText = (entryId: number) => {
    const sub = items.filter((it) => it.entryId === entryId);
    const moved = sub.filter((it, k) => it.orig !== k && !it.excluded).length;
    const excl = sub.filter((it) => it.excluded).length;
    let out = "";
    if (moved > 0) out += `  ${t("merge.moved_count", { count: String(moved) })}`;
    if (excl > 0) out += `  ${t("merge.excluded_count", { count: String(excl) })}`;
    return out;
  };

  // ファイル単位 / ページ単位の切り替え。
  // 保存・プレビューは、いま表示しているタブの状態で行われるようにする:
  //  ・ページ単位 → ファイル単位: ファイルをまたいで混ぜた並びは、ファイル単位では表せないので、
  //    ファイルごとにまとめ直す（表示と保存される内容を一致させるため）。
  //  ・ファイル単位 → ページ単位: まとめ直した後に何も変更していなければ、直前のページ単位の並びを
  //    復元する（タブを切り替えて見ただけで、混ぜた並びが失われないように）。
  const switchView = (m: "file" | "page") => {
    if (m === viewMode) return;
    setPickScope(null);
    if (m === "file") {
      if (!isGrouped(items, entryIds)) {
        const grouped = regroup(items, entryIds);
        pageSnapshot.current = { grouped, original: items };
        setItems(grouped);
        setRegrouped(true);
        announceSuccess("merge.regrouped_notice");
      }
    } else {
      const snap = pageSnapshot.current;
      if (snap && sameItems(snap.grouped, items)) setItems(snap.original);
      pageSnapshot.current = null;
      setRegrouped(false);
    }
    setViewMode(m);
  };

  // ファイル単位 / ページ単位の切り替え（表示）
  const viewSwitch = (
    <div style={s.viewSwitch}>
      <fieldset aria-label={t("merge.view_label")} style={s.viewGroup}>
        {(["file", "page"] as const).map((m) => (
          <button
            key={m}
            type="button"
            aria-pressed={viewMode === m}
            style={{ ...s.viewBtn, ...(viewMode === m ? s.viewBtnOn : {}) }}
            onClick={() => switchView(m)}
          >
            {t(m === "file" ? "merge.view_file" : "merge.view_page")}
          </button>
        ))}
      </fieldset>
      {excludedCount > 0 && (
        <span style={s.viewNote}>
          {t("merge.excluded_count", { count: String(excludedCount) })}
        </span>
      )}
      {viewMode === "file" && regrouped && (
        <span style={s.viewNote}>{t("merge.regrouped_notice")}</span>
      )}
    </div>
  );

  // ページ単位表示: 全ファイルのページを1つの並びで表示。タップで選択し、下の操作バーで移動・除外する。
  // ドラッグ（PC のマウス・タッチの長押し）でも動かせる。端に近づくと自動でスクロールする。
  const includedPos = new Map<string, number>();
  for (const it of items) if (!it.excluded) includedPos.set(it.key, includedPos.size + 1);
  const pageView = (
    <div style={s.pageViewWrap}>
      <div style={s.pagePanelBar}>
        <button
          type="button"
          aria-label={t("merge.reset_aria")}
          title={t("merge.reset_aria")}
          style={{ ...s.btnSm, ...(isPristine(items, entryIds) ? s.btnDis : {}) }}
          disabled={isPristine(items, entryIds)}
          onClick={() => {
            setItems(entries.flatMap((e) => itemsForEntry(e.id, e.pageCount)));
            announceSuccess("merge.reset_done");
          }}
        >
          {t("merge.reset_btn")}
        </button>
        <button
          type="button"
          aria-label={t("merge.reverse_aria")}
          title={t("merge.reverse_aria")}
          style={{ ...s.btnSm, ...(items.length < 2 ? s.btnDis : {}) }}
          disabled={items.length < 2}
          onClick={() => {
            setItems((p) => [...p].reverse());
            announceSuccess("merge.reverse_done");
          }}
        >
          {t("merge.reverse_btn")}
        </button>
        <HintPopup text={t("merge.page_view_hint")} />
      </div>
      <div ref={pageScrollRef} style={s.pageViewScroll}>
        <div style={s.pageGrid}>
          {items.map((it, idx) => {
            const entryIdx = entries.findIndex((e) => e.id === it.entryId);
            const entry = entries[entryIdx];
            if (!entry) return null;
            const pb = entry.pages?.[it.orig];
            const pos = includedPos.get(it.key);
            const n = String(pos ?? "–");
            return (
              <MergePageCell
                key={it.key}
                b64={thumbCache.current.get(tkey(entry.path, it.orig))}
                width={isNarrow ? 56 : 72}
                aspect={pb ? pb.w / pb.h : undefined}
                label={n}
                sublabel={`${entryIdx + 1}·p${it.orig + 1}`}
                chipColor={fileColor(entryIdx)}
                selected={selected.has(it.key)}
                excluded={it.excluded}
                dragging={dragKey === it.key}
                drag={dragFor(it.key, null, pageScrollRef.current)}
                onThumb={() => onCellThumb(it.key, null)}
                thumbAria={t("merge.select_aria", { n })}
                onZoom={() => openZoom(items, it.key)}
                zoomAria={t("merge.zoom_aria", { n })}
                onToggleExclude={() => toggleExclude(it.key)}
                excludeAria={t(it.excluded ? "merge.include_aria" : "merge.exclude_aria", { n })}
                move={{
                  onPrev: () => movePage(it.key, null, -1),
                  onNext: () => movePage(it.key, null, 1),
                  prevDisabled: idx === 0,
                  nextDisabled: idx === items.length - 1,
                  prevAria: t("merge.move_prev", { n }),
                  nextAria: t("merge.move_next", { n }),
                }}
              />
            );
          })}
        </div>
      </div>
      {/* 操作バー: スクロール領域の外に置き、縦積みで長く続いても常に見える */}
      <PageSelectionBar
        count={selected.size}
        picking={pickScope === "all"}
        onMove={(mode) => doMove(null, mode)}
        onPick={() => togglePick(null)}
        onExclude={() => doExclude(null)}
        onSelectAll={() => selectAll(null)}
        onClear={() => clearSel(null)}
      />
    </div>
  );

  const listToolbar = (
    <div style={toolbarPos === "top" ? s.listToolbarTop : s.listToolbarBottom}>
      <button type="button" style={s.btnAdd} onClick={pickFiles}>
        {t("merge.add_btn")}
      </button>
      <FileSortSelect
        onSort={sortEntries}
        disabled={entries.length < 2}
        compact={isNarrow}
        style={{ padding: "6px 10px", fontSize: FS.body, borderRadius: 7 }}
      />
      <div style={{ flex: 1 }} />
      <button
        type="button"
        style={s.btnClear}
        onClick={(e) => {
          setEntries([]);
          (e.currentTarget as HTMLButtonElement).blur();
        }}
        aria-label={t("file.clear_aria")}
        title={t("file.clear_aria")}
      >
        {t("file.clear")}
      </button>
      <button
        type="button"
        style={s.btnSm}
        onClick={() => {
          const next = toolbarPos === "top" ? "bottom" : "top";
          setMergeListToolbarPosition(next);
          announceSuccess(next === "top" ? "file.toolbar_moved_top" : "file.toolbar_moved_bottom");
        }}
        aria-label={t(toolbarPos === "top" ? "file.toolbar_to_bottom" : "file.toolbar_to_top")}
        title={t(toolbarPos === "top" ? "file.toolbar_to_bottom" : "file.toolbar_to_top")}
      >
        {toolbarPos === "top" ? "↓" : "↑"}
      </button>
    </div>
  );

  return (
    <div style={s.root}>
      <PageHeader>
        <span style={s.title}>{t("merge.edit_title")}</span>
        {entries.length > 0 && (
          <span style={s.sub}>
            {t("merge.file_count", { count: String(entries.length), pages: String(totalPages) })}
          </span>
        )}
      </PageHeader>

      <div style={s.body}>
        {entries.length === 0 ? (
          // biome-ignore lint/a11y/noStaticElementInteractions: ドラッグ&ドロップの受け皿。クリック操作は内部の「ファイルを選択」ボタンが担うため、この要素自体にキーボード操作を持たせる必要はない。
          <div
            style={{ ...s.dropZone, ...(dropOver ? s.dropZoneOn : {}) }}
            onDragOver={(e) => e.preventDefault()}
            onDragEnter={(e) => {
              e.preventDefault();
              dragCounter.current++;
              setDropOver(true);
            }}
            onDragLeave={() => {
              if (--dragCounter.current <= 0) {
                setDropOver(false);
                dragCounter.current = 0;
              }
            }}
            onDrop={(e) => {
              e.preventDefault();
              setDropOver(false);
              dragCounter.current = 0;
              const ps = Array.from(e.dataTransfer.files)
                .filter((f) => isMupdfExtension(f.name))
                .map((f) => (f as FileWithPath).path ?? "")
                .filter(Boolean);
              if (ps.length) loadPaths(ps);
            }}
          >
            <span style={s.dropIcon}>⊕</span>
            <span style={s.dropTitle}>{t("merge.drop_title")}</span>
            <span style={s.dropSub}>{t("merge.drop_sub")}</span>
            <button type="button" style={s.btnAddBig} onClick={pickFiles}>
              {t("merge.select_placeholder")}
            </button>
          </div>
        ) : (
          <div style={s.listArea}>
            {viewSwitch}
            {toolbarPos === "top" && listToolbar}

            {viewMode === "page" ? (
              pageView
            ) : (
              <>
                {/* biome-ignore lint/a11y/noStaticElementInteractions: ファイルのドラッグ＆ドロップ受け入れ領域。キーボード操作は「ファイルを追加」ボタンが担う。 */}
                <div
                  ref={listRef}
                  style={{ ...s.list, ...(dropOver ? s.listDrop : {}) }}
                  onDragOver={(e) => {
                    autoScrollOnDrag(e.clientY, listRef.current);
                    if (!Array.from(e.dataTransfer.types).includes("Files")) return;
                    e.preventDefault();
                    e.stopPropagation();
                    e.dataTransfer.dropEffect = "copy";
                  }}
                  onDragEnter={(e) => {
                    if (!Array.from(e.dataTransfer.types).includes("Files")) return;
                    e.preventDefault();
                    dragCounter.current++;
                    setDropOver(true);
                  }}
                  onDragLeave={(e) => {
                    if (!Array.from(e.dataTransfer.types).includes("Files")) return;
                    if (--dragCounter.current <= 0) {
                      setDropOver(false);
                      dragCounter.current = 0;
                    }
                  }}
                  onDrop={(e) => {
                    if (!Array.from(e.dataTransfer.types).includes("Files")) return;
                    e.preventDefault();
                    e.stopPropagation();
                    setDropOver(false);
                    dragCounter.current = 0;
                    const ps = Array.from(e.dataTransfer.files)
                      .filter((f) => isMupdfExtension(f.name))
                      .map((f) => (f as FileWithPath).path || f.webkitRelativePath || "")
                      .filter((p) => p !== "");
                    if (ps.length) loadPaths(ps);
                  }}
                >
                  {entries.map((entry, i) => (
                    <div key={entry.id} style={s.entryWrap}>
                      {/* biome-ignore lint/a11y/noStaticElementInteractions: マウスドラッグによる並べ替え用ハンドル。項目の削除・選択等の操作は内部のボタン等が担う。 */}
                      <div
                        draggable
                        onDragStart={(e) => {
                          e.stopPropagation();
                          e.dataTransfer.effectAllowed = "move";
                          e.dataTransfer.setData("mergeId", String(entry.id));
                          onDragStart(entry.id);
                        }}
                        onDragEnter={(e) => {
                          if (Array.from(e.dataTransfer.types).includes("Files")) return;
                          onDragEnter(entry.id);
                        }}
                        onDragEnd={onDragEnd}
                        onDragOver={(e) => {
                          autoScrollOnDrag(e.clientY, listRef.current);
                          // 外部ファイルのドロップは親の一覧で受け取る。
                          if (Array.from(e.dataTransfer.types).includes("Files")) return;
                          e.preventDefault();
                          e.stopPropagation(); // App.tsx のリスナーまでイベントを届けない
                        }}
                        style={{
                          ...s.listItem,
                          ...(dragId === entry.id ? s.itemDragging : {}),
                          ...(dragOverId === entry.id && dragId !== entry.id ? s.itemTarget : {}),
                        }}
                      >
                        {/* 左端 1列目: 番号 と ページ展開（アイコン） */}
                        <div style={s.seqCol}>
                          <span style={s.itemSeq}>{i + 1}</span>
                          <button
                            type="button"
                            style={{ ...s.expandBtn, ...(entry.expanded ? s.expandBtnOn : {}) }}
                            onClick={() => toggleExpand(entry)}
                            aria-expanded={entry.expanded}
                            aria-label={t(
                              entry.expanded ? "merge.collapse_aria" : "merge.expand_aria",
                              { name: entry.filename },
                            )}
                            title={t(entry.expanded ? "merge.collapse_aria" : "merge.expand_aria", {
                              name: entry.filename,
                            })}
                          >
                            <PagesIcon open={entry.expanded} />
                          </button>
                        </div>
                        {/* 2列目: 取っ手と上下矢印（3段）。並び順に関する操作をここに集める */}
                        <div style={s.reorderCol}>
                          <button
                            type="button"
                            style={s.moveBtn}
                            onClick={() => moveUp(i)}
                            disabled={i === 0}
                            title={t("common.up")}
                            aria-label={t("common.up")}
                          >
                            ↑
                          </button>
                          <span style={s.handle} aria-hidden="true">
                            ⣿
                          </span>
                          <button
                            type="button"
                            style={s.moveBtn}
                            onClick={() => moveDown(i)}
                            disabled={i === entries.length - 1}
                            title={t("common.down")}
                            aria-label={t("common.down")}
                          >
                            ↓
                          </button>
                        </div>
                        {/* 先頭の数ページを、現在の並び順・除外を反映して表示する。
                            クリックで拡大表示（そのファイルの全ページを前後に移動して見られる。
                            4ページ目以降は「+N」から開く）。 */}
                        {(() => {
                          const shown = items.filter(
                            (it) => it.entryId === entry.id && !it.excluded,
                          );
                          const first = shown.slice(0, thumbCount);
                          return (
                            <div style={s.itemThumbs}>
                              {first.map((it, ti) => {
                                const pb = entry.pages?.[it.orig];
                                return (
                                  <ThumbCard
                                    key={it.key}
                                    b64={
                                      entry.thumbs[it.orig] ??
                                      thumbCache.current.get(tkey(entry.path, it.orig))
                                    }
                                    pageNum={ti + 1}
                                    width={thumbWidth}
                                    aspectRatio={pb ? pb.w / pb.h : undefined}
                                    onClick={() => openZoom(shown, it.key)}
                                    ariaLabel={t("merge.zoom_aria", { n: String(ti + 1) })}
                                  />
                                );
                              })}
                              {shown.length > thumbCount && (
                                <button
                                  type="button"
                                  style={{
                                    ...s.thumbMore,
                                    width: thumbWidth,
                                    height: Math.round(thumbWidth * Math.SQRT2),
                                    border: "none",
                                    cursor: "pointer",
                                    fontFamily: F,
                                  }}
                                  onClick={() => openZoom(shown, shown[thumbCount].key)}
                                  aria-label={t("merge.zoom_more_aria", {
                                    n: String(thumbCount + 1),
                                  })}
                                  title={t("merge.zoom_more_aria", { n: String(thumbCount + 1) })}
                                >
                                  +{shown.length - thumbCount}
                                </button>
                              )}
                            </div>
                          );
                        })()}
                        <div style={s.itemInfo}>
                          <TapRevealText
                            // フルパスは表示しない方針（Android対策）。fullTextも
                            // ファイル名のみとする
                            text={entry.filename}
                            fullText={entry.filename}
                            mobilePlatform={mobilePlatform}
                            style={s.itemName}
                          />
                          <span style={s.itemPages}>
                            {t("common.pages", { count: String(entry.pageCount) })}
                            {statText(entry.id)}
                            {formatModified(entry.modifiedMs)
                              ? `  ${formatModified(entry.modifiedMs)}`
                              : ""}
                          </span>
                        </div>
                        <button
                          type="button"
                          style={s.delBtn}
                          onClick={() => remove(entry.id)}
                          title={t("merge.delete_btn")}
                        >
                          ✕
                        </button>
                      </div>
                      {entry.expanded && (
                        <div style={s.pagePanel}>
                          {(() => {
                            const sub = items.filter((it) => it.entryId === entry.id);
                            const pristine = sub.every((it, k) => it.orig === k && !it.excluded);
                            return (
                              <>
                                <div style={s.pagePanelBar}>
                                  <button
                                    type="button"
                                    aria-label={t("merge.reset_aria")}
                                    title={t("merge.reset_aria")}
                                    style={{ ...s.btnSm, ...(pristine ? s.btnDis : {}) }}
                                    disabled={pristine}
                                    onClick={() => {
                                      setItems((p) =>
                                        remapEntry(p, entry.id, (x) =>
                                          [...x]
                                            .sort((a, b) => a.orig - b.orig)
                                            .map((it) => ({ ...it, excluded: false })),
                                        ),
                                      );
                                      announceSuccess("merge.reset_done");
                                    }}
                                  >
                                    {t("merge.reset_btn")}
                                  </button>
                                  <button
                                    type="button"
                                    aria-label={t("merge.reverse_aria")}
                                    title={t("merge.reverse_aria")}
                                    style={{ ...s.btnSm, ...(sub.length < 2 ? s.btnDis : {}) }}
                                    disabled={sub.length < 2}
                                    onClick={() => {
                                      setItems((p) =>
                                        remapEntry(p, entry.id, (x) => [...x].reverse()),
                                      );
                                      announceSuccess("merge.reverse_done");
                                    }}
                                  >
                                    {t("merge.reverse_btn")}
                                  </button>
                                  <HintPopup text={t("merge.pages_hint")} />
                                </div>
                                {/* 横スクロールにせず、幅に収まらない分は折り返して縦に積む（狭幅でも同じ） */}
                                <div style={s.pageGrid}>
                                  {sub.map((it, pos) => {
                                    const pb = entry.pages?.[it.orig];
                                    const n = String(pos + 1);
                                    return (
                                      <MergePageCell
                                        key={it.key}
                                        b64={thumbCache.current.get(tkey(entry.path, it.orig))}
                                        width={isNarrow ? 56 : 72}
                                        aspect={pb ? pb.w / pb.h : undefined}
                                        label={it.excluded ? "–" : n}
                                        sublabel={
                                          it.orig !== pos
                                            ? t("merge.from_page", { n: String(it.orig + 1) })
                                            : ""
                                        }
                                        selected={selected.has(it.key)}
                                        excluded={it.excluded}
                                        dragging={dragKey === it.key}
                                        drag={dragFor(it.key, entry.id, listRef.current)}
                                        onThumb={() => onCellThumb(it.key, entry.id)}
                                        thumbAria={t("merge.select_aria", { n })}
                                        onZoom={() => openZoom(sub, it.key)}
                                        zoomAria={t("merge.zoom_aria", { n })}
                                        onToggleExclude={() => toggleExclude(it.key)}
                                        excludeAria={t(
                                          it.excluded ? "merge.include_aria" : "merge.exclude_aria",
                                          { n },
                                        )}
                                        move={{
                                          onPrev: () => movePage(it.key, entry.id, -1),
                                          onNext: () => movePage(it.key, entry.id, 1),
                                          prevDisabled: pos === 0,
                                          nextDisabled: pos === sub.length - 1,
                                          prevAria: t("merge.move_prev", { n }),
                                          nextAria: t("merge.move_next", { n }),
                                        }}
                                      />
                                    );
                                  })}
                                </div>
                                <PageSelectionBar
                                  sticky
                                  count={scopedSel(entry.id).size}
                                  picking={pickScope === entry.id}
                                  onMove={(mode) => doMove(entry.id, mode)}
                                  onPick={() => togglePick(entry.id)}
                                  onExclude={() => doExclude(entry.id)}
                                  onSelectAll={() => selectAll(entry.id)}
                                  onClear={() => clearSel(entry.id)}
                                />
                              </>
                            );
                          })()}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              </>
            )}
            {toolbarPos === "bottom" && listToolbar}

            <div style={s.execArea}>
              {entries.some((e) => hasImage([e.filename])) && (
                <div style={{ marginBottom: 10 }}>
                  <PageSizeSelector compact />
                </div>
              )}
              <div style={summaryRowStyle}>
                <span style={s.sumFile}>
                  {t("common.files", { count: String(entries.length) })}
                </span>
                <span style={s.sumDot}>·</span>
                <span style={s.sumPages}>
                  {t("merge.total_pages", { pages: String(totalPages) })}
                </span>
                <span style={s.sumArrow}>→</span>
                <span style={s.sumOut}>{t("common.file_single")}</span>
              </div>
              <div style={execBtnsStyle}>
                <button
                  type="button"
                  style={{ ...s.btnPreview, ...(!canRun ? s.btnDis : {}) }}
                  onClick={handlePreview}
                  disabled={!canRun}
                  aria-label={t("merge.preview_aria")}
                  title={t("merge.preview_aria")}
                >
                  {t("merge.preview_btn")}
                </button>
                <BtnPrimary
                  onClick={() => handleSave(true)}
                  disabled={!canRun}
                  ariaLabel={t("merge.execute_compress_aria")}
                >
                  {t("merge.execute_compress_btn")}
                </BtnPrimary>
                <BtnPrimary
                  onClick={() => handleSave(false)}
                  disabled={!canRun}
                  ariaLabel={t("merge.execute_aria")}
                >
                  {t("merge.execute_btn")}
                </BtnPrimary>
              </div>
              {!canRun && <span style={s.execHint}>{t("merge.need_min")}</span>}
            </div>
          </div>
        )}
      </div>
      <LiveRegion message={statusMsg} />
      <div style={s.footer} />
      {editZoom &&
        (() => {
          const pages: ZoomPage[] = editZoom.list.flatMap((it, pos) => {
            const e = entries.find((x) => x.id === it.entryId);
            if (!e) return [];
            return [
              {
                path: e.path,
                page: it.orig,
                caption: `${e.filename} · ${t("merge.zoom_caption_single", {
                  pos: String(pos + 1),
                  orig: String(it.orig + 1),
                })}`,
              },
            ];
          });
          if (pages.length === 0) return null;
          return (
            <PageZoomModal
              pages={pages}
              index={Math.min(editZoom.pos, pages.length - 1)}
              onIndexChange={(pos) => setEditZoom({ list: editZoom.list, pos })}
              onClose={() => setEditZoom(null)}
              layout={{
                layoutW: convertLayoutW,
                layoutH: convertLayoutH,
                layoutEm: convertLayoutEm,
              }}
            />
          );
        })()}
    </div>
  );
}

const s: Record<string, React.CSSProperties> = {
  root: {
    display: "flex",
    flexDirection: "column",
    height: "100%",
    background: "var(--c-bg)",
    color: "var(--c-text)",
    fontFamily: F,
    overflow: "hidden",
  },
  title: {
    fontSize: FS.title,
    fontWeight: 700,
    color: "var(--c-text)",
    flexShrink: 0,
    whiteSpace: "nowrap" as const,
  },
  sub: { fontSize: FS.label, color: "var(--c-textSub)" },
  btnClear: {
    padding: "6px 14px",
    background: "transparent",
    border: `1px solid var(--c-errBd)`,
    borderRadius: 7,
    color: "var(--c-err)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },

  body: { flex: 1, display: "flex", overflow: "hidden", minHeight: 0 },
  dropZone: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    justifyContent: "center",
    gap: 14,
    margin: 20,
    borderRadius: 12,
    border: `2px dashed var(--c-border)`,
    background: "var(--c-bgCard)",
    transition: "all 0.15s",
  },
  dropZoneOn: { borderColor: "var(--c-accent)", background: "var(--c-accentBg)" },
  dropIcon: { fontSize: 48, color: "var(--c-borderHi)" },
  dropTitle: { fontSize: 19, fontWeight: 600, color: "var(--c-textSub)" },
  dropSub: { fontSize: FS.body, color: "var(--c-textDim)" },
  btnAddBig: {
    padding: "12px 32px",
    background: "var(--c-accentBg)",
    border: `1px solid var(--c-accentBd)`,
    borderRadius: 9,
    color: "var(--c-accent)",
    fontWeight: 700,
    cursor: "pointer",
    fontSize: FS.subtitle,
    fontFamily: F,
  },

  listArea: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    padding: "14px 18px",
    gap: 0,
    overflow: "hidden",
  },
  list: {
    flex: 1,
    overflowY: "auto",
    display: "flex",
    flexDirection: "column",
    gap: 7,
    paddingBottom: 7,
  },
  listToolbarTop: {
    display: "flex",
    alignItems: "center",
    gap: 8,
    padding: "0 2px 10px",
    flexShrink: 0,
  },
  listToolbarBottom: {
    display: "flex",
    alignItems: "center",
    gap: 8,
    padding: "10px 2px 0",
    flexShrink: 0,
  },
  listDrop: {
    outline: "2px dashed var(--c-accent)",
    outlineOffset: -4,
    borderRadius: 8,
  },
  btnSm: {
    padding: "6px 13px",
    background: "transparent",
    border: `1px solid var(--c-borderHi)`,
    borderRadius: 7,
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },
  listItem: {
    display: "flex",
    alignItems: "center",
    gap: 10,
    padding: "10px 12px",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-border)`,
    borderRadius: 9,
    cursor: "grab",
    transition: "all 0.1s",
    userSelect: "none",
  },
  viewSwitch: {
    display: "flex",
    alignItems: "center",
    flexWrap: "wrap" as const,
    gap: 8,
    padding: "0 0 8px",
    flexShrink: 0,
  },
  viewGroup: { display: "flex", border: "none", padding: 0, margin: 0, minWidth: 0 },
  viewBtn: {
    padding: "5px 14px",
    background: "transparent",
    border: "1px solid var(--c-borderHi)",
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },
  viewBtnOn: {
    background: "var(--c-accentBg)",
    borderColor: "var(--c-accent)",
    color: "var(--c-accent)",
    fontWeight: 700,
  },
  viewNote: { fontSize: FS.caption, color: "var(--c-textDim)" },
  pageViewWrap: { flex: 1, minHeight: 0, display: "flex", flexDirection: "column", gap: 6 },
  pageViewHint: { fontSize: FS.caption, color: "var(--c-textDim)", flexShrink: 0 },
  pageViewScroll: {
    flex: 1,
    minHeight: 0,
    overflowY: "auto" as const,
    padding: "4px 2px 8px",
    border: "1px solid var(--c-border)",
    borderRadius: 9,
    background: "var(--c-bgCard)",
  },
  // 超横長の画面で行が伸びすぎないよう、行の幅に上限を設ける（狭幅では画面幅に従う）。
  // 順序・展開の操作は左に集めてあるので、右端は削除ボタンだけ。上限は広めでよい。
  entryWrap: {
    display: "flex",
    flexDirection: "column",
    gap: 4,
    width: "100%",
    maxWidth: 1000,
  },
  // 左端の2列: 1列目=番号+ページ展開、2列目=上矢印・取っ手・下矢印
  seqCol: {
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    gap: 6,
    flexShrink: 0,
  },
  reorderCol: {
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    gap: 2,
    flexShrink: 0,
  },
  expandBtn: {
    width: 30,
    height: 28,
    padding: 0,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-bgCard)",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 6,
    color: "var(--c-textSub)",
    cursor: "pointer",
    flexShrink: 0,
  },
  expandBtnOn: {
    borderColor: "var(--c-accent)",
    color: "var(--c-accent)",
    background: "var(--c-accentBg)",
  },
  pagePanel: {
    margin: "0 0 4px 22px",
    padding: "8px 10px 10px",
    background: "var(--c-bgCard)",
    border: "1px solid var(--c-border)",
    borderRadius: 9,
    display: "flex",
    flexDirection: "column",
    gap: 8,
  },
  pagePanelBar: { display: "flex", alignItems: "center", flexWrap: "wrap" as const, gap: 8 },
  pageGrid: { display: "flex", flexWrap: "wrap" as const, gap: 8, alignContent: "flex-start" },
  pageCell: {
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    gap: 3,
    cursor: "grab",
    userSelect: "none",
    transition: "opacity 0.1s",
  },
  pageCellDragging: { opacity: 0.3 },
  fromLabel: { fontSize: FS.caption, color: "var(--c-accent)" },
  pageMoveRow: { display: "flex", gap: 4 },
  pageMoveBtn: {
    width: 28,
    height: 24,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-bgCard)",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 5,
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.caption,
    fontFamily: F,
  },
  itemDragging: { opacity: 0.3, transform: "scale(0.97)" },
  itemTarget: {
    borderColor: "var(--c-accent)",
    background: "var(--c-accentBg)",
    transform: "translateY(-2px)",
  },
  itemSeq: {
    fontSize: FS.body,
    fontWeight: 700,
    color: "var(--c-textDim)",
    width: 22,
    textAlign: "center" as const,
    flexShrink: 0,
  },
  handle: { fontSize: FS.subtitle, color: "var(--c-borderHi)", cursor: "grab", flexShrink: 0 },
  itemThumbs: { display: "flex", gap: 4, flexShrink: 0 },
  thumbMore: {
    width: 68,
    height: 96,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-border)",
    borderRadius: 4,
    fontSize: FS.caption,
    color: "var(--c-textSub)",
  },
  itemInfo: { flex: 1, display: "flex", flexDirection: "column", gap: 3, minWidth: 0 },
  itemName: {
    fontSize: FS.label,
    color: "var(--c-text)",
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  itemPages: { fontSize: FS.small, color: "var(--c-textSub)" },
  moveBtn: {
    width: 30,
    height: 26,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-borderHi)`,
    borderRadius: 5,
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },
  delBtn: {
    width: 26,
    height: 26,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "transparent",
    border: "none",
    color: "var(--c-textDim)",
    cursor: "pointer",
    fontSize: FS.label,
    fontFamily: F,
    flexShrink: 0,
  },
  btnAdd: {
    padding: "6px 16px",
    background: "var(--c-accentBg)",
    border: `1px solid var(--c-accentBd)`,
    borderRadius: 7,
    color: "var(--c-accent)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
    fontWeight: 600,
    flexShrink: 0,
  },

  execArea: {
    flexShrink: 0,
    paddingTop: 12,
    display: "flex",
    flexDirection: "column",
    gap: 9,
    borderTop: `1px solid var(--c-border)`,
    paddingBottom: 0,
  },
  summaryRow: { display: "flex", alignItems: "center", gap: 9, justifyContent: "center" },
  sumFile: { fontSize: FS.subtitle, fontWeight: 700, color: "var(--c-text)" },
  sumDot: { color: "var(--c-textDim)" },
  sumPages: { fontSize: FS.label, color: "var(--c-textSub)" },
  sumArrow: { fontSize: FS.subtitle, color: "var(--c-textDim)" },
  sumOut: { fontSize: FS.subtitle, fontWeight: 700, color: "var(--c-accent)" },
  execBtns: { display: "flex", gap: 9, justifyContent: "center", flexDirection: "row" },
  btnPreview: {
    padding: "12px 26px",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-borderHi)`,
    borderRadius: 8,
    color: "var(--c-text)",
    fontWeight: 600,
    cursor: "pointer",
    fontSize: FS.label,
    fontFamily: F,
  },
  btnDis: { opacity: 0.35, cursor: "not-allowed" },
  execHint: { textAlign: "center" as const, fontSize: FS.body, color: "var(--c-textDim)" },

  // プレビュー
  previewBody: { flex: 1, overflowY: "auto", padding: "0 18px 16px", minHeight: 0 },
  segDivider: { display: "flex", alignItems: "center", gap: 10, padding: "14px 0 8px" },
  segLine: { flex: 1, height: 1, background: "var(--c-border)" },
  segLabel: { fontSize: FS.label, fontWeight: 700, color: "var(--c-accent)", whiteSpace: "nowrap" },
  segPageCount: { fontSize: FS.caption, color: "var(--c-textSub)", fontWeight: 400 },
  previewThumbs: { display: "flex", flexWrap: "wrap" as const, gap: 8, paddingBottom: 4 },
  prevThumbWrap: { display: "flex", flexDirection: "column", alignItems: "center", gap: 3 },
  prevLocalNum: { fontSize: FS.caption, color: "var(--c-textDim)" },
  previewFooter: {
    flexShrink: 0,
    display: "flex",
    justifyContent: "space-between",
    padding: "10px 18px",
    borderTop: `1px solid var(--c-border)`,
    paddingBottom: "calc(8px + env(safe-area-inset-bottom))",
  },

  resultBody: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    justifyContent: "center",
    gap: 12,
  },
  resultIcon: { fontSize: 52, color: "var(--c-green)" },
  resultStat: { fontSize: 22, fontWeight: 700, color: "var(--c-text)" },
  resultSub: { fontSize: FS.label, color: "var(--c-textSub)" },
  resultDetail: { fontSize: FS.small, color: "var(--c-textDim)" },
  compressBtn: {
    padding: "12px 32px",
    background: "var(--c-accentBg)",
    border: `1px solid var(--c-accentBd)`,
    borderRadius: 9,
    color: "var(--c-accent)",
    fontWeight: 600,
    cursor: "pointer",
    fontSize: FS.label,
    fontFamily: F,
  },
  btnMeta: {
    marginTop: 8,
    padding: "7px 16px",
    background: "transparent",
    border: "1px solid var(--c-accent)",
    borderRadius: 7,
    color: "var(--c-accent)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: "inherit",
  },
  footer: {
    display: "flex",
    justifyContent: "flex-end",
    gap: 10,
    padding: "12px 20px",
    borderTop: `1px solid var(--c-border)`,
    flexShrink: 0,
    paddingBottom: "calc(env(safe-area-inset-bottom))",
  },
};
