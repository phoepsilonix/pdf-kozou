// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/PageZoomModal.tsx
//
// サムネイルのページを、大きなプレビューで確認するためのモーダル。
// 結合プレビュー・ページ並び替えの一覧から開く。
//
// - 一覧のサムネイル(60〜80dpi)よりずっと高い解像度で、対象ページだけを描画し直す。
// - ← → キー・前後ボタンで、一覧の並び順どおりにページ移動できる。
// - Escape・背景クリック・閉じるボタンで閉じる。
//   開いている間のキー操作はここで受け止め、後ろの画面のショートカットへは渡さない。
// - 画像の取得に失敗したときは、その旨を表示して閉じずにいられるようにする
//   (他のページへ移動すれば表示できることがある)。

import { useEffect, useRef, useState } from "react";
import { useI18n } from "../lib/i18n";
import { renderPage } from "../lib/tauri";
import { F } from "../lib/theme";
import { FS } from "../lib/typography";

/** 拡大表示するページ1枚ぶんの情報 */
export interface ZoomPage {
  /** 描画元の PDF のパス */
  path: string;
  /** 0始まりのページ位置 */
  page: number;
  /** 見出し (例: 「3. 資料.pdf — 元2p」) */
  caption: string;
}

interface Props {
  /** 移動の対象にするページの並び */
  pages: ZoomPage[];
  /** 今開いているページの、`pages` 内の位置 */
  index: number;
  onIndexChange: (index: number) => void;
  onClose: () => void;
  layout?: { layoutW?: number; layoutH?: number; layoutEm?: number };
}

/** 拡大表示の解像度。A4 で約 1240×1750px。サムネイルより十分に細かく、描画も重くない値 */
const ZOOM_DPI = 144;
/** 描画結果を覚えておく枚数（前後へ行き来するときに描画し直さないため） */
const CACHE_LIMIT = 6;

export function PageZoomModal({ pages, index, onIndexChange, onClose, layout }: Props) {
  const { t } = useI18n();
  const cache = useRef<Map<string, string>>(new Map());
  const closeRef = useRef<HTMLButtonElement>(null);
  const [b64, setB64] = useState<string | undefined>(undefined);
  const [failed, setFailed] = useState(false);

  const total = pages.length;
  const cur = pages[index];
  const hasPrev = index > 0;
  const hasNext = index < total - 1;

  const curPath = cur?.path;
  const curPage = cur?.page;
  const layoutW = layout?.layoutW;
  const layoutH = layout?.layoutH;
  const layoutEm = layout?.layoutEm;

  // 開いたら閉じるボタンへフォーカス（autoFocus 属性は使わない）
  useEffect(() => {
    closeRef.current?.focus();
  }, []);

  // 対象ページを高解像度で描画する
  useEffect(() => {
    if (curPath === undefined || curPage === undefined) return;
    const key = `${curPath}#${curPage}#${layoutW}/${layoutH}/${layoutEm}`;
    const hit = cache.current.get(key);
    if (hit !== undefined) {
      setB64(hit);
      setFailed(false);
      return;
    }
    let cancelled = false;
    setB64(undefined);
    setFailed(false);
    renderPage(curPath, curPage, ZOOM_DPI, { layoutW, layoutH, layoutEm })
      .then((img) => {
        if (cancelled) return;
        cache.current.set(key, img);
        // 古いものから捨てる（Map は挿入順を保つ）
        while (cache.current.size > CACHE_LIMIT) {
          const oldest = cache.current.keys().next().value;
          if (oldest === undefined) break;
          cache.current.delete(oldest);
        }
        setB64(img);
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [curPath, curPage, layoutW, layoutH, layoutEm]);

  // キー操作: 後ろの画面のショートカット(Escape で編集へ戻る等)へ渡さないよう、
  // キャプチャ段階で受け止める。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        onClose();
      } else if (e.key === "ArrowLeft" && hasPrev) {
        e.preventDefault();
        e.stopImmediatePropagation();
        onIndexChange(index - 1);
      } else if (e.key === "ArrowRight" && hasNext) {
        e.preventDefault();
        e.stopImmediatePropagation();
        onIndexChange(index + 1);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [index, hasPrev, hasNext, onIndexChange, onClose]);

  if (!cur) return null;

  const position = t("zoom.position", { current: String(index + 1), total: String(total) });

  return (
    <>
      <button
        type="button"
        style={s.overlay}
        onClick={onClose}
        tabIndex={-1}
        aria-label={t("zoom.close")}
      />
      <div role="dialog" aria-modal="true" aria-label={t("zoom.title")} style={s.modal}>
        <div style={s.header}>
          <span style={s.caption}>{cur.caption}</span>
          <span style={s.position} aria-live="polite">
            {position}
          </span>
          <button
            ref={closeRef}
            type="button"
            style={s.closeBtn}
            onClick={onClose}
            aria-label={t("zoom.close")}
            title={t("zoom.close")}
          >
            ✕
          </button>
        </div>

        <div style={s.stage}>
          <button
            type="button"
            style={{ ...s.navBtn, ...(hasPrev ? {} : s.navBtnOff) }}
            onClick={() => onIndexChange(index - 1)}
            disabled={!hasPrev}
            aria-label={t("zoom.prev")}
            title={t("zoom.prev")}
          >
            ◀
          </button>
          <div style={s.imageWrap}>
            {b64 ? (
              <img
                src={`data:image/jpeg;base64,${b64}`}
                alt={cur.caption}
                style={s.image}
                draggable={false}
              />
            ) : (
              <span style={s.status}>{failed ? t("zoom.failed") : t("zoom.loading")}</span>
            )}
          </div>
          <button
            type="button"
            style={{ ...s.navBtn, ...(hasNext ? {} : s.navBtnOff) }}
            onClick={() => onIndexChange(index + 1)}
            disabled={!hasNext}
            aria-label={t("zoom.next")}
            title={t("zoom.next")}
          >
            ▶
          </button>
        </div>

        <div style={s.footer}>{t("zoom.hint")}</div>
      </div>
    </>
  );
}

// ── スタイル ───────────────────────────────────────────────────────────────

const s: Record<string, React.CSSProperties> = {
  // 他のモーダル(確認・保存名: 300 台)より下に置く
  overlay: {
    position: "fixed",
    inset: 0,
    background: "rgba(0,0,0,0.65)",
    border: "none",
    padding: 0,
    cursor: "default",
    zIndex: 250,
  },
  modal: {
    position: "fixed",
    top: "50%",
    left: "50%",
    transform: "translate(-50%, -50%)",
    zIndex: 251,
    // vw/vh は #root の zoom の影響を受けず、UI拡大時に見た目上はみ出すため、
    // position:fixed の包含ブロック（=ズーム補正済みビューポート）基準の % を使う。
    width: "min(960px, 96%)",
    height: "94%",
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
    gap: 12,
    padding: "10px 14px",
    borderBottom: "1px solid var(--c-border)",
    flexShrink: 0,
  },
  caption: {
    flex: 1,
    minWidth: 0,
    fontSize: FS.label,
    fontWeight: 700,
    color: "var(--c-text)",
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  position: { fontSize: FS.label, color: "var(--c-textSub)", flexShrink: 0 },
  closeBtn: {
    width: 32,
    height: 32,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "transparent",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 7,
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
    flexShrink: 0,
  },
  stage: {
    flex: 1,
    minHeight: 0,
    display: "flex",
    alignItems: "stretch",
    gap: 8,
    padding: 10,
    background: "var(--c-bg)",
  },
  imageWrap: {
    flex: 1,
    minWidth: 0,
    minHeight: 0,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
  },
  image: {
    maxWidth: "100%",
    maxHeight: "100%",
    objectFit: "contain",
    background: "#ffffff",
    boxShadow: "0 2px 14px rgba(0,0,0,0.35)",
    userSelect: "none",
  },
  status: { fontSize: FS.body, color: "var(--c-textDim)" },
  navBtn: {
    width: 40,
    alignSelf: "center",
    height: 64,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-bgCard)",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 8,
    color: "var(--c-text)",
    cursor: "pointer",
    fontSize: FS.subtitle,
    fontFamily: F,
    flexShrink: 0,
  },
  navBtnOff: { opacity: 0.3, cursor: "not-allowed" },
  footer: {
    padding: "8px 14px",
    borderTop: "1px solid var(--c-border)",
    fontSize: FS.caption,
    color: "var(--c-textDim)",
    textAlign: "center",
    flexShrink: 0,
  },
};
