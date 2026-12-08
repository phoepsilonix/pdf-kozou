// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/displayProbe.ts
// 表示環境の診断。iPhone と Android で文字の大きさが違って見える原因を、実機のログから
// 切り分けるために、起動時に診断ログへ書く (lib/diagLog.ts)。

import { getUiScale } from "./uiScale";

/**
 * WebView が文字を何倍に拡大しているか (OS のフォントサイズ設定の影響) を実測する。
 * 1.00 = 拡大なし。測れなかったときは null。
 *
 * 同じフォント指定の同じ文字列の幅を、DOM (拡大の影響を受ける) と
 * canvas (受けない) で測って、その比を返す。フォントの種類によらず比べられる。
 * #root の zoom (表示サイズ設定) の影響を避けるため、#root の外 (body) で測る。
 */
export function measureTextZoom(): number | null {
  try {
    const font = "100px sans-serif";
    const text = "MMMMMMMMMM";
    const span = document.createElement("span");
    span.textContent = text;
    span.style.cssText = `position:absolute;left:-9999px;top:0;visibility:hidden;white-space:nowrap;font:${font}`;
    document.body.appendChild(span);
    const domWidth = span.getBoundingClientRect().width;
    span.remove();
    const ctx = document.createElement("canvas").getContext("2d");
    if (!ctx) return null;
    ctx.font = font;
    const canvasWidth = ctx.measureText(text).width;
    if (!(canvasWidth > 0) || !(domWidth > 0)) return null;
    return domWidth / canvasWidth;
  } catch {
    return null;
  }
}

/** env(safe-area-inset-bottom) が実際に何 px として解決されるかを測る(測れなければ null)。 */
export function measureSafeBottom(): number | null {
  try {
    const el = document.createElement("div");
    el.style.cssText =
      "position:absolute;left:-9999px;top:0;visibility:hidden;padding-bottom:env(safe-area-inset-bottom)";
    document.body.appendChild(el);
    const px = Number.parseFloat(getComputedStyle(el).paddingBottom);
    el.remove();
    return Number.isFinite(px) ? px : null;
  } catch {
    return null;
  }
}

/** 画面の大きさ・倍率・WebView の文字倍率・UA を、診断ログへ1行で書く。 */
export function logDisplayEnvironment(log: (msg: string) => void): void {
  const zoom = measureTextZoom();
  const safeBottom = measureSafeBottom();
  const vv = window.visualViewport;
  const root = document.getElementById("root");
  const rootRect = root?.getBoundingClientRect();
  log(
    `表示環境: 画面=${window.innerWidth}x${window.innerHeight}px dpr=${window.devicePixelRatio} ` +
      `表示サイズ設定=${Math.round(getUiScale() * 100)}% ` +
      `WebViewの文字倍率(実測)=${zoom === null ? "不明" : zoom.toFixed(2)} ` +
      `下端の安全領域=${safeBottom === null ? "不明" : `${safeBottom}px`} ` +
      `visualViewport=${vv ? `${Math.round(vv.width)}x${Math.round(vv.height)}px` : "不明"} ` +
      `#root=${rootRect ? `${Math.round(rootRect.width)}x${Math.round(rootRect.height)}px` : "不明"} ` +
      `UA=${navigator.userAgent}`,
  );
}
