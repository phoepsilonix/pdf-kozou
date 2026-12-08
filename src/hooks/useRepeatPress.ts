// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/hooks/useRepeatPress.ts
//
// [−]/[＋] ボタンの「長押しで連続して増減」を実現するフック。
//
// - 押した瞬間に 1 回実行し、少し待ってから繰り返す。押し続けるほど間隔が短くなる。
// - 指/マウスを離したとき、ポインタがキャンセルされたとき、ボタンが無効化されて
//   イベントが届かなくなったとき(上限・下限に達した場合など)に備えて、停止の合図は
//   ボタン自身ではなく window の pointerup / pointercancel で受ける。
// - キーボード操作(Enter/Space)は click(detail === 0)で 1 回だけ実行する。
//   マウス/タッチの click は pointerdown で処理済みなので無視する(二重実行防止)。
// - Android の長押しで出るコンテキストメニュー・テキスト選択を抑える。

import { useCallback, useEffect, useRef } from "react";

const REPEAT_DELAY_MS = 400; // 押してから連続実行を始めるまで
const REPEAT_START_MS = 140; // 連続実行の最初の間隔
const REPEAT_MIN_MS = 60; // 連続実行の最短間隔
const REPEAT_ACCEL_MS = 8; // 1回実行するごとに縮める間隔

/** 長押しボタンに付けるスタイル(スクロール開始による pointercancel と文字選択を防ぐ) */
export const repeatPressStyle: React.CSSProperties = {
  touchAction: "none",
  userSelect: "none",
  WebkitUserSelect: "none",
  WebkitTouchCallout: "none",
} as React.CSSProperties;

export interface RepeatPressHandlers {
  onPointerDown: (e: React.PointerEvent<HTMLElement>) => void;
  onClick: (e: React.MouseEvent<HTMLElement>) => void;
  onContextMenu: (e: React.MouseEvent<HTMLElement>) => void;
}

export function useRepeatPress(step: () => void): RepeatPressHandlers {
  const stepRef = useRef(step);
  stepRef.current = step;
  const timerRef = useRef<number | null>(null);
  const stopRef = useRef<(() => void) | null>(null);

  const stop = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    stopRef.current?.();
    stopRef.current = null;
  }, []);

  // アンマウント時に確実に止める
  useEffect(() => stop, [stop]);

  const onPointerDown = useCallback(
    (e: React.PointerEvent<HTMLElement>) => {
      if (e.pointerType === "mouse" && e.button !== 0) return;
      if ((e.currentTarget as HTMLButtonElement).disabled) return;
      stop();

      stepRef.current();

      let interval = REPEAT_START_MS;
      const tick = () => {
        stepRef.current();
        interval = Math.max(REPEAT_MIN_MS, interval - REPEAT_ACCEL_MS);
        timerRef.current = window.setTimeout(tick, interval);
      };
      timerRef.current = window.setTimeout(tick, REPEAT_DELAY_MS);

      const end = () => stop();
      window.addEventListener("pointerup", end);
      window.addEventListener("pointercancel", end);
      window.addEventListener("blur", end);
      stopRef.current = () => {
        window.removeEventListener("pointerup", end);
        window.removeEventListener("pointercancel", end);
        window.removeEventListener("blur", end);
      };
    },
    [stop],
  );

  const onClick = useCallback((e: React.MouseEvent<HTMLElement>) => {
    // detail === 0 はキーボード(Enter/Space)による click。
    if (e.detail === 0) stepRef.current();
  }, []);

  const onContextMenu = useCallback((e: React.MouseEvent<HTMLElement>) => {
    e.preventDefault();
  }, []);

  return { onPointerDown, onClick, onContextMenu };
}
