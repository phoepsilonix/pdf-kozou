// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/DiagLogModal.tsx
// 診断ログの表示画面。ファイル取り込み・重複判定などの記録を新しいものが下になる順に出し、
// 更新・全コピー・クリアができる。不具合の報告に、そのまま貼り付けて使える。

import { useCallback, useEffect, useRef, useState } from "react";
import {
  clearDiagLog,
  type DiagEntry,
  formatDiagEntry,
  formatDiagLog,
  getDiagLog,
} from "../lib/diagLog";
import { useI18n } from "../lib/i18n";
import { F } from "../lib/theme";
import { FS } from "../lib/typography";
import { useDiagLogStore } from "../store/useDiagLogStore";

export function DiagLogModal() {
  const open = useDiagLogStore((s) => s.open);
  const hide = useDiagLogStore((s) => s.hide);
  const { t } = useI18n();
  const [entries, setEntries] = useState<DiagEntry[]>([]);
  const [copied, setCopied] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);

  const reload = useCallback(async () => {
    setEntries(await getDiagLog().catch(() => []));
  }, []);

  // 開いたとき・更新したときに読み込み、いちばん下（最新）までスクロールする
  useEffect(() => {
    if (open) void reload();
  }, [open, reload]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: 行が増えたときだけ最下部へ送る
  useEffect(() => {
    const el = bodyRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [entries]);

  if (!open) return null;

  const copyAll = () => {
    navigator.clipboard
      .writeText(formatDiagLog(entries))
      .then(() => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      })
      .catch(() => {});
  };
  const clear = () => {
    void clearDiagLog()
      .catch(() => {})
      .then(reload);
  };

  return (
    <>
      <div style={s.overlay} onClick={hide} aria-hidden />
      <div role="dialog" aria-modal="true" aria-label={t("diag_log.title")} style={s.modal}>
        <div style={s.header}>
          <span style={s.headerTitle}>{t("diag_log.title")}</span>
          <button type="button" style={s.closeBtn} onClick={hide} aria-label={t("diag_log.close")}>
            ✕
          </button>
        </div>
        <div style={s.hint}>{t("diag_log.hint")}</div>
        <div style={s.actions}>
          <button type="button" style={s.btn} onClick={() => void reload()}>
            {t("diag_log.refresh")}
          </button>
          <button type="button" style={s.btn} onClick={copyAll} disabled={entries.length === 0}>
            {copied ? t("diag_log.copied") : t("diag_log.copy_all")}
          </button>
          <button type="button" style={s.btn} onClick={clear} disabled={entries.length === 0}>
            {t("diag_log.clear")}
          </button>
        </div>
        <div ref={bodyRef} style={s.body}>
          {entries.length === 0 ? (
            <div style={s.empty}>{t("diag_log.empty")}</div>
          ) : (
            entries.map((e, i) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: 追記のみのログで、並べ替えや途中の削除は無い(同じ時刻・内容の行もあるので位置をキーにする)
              <div key={`${e.ms}-${i}`} style={s.line}>
                {formatDiagEntry(e)}
              </div>
            ))
          )}
        </div>
      </div>
    </>
  );
}

// ── スタイル ───────────────────────────────────────────────────────────────

const s: Record<string, React.CSSProperties> = {
  overlay: { position: "fixed", inset: 0, background: "rgba(0,0,0,0.5)", zIndex: 300 },
  modal: {
    position: "fixed",
    top: "50%",
    left: "50%",
    transform: "translate(-50%, -50%)",
    zIndex: 301,
    width: "min(640px, 94vw)",
    height: "min(80vh, 640px)",
    display: "flex",
    flexDirection: "column",
    background: "var(--c-bgCard)",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 12,
    boxShadow: "0 8px 40px rgba(0,0,0,0.5)",
    fontFamily: F,
    overflow: "hidden",
    boxSizing: "border-box",
  },
  header: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    padding: "12px 16px",
    borderBottom: "1px solid var(--c-border)",
    flexShrink: 0,
  },
  headerTitle: { fontSize: FS.subtitle, fontWeight: 700, color: "var(--c-text)" },
  closeBtn: {
    background: "transparent",
    border: "none",
    color: "var(--c-textSub)",
    fontSize: FS.subtitle,
    cursor: "pointer",
    padding: "4px 8px",
  },
  hint: {
    padding: "8px 16px 0",
    fontSize: FS.caption,
    color: "var(--c-textDim)",
    lineHeight: 1.5,
    flexShrink: 0,
  },
  actions: { display: "flex", flexWrap: "wrap", gap: 8, padding: "10px 16px", flexShrink: 0 },
  btn: {
    padding: "6px 12px",
    borderRadius: 7,
    border: "1px solid var(--c-borderHi)",
    background: "var(--c-bg)",
    color: "var(--c-text)",
    fontSize: FS.small,
    fontFamily: F,
    cursor: "pointer",
  },
  body: {
    flex: 1,
    minHeight: 0,
    overflowY: "auto",
    padding: "4px 16px 16px",
    userSelect: "text",
    WebkitUserSelect: "text",
  },
  line: {
    fontFamily: "ui-monospace, Menlo, monospace",
    fontSize: FS.caption,
    color: "var(--c-text)",
    lineHeight: 1.5,
    whiteSpace: "pre-wrap",
    wordBreak: "break-all",
    borderBottom: "1px solid var(--c-border)",
    padding: "3px 0",
  },
  empty: { fontSize: FS.small, color: "var(--c-textDim)", padding: "16px 0" },
};
