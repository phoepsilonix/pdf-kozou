// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/HintPopup.tsx
//
// 操作のヒント文を常時表示せず、「?」ボタンで開くポップアップにまとめる。
// スマホなど狭い画面で説明文が場所を取りすぎないようにするためのもの。
// - 「?」を押すたびに開閉 / 外側のタップ・Esc・スクロール・回転で閉じる
// - ポップアップは画面(viewport)基準で配置し、折り返しでボタンが右端にあっても
//   画面の外にはみ出さない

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
  const btnRef = useRef<HTMLButtonElement>(null);
  const [pos, setPos] = useState<{ top: number; left: number; width: number }>({
    top: 0,
    left: 8,
    width: 280,
  });

  const toggle = () => {
    if (!open && btnRef.current) {
      const r = btnRef.current.getBoundingClientRect();
      const vw = window.innerWidth;
      const width = Math.min(320, vw - 16);
      // ボタンの左端に揃え、右端が画面外に出るなら左へ寄せる
      const left = Math.max(8, Math.min(r.left, vw - width - 8));
      setPos({ top: r.bottom + 6, left, width });
    }
    setOpen((v) => !v);
  };

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    const onClose = () => setOpen(false);
    document.addEventListener("keydown", onKey);
    window.addEventListener("resize", onClose);
    window.addEventListener("scroll", onClose, true);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onClose);
      window.removeEventListener("scroll", onClose, true);
    };
  }, [open]);

  return (
    <span ref={wrapRef} style={st.wrap}>
      <button
        ref={btnRef}
        type="button"
        style={{ ...st.btn, ...(open ? st.btnOpen : {}) }}
        aria-label={t("common.hint_btn")}
        aria-expanded={open}
        onClick={toggle}
      >
        ?
      </button>
      {open && (
        <div role="note" style={{ ...st.pop, ...pos }}>
          {text}
        </div>
      )}
    </span>
  );
}

const st = {
  wrap: { display: "inline-flex" },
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
    position: "fixed",
    zIndex: 30,
    boxSizing: "border-box",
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
