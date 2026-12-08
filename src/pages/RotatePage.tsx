// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/pages/RotatePage.tsx — 単体 & バッチ対応
export default RotatePage;

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { LiveRegion } from "../components/A11yControls";
import { BatchCancelButton } from "../components/BatchCancelButton";
import {
  BtnBack,
  BtnPrimary,
  ErrorView,
  PageHeader,
  Spinner,
  TapRevealText,
} from "../components/common";
import { FixedMobileNav } from "../components/FixedMobileNav";
import { MetadataEditModal } from "../components/MetadataEditModal";
import { PageSelector, resolvePageSpec } from "../components/PageSelector";
import { PageSizeSelector } from "../components/PageSizeSelector";
import { PreviewPane } from "../components/PreviewPane";
import { useA11y } from "../hooks/useA11y";
import { useKeyboardShortcuts } from "../hooks/useKeyboardShortcuts";
import { ANDROID_FOLDER_MISSING, useMobileBatchOutput } from "../hooks/useMobileBatchOutput";
import { useIsMobilePlatform } from "../hooks/usePlatform";
import { usePreview } from "../hooks/usePreview";
import { useSectionToggle } from "../hooks/useSectionToggle";
import { useViewport } from "../hooks/useViewport";
import { getValidPersistedAndroidFolder, pickAndPersistSaveFolder } from "../lib/androidSaveFolder";
import { isBatchCancelRequested, resetBatchCancel } from "../lib/batchCancel";
import { invokeDialog, useProcessingGuard } from "../lib/fileDialogGuard";
import { buildName, opSuffix, stem } from "../lib/filename";
import { hasImage } from "../lib/fileTypes";
import { useI18n } from "../lib/i18n";
import {
  buildMobileOutputSubfolder,
  type MobileSavedFileInfo,
  mobileOutputPreviewLabel,
} from "../lib/mobileOutput";
import { createOverwriteGuard } from "../lib/overwriteGuard";
import { resolvePageSizePt } from "../lib/pageSize";
import { resolveSaveConflict } from "../lib/saveConflict";
import { formatFilenameForSpeech } from "../lib/speakName";
import {
  beginFolderSave,
  commitSavedFile,
  getPdfInfo,
  getUniqueTempPath,
  hasFolderPicker,
  isAndroid,
  joinPath,
  moveFile,
  type PdfInfo,
  type PickedFolder,
  renderPage,
  rotatePdf,
} from "../lib/tauri";
import { F } from "../lib/theme";
import { tts } from "../lib/tts";
import { FS } from "../lib/typography";
import { uniqueFileNames } from "../lib/uniqueName";
import { type FileEntry, usePdfStore } from "../store/usePdfStore";
import { useSaveNamePromptStore } from "../store/useSaveNamePromptStore";
import { CompressPage } from "./CompressPage";

interface Props {
  filePath: string;
  pdfInfo: PdfInfo;
  batchFiles?: FileEntry[];
}

type Phase = "edit" | "processing" | "preview" | "result" | "error" | "compress";
const THUMB_DPI = 80;

interface BatchProgress {
  current: number;
  total: number;
  currentFile: string;
  // 将来デスクトップ版の進捗表示でフルパス表示を選択可能にするための予備
  // フィールド。現状は未使用（表示は常にファイル名のみ）
  currentFilePath: string;
  // saved: 出力したファイル名（回転角度0で出力をスキップした場合は undefined）
  done: { file: string; saved?: string }[];
  errors: { file: string; msg: string }[];
}

export function RotatePage({ filePath, pdfInfo, batchFiles }: Props) {
  const { setError, convertLayoutW, convertLayoutH, convertLayoutEm, pageSizeId, pageOrientation } =
    usePdfStore();
  const isBatch = (batchFiles?.length ?? 0) > 1;

  // ── モバイル (Android) 向けバッチ出力: SAFフォルダ選択(useMobileBatchOutput)。
  // iOS は従来通り決め打ちのサブフォルダ名を「保存先プレビュー」として
  // 表示し、実行後に同じ名前で MediaStore の Downloads へコピーする ──
  const { mobile, androidUI, androidFolder, pickAndroidFolder, commitMobileOutput } =
    useMobileBatchOutput();
  const mobileRelativeDir = useMemo(
    () => buildMobileOutputSubfolder(`${batchFiles?.length ?? 0}件`),
    [batchFiles?.length],
  );
  const [mobileSavedFiles, setMobileSavedFiles] = useState<MobileSavedFileInfo[] | null>(null);
  const [mobileSaveError, setMobileSaveError] = useState<string | null>(null);

  const { announceScreen, announceSuccess, announceError, announceKey } = useA11y();
  const { t } = useI18n();
  const { isNarrow } = useViewport();
  const mobilePlatform = useIsMobilePlatform();
  const [statusMsg] = useState("");
  const [metaEditOpen, setMetaEditOpen] = useState(false);
  const { enabled: previewEnabled } = usePreview("rotate");
  // Ctrl+S からプレビュー画面の doSave を呼ぶための ref
  const saveHandlerRef = useRef<(() => void) | null>(null);
  const compressHandlerRef = useRef<(() => void) | null>(null);
  // 縦積みレイアウト用: 設定パネル⇄ページグリッドの表示切替とジャンプ
  const bodyScrollRef = useRef<HTMLDivElement>(null);
  const settingsTopRef = useRef<HTMLDivElement>(null);
  const previewTopRef = useRef<HTMLDivElement>(null);
  const { showingB: showingGrid, toggle: toggleSection } = useSectionToggle(
    bodyScrollRef,
    previewTopRef,
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: マウント時に一度だけ画面名を読み上げる意図。
  useEffect(() => {
    announceScreen("screen.rotate");
  }, []);

  useKeyboardShortcuts({
    "Ctrl+Enter": () => {
      if (phase === "edit") {
        tts.speak(t("shortcut.executing"));
        isBatch ? handleExecuteBatch() : handleExecuteSingle();
      }
    },
    "Ctrl+S": () => {
      if (phase === "preview") {
        tts.speak(t("shortcut.saving"));
        saveHandlerRef.current?.();
      }
    },
    "Ctrl+Shift+S": () => {
      if (phase === "preview") {
        tts.speak(t("shortcut.compress_saving"));
        compressHandlerRef.current?.();
      }
    },
    "Ctrl+Shift+O": () => {
      // 圧縮せずそのまま保存（Ctrl+S と同じ。圧縮保存と対のキー）
      if (phase === "preview") {
        tts.speak(t("shortcut.save_original"));
        saveHandlerRef.current?.();
      }
    },
    "Alt+D": () => {
      pickDir();
      tts.speak(t("aria.output_dir_btn"));
    },
    Escape: () => {
      if (phase === "preview" || phase === "result") {
        setPhase("edit");
        tts.speak(t("shortcut.back_to_edit"));
      }
    },
    F1: () => announceKey("shortcut.tool"),
  });

  const [batchIdx, setBatchIdx] = useState(0);
  // biome-ignore lint/style/noNonNullAssertion: isBatchはbatchFiles有無から導出されているため、isBatch=trueならbatchFiles[batchIdx]は必ず存在
  const curPath = isBatch ? batchFiles![batchIdx].path : filePath;
  const [curPageCount, setCurPageCount] = useState(pdfInfo.page_count);

  const [phase, setPhase] = useState<Phase>("edit");
  useProcessingGuard(phase === "processing");
  const [thumbs, setThumbs] = useState<(string | undefined)[]>([]);
  const [rotations, setRotations] = useState<number[]>(() => new Array(pdfInfo.page_count).fill(0));
  const [globalRot, setGlobalRot] = useState<0 | 90 | 180 | 270>(0);
  const [errMsg, setErrMsg] = useState("");
  const [outDir, setOutDir] = useState("");
  const [savedPath, setSavedPath] = useState("");
  const [batchProgress, setBatchProgress] = useState<BatchProgress | null>(null);
  const [batchThumbs, setBatchThumbs] = useState<(string | undefined)[]>([]);
  const [pageSpec, setPageSpec] = useState("");

  // 一括回転の現在値。ファイル切替時の初期回転角にだけ使う。
  // 依存配列に globalRot を入れると、一括回転ボタンを押すたびに下の effect が
  // 走り直して (a) 範囲指定を無視して全ページを上書きし、(b) サムネイルを
  // 空にしてしまう(サムネイル取得 effect は再実行されないので灰色のままになる)。
  const globalRotRef = useRef(globalRot);
  globalRotRef.current = globalRot;

  useEffect(() => {
    if (!isBatch) return;
    // biome-ignore lint/style/noNonNullAssertion: isBatchはbatchFiles有無から導出されているため、isBatch=trueならbatchFiles[batchIdx]は必ず存在
    const path = batchFiles![batchIdx].path;
    let cancelled = false;
    getPdfInfo(path, {
      layoutW: convertLayoutW,
      layoutH: convertLayoutH,
      layoutEm: convertLayoutEm,
    })
      .then((info) => {
        if (cancelled) return;
        setCurPageCount(info.page_count);
        setRotations(new Array(info.page_count).fill(globalRotRef.current));
        // サムネイルはここでは触らない。取得は curPath / curPageCount を
        // 依存に持つ別の effect が行い、取得済みの画像を消さないようにする。
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [batchIdx, isBatch, convertLayoutEm, batchFiles, convertLayoutW, convertLayoutH]);

  useEffect(() => {
    if (!previewEnabled) {
      setThumbs([]);
      return;
    }
    let cancelled = false;
    setThumbs([]);
    const n = isBatch ? curPageCount : pdfInfo.page_count;
    (async () => {
      for (let i = 0; i < n; i++) {
        try {
          const b64 = await renderPage(curPath, i, THUMB_DPI, {
            layoutW: convertLayoutW,
            layoutH: convertLayoutH,
            layoutEm: convertLayoutEm,
          });
          if (cancelled) return;
          setThumbs((p) => {
            const a = [...p];
            a[i] = b64;
            return a;
          });
        } catch {}
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [
    curPath,
    curPageCount,
    previewEnabled,
    convertLayoutEm,
    pdfInfo.page_count,
    convertLayoutW,
    isBatch,
    convertLayoutH,
  ]);

  useEffect(() => {
    if (!isBatch || !batchFiles) return;
    if (!previewEnabled) {
      setBatchThumbs([]);
      return;
    }
    let cancelled = false;
    setBatchThumbs(new Array(batchFiles.length).fill(undefined));
    (async () => {
      for (let i = 0; i < batchFiles.length; i++) {
        try {
          const b64 = await renderPage(batchFiles[i].path, 0, 52, {
            layoutW: convertLayoutW,
            layoutH: convertLayoutH,
            layoutEm: convertLayoutEm,
          });
          if (cancelled) return;
          setBatchThumbs((p) => {
            const a = [...p];
            a[i] = b64;
            return a;
          });
        } catch {}
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [isBatch, batchFiles, previewEnabled, convertLayoutW, convertLayoutEm, convertLayoutH]);

  const n = isBatch ? curPageCount : pdfInfo.page_count;

  const rotate = (idx: number, delta: 90 | -90) =>
    setRotations((r) => r.map((v, i) => (i === idx ? (v + delta + 360) % 360 : v)));

  /*
  const applyGlobal = (deg: 0|90|180|270) => {
    setGlobalRot(deg);
    setRotations(new Array(n).fill(deg));
  };
  const resetAll = () => { setRotations(new Array(n).fill(0)); setGlobalRot(0); };
*/
  // applyGlobal を以下のように修正
  const applyGlobal = (deg: 0 | 90 | 180 | 270) => {
    setGlobalRot(deg);

    setRotations((r) => {
      if (pageSpec.trim() === "" || pageSpec === "all") {
        // 範囲指定なし → 全ページに適用
        return new Array(r.length).fill(deg);
      } else {
        // 範囲指定あり → 指定範囲のみ適用
        return r.map((v, i) => (targetIndices.includes(i) ? deg : v));
      }
    });
  };

  // resetAll も同様に調整（範囲指定なしなら全リセット）
  const resetAll = () => {
    setGlobalRot(0);
    setRotations((r) => {
      if (pageSpec.trim() === "" || pageSpec === "all") {
        return new Array(r.length).fill(0);
      } else {
        return r.map((v, i) => (targetIndices.includes(i) ? 0 : v));
      }
    });
  };

  const targetIndices = pageSpec
    ? resolvePageSpec(pageSpec, n)
    : Array.from({ length: n }, (_, i) => i);

  const changedPages = rotations
    .map((v, i) => ({ page: i + 1, angle: v }))
    .filter((p) => p.angle !== 0 && targetIndices.includes(p.page - 1));

  const pickDir = useCallback(async (): Promise<string | null> => {
    const dir = await invokeDialog<string | null>("pick_output_dir").catch(() => null);
    if (dir) setOutDir(dir);
    return dir;
  }, []);

  // Android: 一時ディレクトリに書き出した結果を「ダウンロード」フォルダ
  // 配下へコピーする。プレビュー表示に使った mobileRelativeDir と同じ
  // 名前を使うことで、実行前後の表示を一致させる。
  // ⚠ dir (一時ディレクトリ) は共有の使い回しキャッシュなので、必ず
  // この回で実際に書き出したファイルの絶対パス一覧を filePaths として
  // 渡すこと(丸ごとコピーすると、過去の別処理の残骸まで保存されてしまう)。
  const finalizeMobileOutput = useCallback(
    async (dir: string, filePaths: string[], folderOverride?: PickedFolder | null) => {
      if (!mobile) return;
      try {
        const saved = await commitMobileOutput(dir, filePaths, mobileRelativeDir, folderOverride);
        if (saved === null) {
          setMobileSaveError(t("mobile.save_cancelled"));
          return;
        }
        setMobileSavedFiles(saved);
      } catch (e) {
        setMobileSaveError(
          e instanceof Error && e.message === ANDROID_FOLDER_MISSING
            ? t("mobile.save_unsupported")
            : String(e),
        );
      }
    },
    [mobile, mobileRelativeDir, commitMobileOutput, t],
  );

  const handleExecuteSingle = useCallback(async () => {
    if (changedPages.length === 0) return;
    const base =
      filePath
        .split(/[/\\]/)
        .pop()
        ?.replace(/\.[^/.]+$/, "") ?? "file";
    const saveTo = await getUniqueTempPath(`${base}_rotated_tmp`, "pdf").catch(
      () => `/tmp/${base}_rotated_tmp_${Date.now()}.pdf`,
    );
    setPhase("processing");
    await new Promise((resolve) => requestAnimationFrame(resolve));
    await new Promise((resolve) => setTimeout(resolve, 0));
    try {
      const psize = resolvePageSizePt(pageSizeId, pageOrientation);
      await rotatePdf(
        filePath,
        saveTo,
        changedPages,
        convertLayoutW,
        convertLayoutH,
        convertLayoutEm,
        psize?.w,
        psize?.h,
        pageOrientation === "auto" && pageSizeId !== "image",
      );
      setSavedPath(saveTo);
      setPhase("preview");
      // 回転実行後の画面は画像プレビューではなく「保存方法の選択」。
      // そのため「プレビュー表示」ではなく、回転完了と次の操作を読み上げる。
      announceSuccess("voice.rotate_ready", { count: String(changedPages.length) });
    } catch (e) {
      announceError(String(e));
      setErrMsg(String(e));
      setPhase("error");
      setError(String(e));
    }
  }, [
    filePath,
    changedPages,
    setError,
    announceError,
    pageSizeId,
    pageOrientation,
    convertLayoutW,
    convertLayoutH,
    convertLayoutEm, // 回転実行後の画面は画像プレビューではなく「保存方法の選択」。
    // そのため「プレビュー表示」ではなく、回転完了と次の操作を読み上げる。
    announceSuccess,
  ]);

  const handleExecuteBatch = useCallback(async () => {
    const resolvedDir = outDir || (await pickDir());
    if (!resolvedDir) return;
    let androidFolderForRun: PickedFolder | null = null;
    if (await hasFolderPicker()) {
      androidFolderForRun = await pickAndroidFolder();
      if (!androidFolderForRun) return; // フォルダ選択をキャンセル
    }
    // biome-ignore lint/style/noNonNullAssertion: この関数はisBatch経路(モバイル保存)でのみ呼ばれ、batchFilesは必ず存在
    const files = batchFiles!;
    // 別フォルダの同名ファイルで出力が上書きされないよう、重複は連番で一意にする
    const outNames = uniqueFileNames(files.map((x) => x.filename));
    // デスクトップ: 出力フォルダに同名ファイルがあれば、進捗を始める前に上書き確認する
    // (モバイルでは何もしない)。回転指定が無いファイルは出力されないが、ページ数は
    // 事前には分からないので、全ファイル分の出力予定名で確認する。
    const overwriteGuard = createOverwriteGuard();
    const plannedOutputs = outNames.map((n) => joinPath(resolvedDir, buildName(n, ["rotated"])));
    if (!(await overwriteGuard.precheck(plannedOutputs))) return; // 確認でキャンセル: 処理を始めない
    setMobileSavedFiles(null);
    setMobileSaveError(null);
    setPhase("processing");
    await new Promise((resolve) => requestAnimationFrame(resolve));
    await new Promise((resolve) => setTimeout(resolve, 0));
    const prog: BatchProgress = {
      current: 0,
      total: files.length,
      currentFile: "",
      currentFilePath: "",
      done: [],
      errors: [],
    };
    setBatchProgress({ ...prog });
    const producedPaths: string[] = [];
    resetBatchCancel();
    for (let i = 0; i < files.length; i++) {
      const f = files[i];
      if (isBatchCancelRequested()) {
        // キャンセル要求: 処理中だったファイルまでで止め、これ以降は処理しない
        prog.errors.push({ file: f.filename, msg: t("batch_cancel.cancelled_by_user") });
        break;
      }
      prog.current = i + 1;
      prog.currentFile = f.filename;
      prog.currentFilePath = f.path;
      setBatchProgress({ ...prog });
      try {
        const info = await getPdfInfo(f.path, {
          layoutW: convertLayoutW,
          layoutH: convertLayoutH,
          layoutEm: convertLayoutEm,
        });
        const pages = rotations
          .slice(0, info.page_count)
          .map((v, idx) => ({ page: idx + 1, angle: v }))
          .filter((p) => p.angle !== 0);
        let savedName: string | undefined;
        if (pages.length > 0) {
          const out = await overwriteGuard.resolve(
            joinPath(resolvedDir, buildName(outNames[i], ["rotated"])),
          );
          if (out === null) {
            // 上書き確認でキャンセル: このファイル以降は処理しない
            prog.errors.push({ file: f.filename, msg: t("batch_save_conflict.cancelled_run") });
            break;
          }
          const psize = resolvePageSizePt(pageSizeId, pageOrientation);
          await rotatePdf(
            f.path,
            out,
            pages,
            convertLayoutW,
            convertLayoutH,
            convertLayoutEm,
            psize?.w,
            psize?.h,
            pageOrientation === "auto" && pageSizeId !== "image",
          );
          savedName = out.split(/[/\\]/).pop() ?? "";
          producedPaths.push(out);
        }
        prog.done.push({ file: f.filename, saved: savedName });
      } catch (e) {
        prog.errors.push({ file: f.filename, msg: String(e) });
      }
      setBatchProgress({ ...prog });
    }
    await finalizeMobileOutput(resolvedDir, producedPaths, androidFolderForRun);
    announceSuccess("done.rotate", { count: String(changedPages.length) });
    setPhase("result");
  }, [
    batchFiles,
    rotations,
    outDir,
    pickDir,
    pickAndroidFolder,
    announceSuccess,
    pageSizeId,
    pageOrientation,
    finalizeMobileOutput,
    convertLayoutW,
    convertLayoutH,
    convertLayoutEm,
    changedPages.length,
    t,
  ]);

  // ── フェーズ ──────────────────────────────────────────────────────────────
  if (phase === "processing" && !isBatch) return <Spinner label={t("rotate.processing")} />;

  if (phase === "processing" && isBatch && batchProgress)
    return (
      <div style={s.root}>
        <div style={s.batchProgress}>
          <div style={s.bpTitle}>
            {t("rotate.batch_processing", {
              current: String(batchProgress.current),
              total: String(batchProgress.total),
            })}
          </div>
          <div style={s.bpBarWrap}>
            <div
              style={{
                ...s.bpBar,
                width: `${(batchProgress.current / batchProgress.total) * 100}%`,
              }}
            />
          </div>
          <TapRevealText
            // 進捗表示: 現状はモバイル・デスクトップともファイル名のみ。
            // デスクトップは将来的にfullTextをbatchProgress.currentFilePath
            // （フルパス）に切り替える余地を残してある
            text={batchProgress.currentFile}
            fullText={batchProgress.currentFile}
            mobilePlatform={mobilePlatform}
            style={s.bpCurrent}
          />
          <Spinner compact />
          <BatchCancelButton />
          <div
            style={{ ...s.bpLog, flex: "0 1 auto", minHeight: 0 }}
            ref={(el) => {
              // 件数が多いときも常に最新の行が見えるよう、描画のたびに末尾へスクロールする
              if (el) el.scrollTop = el.scrollHeight;
            }}
          >
            {batchProgress.done.map((d, idx) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: 同名ファイルが並ぶ追記のみのログで、ファイル名だけでは一意にならない
              <div key={`${d.file}:${idx}`} style={s.bpRow}>
                <span style={{ color: "var(--c-accent)" }}>✓</span>
                <span style={s.bpFile}>{d.file} → </span>
                <span
                  style={
                    d.saved ? s.bpMeta : { ...s.bpMeta, color: "var(--c-textDim)", fontWeight: 400 }
                  }
                >
                  {d.saved ?? t("rotate.no_change")}
                </span>
              </div>
            ))}
            {batchProgress.errors.map((e, idx) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: 同名ファイルが並ぶ追記のみのログで、ファイル名だけでは一意にならない
              <div key={`${e.file}:${idx}`} style={s.bpRow}>
                <span style={{ color: "var(--c-err)" }}>✕</span>
                <span style={s.bpFile}>{e.file}</span>
                <span style={{ ...s.bpMeta, color: "var(--c-err)" }}>{e.msg}</span>
              </div>
            ))}
          </div>
        </div>
      </div>
    );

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

  if (phase === "preview" && savedPath) {
    const doSave = async () => {
      let sp: string | null;
      if (await isAndroid()) {
        let folder = await getValidPersistedAndroidFolder();
        if (!folder) {
          folder = await pickAndPersistSaveFolder();
          if (!folder) return;
        }
        const confirmed = await useSaveNamePromptStore
          .getState()
          .ask(buildName(filePath, ["rotated"]), folder);
        if (!confirmed) return; // プロンプトでキャンセル
        const resolved = await resolveSaveConflict(
          confirmed.folder.treeUri,
          confirmed.name,
          confirmed.folder.folderName,
        );
        if (!resolved) return;
        sp = await beginFolderSave(
          confirmed.folder.treeUri,
          resolved.fileName,
          "application/pdf",
          resolved.overwrite,
        );
      } else {
        sp = await invokeDialog<string | null>("pick_save_file", {
          defaultName: buildName(filePath, ["rotated"]),
          initialDir: outDir || undefined,
        }).catch(() => null);
      }
      if (!sp) return;
      await moveFile(savedPath, sp).catch(async () => {
        const psize = resolvePageSizePt(pageSizeId, pageOrientation);
        await rotatePdf(
          filePath,
          sp,
          changedPages,
          convertLayoutW,
          convertLayoutH,
          convertLayoutEm,
          psize?.w,
          psize?.h,
          pageOrientation === "auto" && pageSizeId !== "image",
        );
      });
      await commitSavedFile(sp);
      setSavedPath(sp);
      announceSuccess("done.save", {
        name: formatFilenameForSpeech(sp.split(/[/\\]/).pop() ?? sp),
      });
      setPhase("result");
    };
    // Ctrl+S でアクセスできるよう ref に登録
    saveHandlerRef.current = doSave;
    compressHandlerRef.current = () => setPhase("compress");
    return (
      <div style={s.root}>
        <PageHeader>
          <BtnBack onClick={() => setPhase("edit")} />
          <span style={s.title}>{t("rotate.preview_title")}</span>
          <span style={s.sub}>
            {t("rotate.rotated_count", { count: String(changedPages.length) })}
          </span>
        </PageHeader>
        <div style={s.previewPhase}>
          <span style={{ fontSize: 52, color: "var(--c-accent)" }}>↻</span>
          <span style={s.previewTitle}>
            {t("rotate.rotated_result", { count: String(changedPages.length) })}
          </span>
          <span style={s.previewSub}>{t("rotate.select_save_method")}</span>
          <div style={s.previewBtns}>
            <button
              type="button"
              style={s.btnMetaEdit}
              onClick={() => setMetaEditOpen(true)}
              aria-label={t("meta_edit.title")}
            >
              ✏️ {t("meta_edit.title")}
            </button>
            <BtnPrimary
              onClick={() => setPhase("compress")}
              ariaLabel={t("aria.compress_save_btn")}
            >
              {t("rotate.save_compress")}
            </BtnPrimary>
            <BtnPrimary onClick={doSave} ariaLabel={t("aria.save_btn")}>
              {t("rotate.save")}
            </BtnPrimary>
          </div>
          <button type="button" style={s.btnBack2} onClick={() => setPhase("edit")}>
            {t("rotate.redo")}
          </button>
        </div>
        {metaEditOpen && (
          <MetadataEditModal
            filePath={savedPath}
            onClose={() => setMetaEditOpen(false)}
            isOutputFile
          />
        )}
      </div>
    );
  }

  if (phase === "compress" && savedPath)
    return (
      <CompressPage
        filePath={filePath}
        pdfInfo={pdfInfo}
        sourceFile={savedPath}
        outputBaseName={stem(filePath) + opSuffix("rotated")}
        onBack={() => setPhase("preview")}
      />
    );

  if (phase === "result")
    return (
      <div style={s.root}>
        <PageHeader>
          <BtnBack
            onClick={() => {
              setPhase("edit");
              setBatchProgress(null);
              setSavedPath("");
            }}
          />
          <span style={s.title}>
            {isBatch ? t("rotate.batch_done_title") : t("rotate.done_title")}
          </span>
        </PageHeader>
        <div style={s.resultBody}>
          <div style={s.resultIcon}>{batchProgress?.errors.length ? "⚠" : "✓"}</div>
          {isBatch && batchProgress ? (
            <>
              <div style={s.resultStat}>
                {t("rotate.done_count", { count: String(batchProgress.done.length) })}
                {batchProgress.errors.length > 0
                  ? t("rotate.error_count", { count: String(batchProgress.errors.length) })
                  : ""}
              </div>
              <div style={s.resultDir}>
                {mobile ? (
                  mobileSaveError ? (
                    <span style={{ color: "var(--c-err)" }}>{mobileSaveError}</span>
                  ) : mobileSavedFiles ? (
                    <>
                      <div>
                        {t("mobile.save_done_summary_folder", {
                          count: String(mobileSavedFiles.length),
                        })}
                      </div>
                      <div>
                        {t("mobile.save_location", {
                          path: androidUI
                            ? (androidFolder?.folderName ?? "")
                            : mobileOutputPreviewLabel(
                                mobileRelativeDir,
                                t("mobile.downloads_root"),
                              ),
                        })}
                      </div>
                    </>
                  ) : (
                    t("mobile.save_preview_pending")
                  )
                ) : (
                  outDir
                )}
              </div>
              <div style={{ ...s.bpLog, flex: "0 1 auto", minHeight: 0 }}>
                {batchProgress.done.map((d, idx) => (
                  // biome-ignore lint/suspicious/noArrayIndexKey: 同名ファイルが並ぶ追記のみのログで、ファイル名だけでは一意にならない
                  <div key={`${d.file}:${idx}`} style={s.bpRow}>
                    <span style={{ color: "var(--c-accent)" }}>✓</span>
                    <span style={s.bpFile}>{d.file} → </span>
                    <span
                      style={
                        d.saved
                          ? s.bpMeta
                          : { ...s.bpMeta, color: "var(--c-textDim)", fontWeight: 400 }
                      }
                    >
                      {d.saved ?? t("rotate.no_change")}
                    </span>
                  </div>
                ))}
                {batchProgress.errors.map((e, idx) => (
                  // biome-ignore lint/suspicious/noArrayIndexKey: 同名ファイルが並ぶ追記のみのログで、ファイル名だけでは一意にならない
                  <div key={`${e.file}:${idx}`} style={s.bpRow}>
                    <span style={{ color: "var(--c-err)" }}>✕</span>
                    <span style={s.bpFile}>{e.file}</span>
                    <span style={{ ...s.bpMeta, color: "var(--c-err)" }}>{e.msg}</span>
                  </div>
                ))}
              </div>
            </>
          ) : (
            <>
              <div style={s.resultStat}>
                {t("rotate.done_stat", { count: String(changedPages.length) })}
              </div>
              {savedPath && (
                <>
                  <div
                    style={{
                      fontSize: FS.small,
                      fontWeight: 700,
                      color: "var(--c-text)",
                      wordBreak: "break-all",
                      textAlign: "center",
                    }}
                  >
                    {savedPath.split(/[/\\]/).pop()}
                  </div>
                  <div style={s.resultDir}>{savedPath}</div>
                </>
              )}
            </>
          )}
        </div>
      </div>
    );

  // 狭い画面では左パネル（設定）とページグリッドを横並びではなく縦積みにする。
  // 【重要】panel/rightArea は flex-shrink: 0 を明示すること。
  // 既定値(flex-shrink:1)のままだと column 方向の flex コンテナ(body)の
  // 可視領域に収めようと両方が圧縮され、内容が重なって見える崩れ方をする。
  const bodyStyle: React.CSSProperties = isNarrow
    ? {
        flex: 1,
        display: "flex",
        flexDirection: "column",
        overflowY: "auto",
        minHeight: 0,
        paddingBottom: 0,
      }
    : s.body;
  const panelStyle: React.CSSProperties = isNarrow
    ? { display: "flex", flexDirection: "column", flexShrink: 0, minHeight: 0 }
    : s.panel;
  const settingsScrollStyle: React.CSSProperties = isNarrow
    ? { padding: "16px 18px", display: "flex", flexDirection: "column", gap: 12 }
    : s.settingsScroll;
  const actionBarStyle: React.CSSProperties = isNarrow
    ? { ...s.actionBar, position: "sticky", bottom: 0, flexShrink: 0 }
    : s.actionBar;
  const rightAreaStyle: React.CSSProperties = isNarrow
    ? { minWidth: 0, flexShrink: 0, background: "var(--c-bg)" }
    : s.rightArea;
  const globalBtnsStyle: React.CSSProperties = isNarrow
    ? { ...s.globalBtns, gridTemplateColumns: "repeat(2, 1fr)" }
    : s.globalBtns;

  const executeBtn = isBatch ? (
    <BtnPrimary onClick={handleExecuteBatch} disabled={changedPages.length === 0}>
      {!androidUI && outDir
        ? t("rotate.execute_batch", { count: String(batchFiles?.length) })
        : t("common.no_dir_btn")}
    </BtnPrimary>
  ) : (
    <BtnPrimary onClick={handleExecuteSingle} disabled={changedPages.length === 0}>
      {changedPages.length === 0
        ? t("rotate.no_change")
        : t("rotate.execute", { count: String(changedPages.length) })}
    </BtnPrimary>
  );

  // ── 設定画面 ──────────────────────────────────────────────────────────────
  return (
    <div style={s.root}>
      <PageHeader>
        <span style={s.title}>
          {isBatch
            ? t("rotate.title_batch", { count: String(batchFiles?.length) })
            : t("rotate.title_single")}
        </span>
        <span style={s.pageBadge}>{t("common.pages", { count: String(n) })}</span>
        <div style={{ flex: 1 }} />
        {changedPages.length > 0 && (
          <span style={s.changeBadge}>
            {t("rotate.change_badge", { count: String(changedPages.length) })}
          </span>
        )}
      </PageHeader>

      {/* バッチモード時の上部ファイル選択リスト（前の提案通り） */}
      {isBatch && (
        <div style={s.batchFileSelector}>
          <div style={s.secLabel}>
            {t("rotate.target_files", { count: String(batchFiles?.length) })}
          </div>
          <div style={s.batchFileListHorizontal}>
            {batchFiles?.map((f, i) => (
              <button
                key={f.id}
                type="button"
                style={{
                  ...s.batchFileCard,
                  ...(i === batchIdx ? s.batchFileCardActive : {}),
                }}
                onClick={() => setBatchIdx(i)}
              >
                {batchThumbs[i] ? (
                  <img
                    src={`data:image/jpeg;base64,${batchThumbs[i]}`}
                    style={s.batchCardThumb}
                    alt=""
                  />
                ) : (
                  <div style={s.batchCardThumbPh} />
                )}
                <div style={s.batchCardName}>{f.filename}</div>
                <div style={s.batchCardMeta}>{f.pageCount}p</div>
              </button>
            ))}
          </div>
        </div>
      )}

      <div style={bodyStyle} ref={bodyScrollRef}>
        {/* 左パネル（対象ページ・個別設定・出力など） */}
        <div style={panelStyle} ref={settingsTopRef}>
          <div style={settingsScrollStyle}>
            {(isBatch ? batchFiles?.some((f) => hasImage([f.filename])) : hasImage([filePath])) && (
              <PageSizeSelector compact />
            )}
            <div style={s.secLabel}>{t("rotate.target_pages")}</div>
            <PageSelector totalPages={n} value={pageSpec} onChange={setPageSpec} type="1" compact />

            <div style={s.secLabel}>{t("rotate.individual_settings")}</div>
            <p style={s.hint}>{t("rotate.individual_hint")}</p>
            <button type="button" style={s.resetBtn} onClick={resetAll}>
              {t("rotate.reset_range")}
            </button>

            {isBatch && (
              <>
                <div style={s.secLabel}>{t("rotate.output_dir")}</div>
                {mobile ? (
                  androidUI ? (
                    <div style={s.dirRow}>
                      <div style={s.dirPath} title={androidFolder?.folderName ?? ""}>
                        {androidFolder?.folderName || t("common.select_dir")}
                      </div>
                      <button
                        type="button"
                        style={s.dirPickBtn}
                        onClick={() => pickAndroidFolder()}
                      >
                        {t("common.browse")}
                      </button>
                    </div>
                  ) : (
                    <div style={s.dirRow}>
                      <div
                        style={s.dirPath}
                        title={mobileOutputPreviewLabel(
                          mobileRelativeDir,
                          t("mobile.downloads_root"),
                        )}
                      >
                        {t("mobile.save_preview", {
                          path: mobileOutputPreviewLabel(
                            mobileRelativeDir,
                            t("mobile.downloads_root"),
                          ),
                        })}
                      </div>
                    </div>
                  )
                ) : (
                  <div style={s.dirRow}>
                    <div style={s.dirPath} title={outDir}>
                      {outDir || t("common.select_dir")}
                    </div>
                    <button type="button" style={s.dirPickBtn} onClick={pickDir}>
                      {t("common.browse")}
                    </button>
                  </div>
                )}
              </>
            )}
          </div>

          {/* 実行ボタン欄（横並び時: 左下に常時表示 / 縦積み時: 画面下部の
              共通固定バー(FixedMobileNav)にのみ表示し、ここには出さない） */}
          {!isNarrow && <div style={actionBarStyle}>{executeBtn}</div>}
        </div>

        {/* 右側プレビューエリア：一括回転とプレビューを兄弟として並べ、
            右ペイン(rightArea)全体をスクロール対象にする。
            一括回転は PreviewPane の外なのでプレビューのオンオフに影響されない。 */}
        <div style={rightAreaStyle}>
          {/* 一括回転 */}
          <div style={s.globalBtnsWrapper}>
            <div style={s.secLabel}>
              {t("rotate.bulk_label", {
                range: pageSpec.trim() === "" ? t("rotate.all_pages") : t("rotate.selected_range"),
              })}
            </div>
            <div style={globalBtnsStyle}>
              {([0, 90, 180, 270] as const).map((deg) => (
                <button
                  type="button"
                  key={deg}
                  aria-label={
                    deg === 0 ? t("rotate.reset_to") : t("rotate.rotate_deg", { deg: String(deg) })
                  }
                  aria-pressed={globalRot === deg}
                  style={{
                    ...s.globalBtn,
                    ...(globalRot === deg ? s.globalBtnOn : {}),
                  }}
                  onClick={() => applyGlobal(deg)}
                  title={
                    deg === 0 ? t("rotate.reset_to") : t("rotate.rotate_deg", { deg: String(deg) })
                  }
                >
                  <span style={s.rotIcon}>{rotIcon(deg)}</span>
                  <span>
                    {deg === 0
                      ? t("rotate.reset_to")
                      : t("rotate.rotate_deg", { deg: String(deg) })}
                  </span>
                </button>
              ))}
            </div>
          </div>

          {/* ページグリッド（PreviewPane は内部スクロールせず親に委ねる） */}
          <PreviewPane
            pageKey="rotate"
            label={t("common.preview_pages", { count: String(n) })}
            fill={false}
          >
            <div
              style={
                isNarrow
                  ? {
                      overflow: "visible",
                      padding: 14,
                      display: "flex",
                      flexWrap: "wrap" as const,
                      gap: 10,
                      alignContent: "flex-start",
                      paddingBottom: "calc(12px + 64px + env(safe-area-inset-bottom))",
                    }
                  : s.grid
              }
              ref={previewTopRef}
            >
              {Array.from({ length: n }, (_, i) => {
                const rot = rotations[i] ?? 0;
                const changed = rot !== 0;
                const inTarget = targetIndices.includes(i);
                const isLandscape = rot === 90 || rot === 270;
                // サイズ変更・製本ページの基準(480×330)と同じ1.5倍スケールに統一。
                const cardW = isLandscape ? 252 : 180;
                const cardH = isLandscape ? 180 : 252;
                const imgW = isLandscape ? 225 : 159;
                const imgH = isLandscape ? 159 : 225;

                return (
                  <div
                    // biome-ignore lint/suspicious/noArrayIndexKey: iはページ番号そのもの。nページ分を毎回全件生成するため配列の並べ替え・挿抜は起きない。
                    key={i}
                    style={{
                      ...s.pageCard,
                      ...(changed ? s.pageCardChanged : {}),
                      ...(!inTarget ? s.pageCardDimmed : {}),
                      width: cardW,
                    }}
                  >
                    <div
                      style={{
                        ...s.pageImgWrap,
                        width: cardW,
                        height: cardH,
                        overflow: "hidden",
                        transition: "all 0.3s",
                      }}
                    >
                      {thumbs[i] ? (
                        <img
                          src={`data:image/jpeg;base64,${thumbs[i]}`}
                          style={{
                            width: imgW,
                            height: imgH,
                            objectFit: "contain",
                            transform: `rotate(${rot}deg)`,
                            transition: "transform 0.3s",
                          }}
                          alt=""
                        />
                      ) : (
                        <div
                          style={{
                            width: imgW,
                            height: imgH,
                            background: "var(--c-border)",
                            borderRadius: 3,
                          }}
                        />
                      )}
                    </div>
                    <div style={s.pageCardBottom}>
                      <span style={s.pageNum}>p.{i + 1}</span>
                      {changed && <span style={s.rotBadge}>{rot}°</span>}
                      <div style={s.rotateBtns}>
                        <button
                          type="button"
                          style={s.rotBtn}
                          onClick={() => rotate(i, -90)}
                          title={t("rotate.rotate_left")}
                        >
                          ↺
                        </button>
                        <button
                          type="button"
                          style={s.rotBtn}
                          onClick={() => rotate(i, 90)}
                          title={t("rotate.rotate_right")}
                        >
                          ↻
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          </PreviewPane>
        </div>
      </div>
      <LiveRegion message={statusMsg} />
      {isNarrow && (
        <FixedMobileNav
          showingSecondSection={showingGrid}
          onToggle={toggleSection}
          toSecondLabel={t("common.jump_to_preview")}
          toFirstLabel={t("common.jump_to_settings")}
        >
          {executeBtn}
        </FixedMobileNav>
      )}
      <div style={s.footer} />
    </div>
  );
}

function rotIcon(deg: number) {
  return deg === 0 ? "⟳" : deg === 90 ? "↻" : deg === 180 ? "↕" : "↺";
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
  sub: {
    fontSize: FS.body,
    color: "var(--c-textSub)",
    maxWidth: 200,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  pageBadge: {
    padding: "3px 10px",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-border)`,
    borderRadius: 11,
    fontSize: FS.small,
    color: "var(--c-textSub)",
    flexShrink: 0,
    whiteSpace: "nowrap" as const,
  },
  changeBadge: {
    padding: "3px 11px",
    background: "var(--c-accentBg)",
    border: `1px solid var(--c-accentBd)`,
    borderRadius: 11,
    fontSize: FS.body,
    color: "var(--c-accent)",
    fontWeight: 600,
    flexShrink: 0,
    whiteSpace: "nowrap" as const,
  },
  body: { flex: 1, display: "flex", overflow: "hidden", minHeight: 0 },
  panel: {
    width: 260,
    flexShrink: 0,
    display: "flex",
    flexDirection: "column",
    minHeight: 0,
    borderRight: `1px solid var(--c-border)`,
  },
  settingsScroll: {
    flex: 1,
    overflowY: "auto",
    padding: "16px",
    display: "flex",
    flexDirection: "column",
    gap: 12,
  },
  actionBar: {
    flexShrink: 0,
    padding: "12px 16px",
    borderTop: `1px solid var(--c-border)`,
    background: "var(--c-bg)",
    paddingBottom: "12px",
  },
  secLabel: {
    fontSize: FS.caption,
    color: "var(--c-textSub)",
    letterSpacing: "0.08em",
    textTransform: "uppercase" as const,
  },
  globalBtns: { display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: 6 },
  globalBtn: {
    display: "flex",
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: 6,
    padding: "6px 8px",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-border)`,
    borderRadius: 8,
    cursor: "pointer",
    fontSize: FS.body,
    color: "var(--c-text)",
    fontFamily: F,
    whiteSpace: "nowrap" as const,
    minWidth: 0,
    transition: "all 0.12s",
  },
  globalBtnOn: {
    borderColor: "var(--c-accent)",
    background: "var(--c-accentBg)",
    color: "var(--c-accent)",
  },
  rotIcon: { fontSize: FS.subtitle },
  hint: { fontSize: FS.small, color: "var(--c-textSub)", lineHeight: 1.6, margin: 0 },
  resetBtn: {
    padding: "9px 0",
    background: "transparent",
    border: `1px solid var(--c-borderHi)`,
    borderRadius: 7,
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },
  fileList: {
    display: "flex",
    flexDirection: "column",
    gap: 3,
    maxHeight: 320,
    overflowY: "auto",
    minHeight: 100,
  },
  fileItem: {
    display: "flex",
    alignItems: "center",
    gap: 8,
    padding: "7px 8px",
    background: "transparent",
    border: `1px solid transparent`,
    borderRadius: 6,
    cursor: "pointer",
    fontFamily: F,
    textAlign: "left" as const,
    transition: "all 0.1s",
  },
  fileItemOn: { background: "var(--c-accentBg)", borderColor: "var(--c-accentBd)" },
  fileThumb: {
    width: 44,
    maxHeight: 62,
    objectFit: "contain" as const,
    borderRadius: 3,
    flexShrink: 0,
    background: "var(--c-bg)",
  },
  fileThumbPh: {
    width: 44,
    height: 62,
    background: "var(--c-border)",
    borderRadius: 3,
    flexShrink: 0,
  },
  fileItemInfo: { flex: 1, display: "flex", flexDirection: "column", gap: 2, minWidth: 0 },
  fileItemName: {
    fontSize: FS.caption,
    color: "var(--c-text)",
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  fileItemMeta: { fontSize: FS.caption, color: "var(--c-textSub)" },
  dirRow: { display: "flex", gap: 6 },
  dirPath: {
    flex: 1,
    padding: "7px 9px",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-border)`,
    borderRadius: 6,
    color: "var(--c-textSub)",
    fontSize: FS.small,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  dirPickBtn: {
    padding: "7px 12px",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-borderHi)`,
    borderRadius: 6,
    color: "var(--c-text)",
    cursor: "pointer",
    fontSize: FS.small,
    fontFamily: F,
    flexShrink: 0,
  },
  grid: {
    overflow: "visible",
    padding: 14,
    display: "flex",
    flexWrap: "wrap" as const,
    gap: 10,
    alignContent: "flex-start",
  },
  pageCard: {
    display: "flex",
    flexDirection: "column",
    background: "var(--c-bgCard)",
    border: `1px solid var(--c-border)`,
    borderRadius: 9,
    overflow: "hidden",
    transition: "all 0.15s",
  },
  pageCardChanged: { borderColor: "var(--c-accentBd)", background: "var(--c-accentBg)" },
  pageCardDimmed: { opacity: 0.4 },
  pageImgWrap: {
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-bg)",
  },
  pageCardBottom: {
    display: "flex",
    alignItems: "center",
    gap: 4,
    padding: "6px 8px",
    borderTop: `1px solid var(--c-border)`,
  },
  pageNum: { fontSize: FS.caption, color: "var(--c-textDim)" },
  rotBadge: {
    fontSize: FS.caption,
    padding: "1px 6px",
    background: "var(--c-accentBg)",
    border: `1px solid var(--c-accentBd)`,
    borderRadius: 9,
    color: "var(--c-accent)",
  },
  rotateBtns: { display: "flex", gap: 3, marginLeft: "auto" },
  rotBtn: {
    width: 30,
    height: 30,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-bg)",
    border: `1px solid var(--c-borderHi)`,
    borderRadius: 5,
    cursor: "pointer",
    fontSize: 18,
    color: "var(--c-text)",
    fontFamily: F,
  },
  previewPhase: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    justifyContent: "center",
    gap: 14,
    padding: 32,
  },
  previewTitle: { fontSize: 20, fontWeight: 700, color: "var(--c-text)" },
  previewSub: { fontSize: FS.body, color: "var(--c-textSub)" },
  previewBtns: {
    display: "flex",
    gap: 12,
    flexWrap: "wrap" as const,
    justifyContent: "center",
    marginTop: 8,
  },
  btnMetaEdit: {
    flex: 1,
    padding: "10px 18px",
    background: "var(--c-accentBg)",
    border: `1px solid var(--c-accentBd)`,
    borderRadius: 7,
    color: "var(--c-accent)",
    fontWeight: 700,
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },
  btnBack2: {
    padding: "8px 20px",
    background: "transparent",
    border: `1px solid var(--c-border)`,
    borderRadius: 7,
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },
  resultBody: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    justifyContent: "center",
    gap: 14,
    minHeight: 0,
    overflow: "hidden",
  },
  resultIcon: { fontSize: 56, color: "var(--c-accent)" },
  resultStat: { fontSize: 20, fontWeight: 700, color: "var(--c-text)" },
  resultDir: { fontSize: FS.small, color: "var(--c-textSub)" },
  batchProgress: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    justifyContent: "center",
    gap: 16,
    padding: 32,
    minHeight: 0,
    overflow: "hidden",
  },
  bpTitle: { fontSize: FS.subtitle, fontWeight: 700, color: "var(--c-text)", flexShrink: 0 },
  bpBarWrap: {
    width: "100%",
    maxWidth: 440,
    height: 8,
    background: "var(--c-border)",
    borderRadius: 4,
    overflow: "hidden",
    flexShrink: 0,
  },
  bpBar: {
    height: "100%",
    background: "var(--c-accent)",
    borderRadius: 4,
    transition: "width 0.3s",
  },
  bpCurrent: {
    fontSize: FS.body,
    color: "var(--c-textSub)",
    maxWidth: 280,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
    flexShrink: 0,
  },
  bpLog: {
    // 進捗のファイル名との間を少し空け、ログの表示開始位置を下げる
    marginTop: 8,
    width: "100%",
    maxWidth: 480,
    display: "flex",
    flexDirection: "column",
    gap: 5,
    maxHeight: 360,
    overflowY: "auto",
  },
  bpRow: {
    display: "flex",
    alignItems: "baseline",
    flexWrap: "wrap" as const,
    gap: "2px 8px",
    padding: "6px 10px",
    background: "var(--c-bgCard)",
    borderRadius: 6,
    border: `1px solid var(--c-border)`,
    flexShrink: 0,
  },
  bpFile: {
    fontSize: FS.caption,
    color: "var(--c-textDim)",
    wordBreak: "break-all" as const,
  },
  bpMeta: {
    fontSize: FS.small,
    fontWeight: 700,
    color: "var(--c-text)",
    wordBreak: "break-all" as const,
  },
  batchFileSelector: {
    padding: "8px 16px",
    borderBottom: "1px solid var(--c-border)",
    background: "var(--c-bgCard)",
    maxHeight: 140,
    overflowY: "hidden",
  },
  batchFileListHorizontal: {
    display: "flex",
    flexDirection: "row",
    gap: 12,
    overflowX: "auto",
    paddingBottom: 8,
    scrollBehavior: "smooth",
  },
  batchFileCard: {
    minWidth: 140,
    width: 140,
    padding: 8,
    background: "var(--c-bg)",
    border: "1px solid var(--c-border)",
    borderRadius: 8,
    cursor: "pointer",
    textAlign: "center",
    transition: "all 0.15s",
  },
  batchFileCardActive: {
    borderColor: "var(--c-accent)",
    background: "var(--c-accentBg)",
    boxShadow: "0 0 0 3px var(--c-accentShadow)",
  },
  batchCardThumb: {
    width: "100%",
    height: 80,
    objectFit: "contain",
    borderRadius: 4,
    marginBottom: 6,
  },
  batchCardThumbPh: {
    width: "100%",
    height: 80,
    background: "var(--c-border)",
    borderRadius: 4,
    marginBottom: 6,
  },
  batchCardName: {
    fontSize: FS.small,
    fontWeight: 600,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  batchCardMeta: {
    fontSize: FS.caption,
    color: "var(--c-textSub)",
  },
  rightArea: {
    flex: 1,
    // 一括回転＋プレビューをまとめてスクロールさせる対象
    overflowY: "auto",
    minHeight: 0,
  },
  globalBtnsWrapper: {
    padding: "8px 16px",
    borderBottom: "1px solid var(--c-border)",
    background: "var(--c-bgCard)",
    display: "flex",
    flexDirection: "column",
    gap: 8,
  },
  footer: {
    display: "flex",
    justifyContent: "flex-end",
    flexShrink: 0,
    paddingBottom: "var(--page-safe-bottom)",
  },
};
