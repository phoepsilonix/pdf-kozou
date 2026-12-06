// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/HintPopup.tsx
//
// 操作のヒント文を常時表示せず、「?」ボタンで開くポップアップにまとめる。
// スマホなど狭い画面で説明文が場所を取りすぎないようにするためのもの。
// - 「?」を押すたびに開閉 / 外側のタップ・Esc で閉じる

import { useEffect, useRef, useState } from "react";
import { useI18n } from "../lib/i18n";
import { F } from "../lib/theme";
import { FS } from "../lib/typography";

interface Props {
  /** ポップアップに表示するヒント文 */
  text: string;
}

export function HintPopup({ text }: Props) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  return (
    <span ref={wrapRef} style={st.wrap}>
      <button
        type="button"
        style={{ ...st.btn, ...(open ? st.btnOpen : {}) }}
        aria-label={t("common.hint_btn")}
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        ?
      </button>
      {open && (
        <div role="note" style={st.pop}>
          {text}
        </div>
      )}
    </span>
  );
}

const st = {
  wrap: { position: "relative", display: "inline-flex" },
  btn: {
    width: 28,
    height: 28,
    padding: 0,
    background: "transparent",
    border: "1px solid var(--c-borderHi)",
    borderRadius: "50%",
    color: "var(--c-textSub)",
    cursor: "pointer",
    fontSize: FS.body,
    fontFamily: F,
    lineHeight: 1,
  },
  btnOpen: { background: "var(--c-bgCard)", color: "var(--c-text)" },
  pop: {
    position: "absolute",
    top: "calc(100% + 6px)",
    left: 0,
    zIndex: 30,
    width: "min(320px, calc(100vw - 32px))",
    padding: "10px 12px",
    background: "var(--c-bgCard)",
    border: "1px solid var(--c-borderHi)",
    borderRadius: 8,
    boxShadow: "0 4px 14px rgba(0,0,0,0.18)",
    color: "var(--c-text)",
    fontSize: FS.caption,
    fontFamily: F,
    lineHeight: 1.6,
  },
} as const satisfies Record<string, React.CSSProperties>;
