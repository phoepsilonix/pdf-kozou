// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/PageSelectionBar.tsx
//
// 結合画面で、選択したページをまとめて動かす・除外するための操作バー。
// ファイルごとのページ展開パネルと、ページ単位表示の両方で同じ見た目・同じ操作で使う。

import { useI18n } from "../lib/i18n";
import type { MoveMode } from "../lib/pageItems";
import { F } from "../lib/theme";
import { FS } from "../lib/typography";

interface Props {
  /** 選択中のページ数（この操作バーの対象範囲での数） */
  count: number;
  /** 「指定のページの後ろへ」の移動先をタップで選んでいる最中か */
  picking: boolean;
  onMove: (mode: MoveMode) => void;
  onPick: () => void;
  onExclude: () => void;
  onSelectAll: () => void;
  onClear: () => void;
  /** 親のスクロール領域の下端に貼り付ける（長いパネルでも見えるように） */
  sticky?: boolean;
}

export function PageSelectionBar(p: Props) {
  const { t } = useI18n();
  const has = p.count > 0;

  const btn = (
    label: string,
    aria: string,
    onClick: () => void,
    opts: { disabled?: boolean; on?: boolean } = {},
  ) => (
    <button
      type="button"
      style={{
        ...s.btn,
        ...(opts.on ? s.btnOn : {}),
        ...(opts.disabled ? s.btnOff : {}),
      }}
      disabled={opts.disabled}
      aria-pressed={opts.on}
      aria-label={aria}
      title={aria}
      onClick={onClick}
    >
      {label}
    </button>
  );

  return (
    <div
      role="toolbar"
      aria-label={t("merge.sel_bar")}
      style={{ ...s.bar, ...(p.sticky ? s.sticky : {}) }}
    >
      <span style={s.count} aria-live="polite">
        {p.picking ? t("merge.sel_pick_hint") : t("merge.sel_count", { count: String(p.count) })}
      </span>
      <div style={s.btns}>
        {btn("⤒", t("merge.sel_front"), () => p.onMove("front"), { disabled: !has })}
        {btn("◀", t("merge.sel_earlier"), () => p.onMove("earlier"), { disabled: !has })}
        {btn("▶", t("merge.sel_later"), () => p.onMove("later"), { disabled: !has })}
        {btn("⤓", t("merge.sel_back"), () => p.onMove("back"), { disabled: !has })}
        {btn("⇢", t("merge.sel_pick"), p.onPick, { disabled: !has, on: p.picking })}
        {btn("✕/↩", t("merge.sel_exclude"), p.onExclude, { disabled: !has })}
        {btn("☑", t("merge.sel_all"), p.onSelectAll)}
        {btn("☐", t("merge.sel_none"), p.onClear, { disabled: !has })}
      </div>
    </div>
  );
}

const s: Record<string, React.CSSProperties> = {
  bar: {
    flexShrink: 0,
    display: "flex",
    alignItems: "center",
    flexWrap: "wrap",
    gap: 6,
    padding: "6px 8px",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 9,
    background: "var(--c-bgCard)",
  },
  sticky: { position: "sticky", bottom: 0, zIndex: 5, boxShadow: "0 -2px 8px rgba(0,0,0,0.25)" },
  count: { fontSize: FS.caption, color: "var(--c-textSub)", flex: "1 1 120px", minWidth: 0 },
  btns: { display: "flex", flexWrap: "wrap", gap: 5 },
  btn: {
    minWidth: 38,
    height: 32,
    padding: "0 8px",
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: "var(--c-bg)",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 7,
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
  },
  btnOn: {
    borderColor: "var(--c-accent)",
    color: "var(--c-accent)",
    background: "var(--c-accentBg)",
  },
  btnOff: { opacity: 0.35, cursor: "not-allowed" },
};
