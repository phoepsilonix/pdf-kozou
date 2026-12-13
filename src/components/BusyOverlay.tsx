// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/BusyOverlay.tsx
//
// ファイルの読み込み・変換 (SVG の変換、大きなファイルなど) に時間がかかるとき、
// 画面の中央にスピナーを出す。進行中の処理の記録は store/useBusyStore.ts。
//
// - 処理が BUSY_DELAY_MS を超えたときだけ出す (速い処理でちらつかせない)
// - 操作は妨げない (pointer-events: none)。スピナーは共通の Spinner で、長引くと音声でも知らせる
// - 同時に複数あるときは、最後に始まったものを表示し、残りの件数を添える

import { useDelayedFlag } from "../hooks/useDelayedFlag";
import { useI18n } from "../lib/i18n";
import { useBusyStore } from "../store/useBusyStore";
import { Spinner } from "./common";

/** この時間を超えて処理が続いたら、スピナーを出す (ms) */
export const BUSY_DELAY_MS = 400;

export function BusyOverlay() {
  const { t } = useI18n();
  const items = useBusyStore((s) => s.items);
  const show = useDelayedFlag(items.length > 0, BUSY_DELAY_MS);
  const last = items[items.length - 1];
  if (!show || !last) return null;

  const rest = items.length - 1;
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
