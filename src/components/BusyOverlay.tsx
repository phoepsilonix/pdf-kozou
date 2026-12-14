// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/BusyOverlay.tsx
//
// ファイルの読み込み・変換 (SVG の変換、大きなファイルなど) に時間がかかるとき、
// 画面の中央にスピナーを出す。進行中の処理の記録は store/useBusyStore.ts。
//
// - 処理ごとに決めた時間 (store の BUSY_DELAY_*_MS) を超えたときだけ出す (速い処理でちらつかせない)
// - 操作は妨げない (pointer-events: none)。スピナーは共通の Spinner で、長引くと音声でも知らせる
// - 同時に複数あるときは、最後に始まったものを表示し、残りの件数を添える

import { useEffect, useReducer } from "react";
import { useI18n } from "../lib/i18n";
import { dueItems, nextDueIn, useBusyStore } from "../store/useBusyStore";
import { Spinner } from "./common";

export function BusyOverlay() {
  const { t } = useI18n();
  const items = useBusyStore((s) => s.items);
  const [, rerender] = useReducer((n: number) => n + 1, 0);

  // まだ対象になっていない処理のうち、いちばん早いものが対象になる時刻に、描き直す
  useEffect(() => {
    const wait = nextDueIn(items, Date.now());
    if (wait === null) return;
    const timer = setTimeout(rerender, wait + 5);
    return () => clearTimeout(timer);
  }, [items]);

  const due = dueItems(items, Date.now());
  const last = due[due.length - 1];
  if (!last) return null;

  const rest = due.length - 1;
  const label =
    t(last.key, last.vars) + (rest > 0 ? ` ${t("busy.more", { n: String(rest) })}` : "");

  return (
    <div
      role="status"
      aria-live="polite"
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 9998,
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        background: "rgba(0,0,0,0.25)",
        pointerEvents: "none",
      }}
    >
      <div
        style={{
          padding: "20px 28px",
          maxWidth: "min(420px, calc(100vw - 48px))",
          borderRadius: 12,
          background: "var(--c-bg)",
          border: "1px solid var(--c-border)",
          boxShadow: "0 4px 24px rgba(0,0,0,0.4)",
          wordBreak: "break-all",
          textAlign: "center",
        }}
      >
        <Spinner compact label={label} />
      </div>
    </div>
  );
}
