// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/MergePageCell.tsx
//
// 結合画面のページ1枚ぶんのカード。ファイルごとの展開パネルと、ページ単位表示の両方で使う。
// - サムネイル（クリックの動作は呼び出し側が決める: 拡大 or 選択）
// - ドラッグ（PC のマウス・タッチの長押し）で並び替えるためのイベント
// - 除外トグル、拡大ボタン（任意）、◀ ▶ 移動ボタン（任意）

import type { DragEvent } from "react";
import { F } from "../lib/theme";
import { FS } from "../lib/typography";
import { ThumbCard } from "./common";

interface DragHandlers {
  onDragStart: (e: DragEvent) => void;
  onDragEnter: (e: DragEvent) => void;
  onDragOver: (e: DragEvent) => void;
  onDragEnd: (e: DragEvent) => void;
}

interface Props {
  b64?: string;
  width: number;
  aspect?: number;
  /** サムネイルの下に出す文字（出力上のページ番号。除外ページは「–」など） */
  label: string;
  /** その下の小さな表示（「元3p」や「2·p3」）。chipColor を指定すると色付きの札にする */
  sublabel?: string;
  chipColor?: string;
  selected: boolean;
  excluded: boolean;
  dragging: boolean;
  drag: DragHandlers;
  onThumb: () => void;
  thumbAria: string;
  /** 指定すると 🔍 拡大ボタンを出す */
  onZoom?: () => void;
  zoomAria?: string;
  onToggleExclude: () => void;
  excludeAria: string;
  /** 指定すると ◀ ▶ ボタンを出す */
  move?: {
    onPrev: () => void;
    onNext: () => void;
    prevDisabled: boolean;
    nextDisabled: boolean;
    prevAria: string;
    nextAria: string;
  };
}

export function MergePageCell(p: Props) {
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: ドラッグ(PCのマウス・タッチの長押し)による並び替え用。キーボード操作は内部のボタンが担う。
    <div
      draggable
      onDragStart={p.drag.onDragStart}
      onDragEnter={p.drag.onDragEnter}
      onDragOver={p.drag.onDragOver}
      onDragEnd={p.drag.onDragEnd}
      // PC: ダブルクリックでも拡大表示（1回目・2回目のクリックで選択が入れ替わるだけで、結果は変わらない）
      onDoubleClick={p.onZoom}
      style={{
        ...s.cell,
        ...(p.dragging ? { opacity: 0.3 } : p.excluded ? { opacity: 0.45 } : {}),
      }}
    >
      <ThumbCard
        b64={p.b64}
        pageNum={0}
        label={p.label}
        width={p.width}
        aspectRatio={p.aspect}
        selected={p.selected}
        onClick={p.onThumb}
        ariaLabel={p.thumbAria}
      />
      {p.sublabel !== undefined && (
        <span
          style={
            p.chipColor
              ? { ...s.chip, background: p.chipColor, color: "#fff" }
              : { ...s.chip, color: "var(--c-accent)" }
          }
        >
          {p.sublabel || "\u00a0"}
        </span>
      )}
      {/* ◀ ▶: 1つ前・1つ後ろへ。ページ数が多くても、操作バーを使わずその場で動かせる */}
      {p.move && (
        <div style={s.row}>
          <button
            type="button"
            style={{ ...s.btn, ...(p.move.prevDisabled ? s.btnOff : {}) }}
            onClick={p.move.onPrev}
            disabled={p.move.prevDisabled}
            aria-label={p.move.prevAria}
            title={p.move.prevAria}
          >
            ◀
          </button>
          <button
            type="button"
            style={{ ...s.btn, ...(p.move.nextDisabled ? s.btnOff : {}) }}
            onClick={p.move.onNext}
            disabled={p.move.nextDisabled}
            aria-label={p.move.nextAria}
            title={p.move.nextAria}
          >
            ▶
          </button>
        </div>
      )}
      <div style={s.row}>
        {p.onZoom && (
          <button
            type="button"
            style={s.btn}
            onClick={p.onZoom}
            aria-label={p.zoomAria}
            title={p.zoomAria}
          >
            🔍
          </button>
        )}
        <button
          type="button"
          style={{ ...s.btn, ...(p.excluded ? s.btnOn : {}) }}
          onClick={p.onToggleExclude}
          aria-pressed={p.excluded}
          aria-label={p.excludeAria}
          title={p.excludeAria}
        >
          {p.excluded ? "↩" : "✕"}
        </button>
      </div>
    </div>
  );
}

const s: Record<string, React.CSSProperties> = {
  cell: {
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    gap: 3,
    cursor: "grab",
    userSelect: "none",
    transition: "opacity 0.1s",
  },
  chip: {
    fontSize: FS.caption,
    padding: "0 6px",
    borderRadius: 8,
    whiteSpace: "nowrap",
  },
  row: { display: "flex", gap: 3 },
  btn: {
    minWidth: 26,
    height: 24,
    padding: "0 4px",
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
  btnOn: { borderColor: "var(--c-err)", color: "var(--c-err)" },
  btnOff: { opacity: 0.35, cursor: "not-allowed" },
};
