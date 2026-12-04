// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/dragAutoScroll.ts
//
// ドラッグ中、ポインタがスクロール領域の上端・下端に近づいたら、その方向へ自動でスクロールする。
// HTML5 のドラッグ（PC のマウス・タッチの長押しドラッグ）では、ポインタが止まっていても
// dragover が繰り返し発生するので、各要素の onDragOver から呼ぶだけで連続スクロールになる。
// 領域の外（上・下）へはみ出したときは最大速度で進める。

/** 端からこの距離(px)以内に入ると、近いほど速くスクロールする */
const EDGE = 72;
/** 1回の dragover あたりの最大スクロール量(px) */
const MAX_STEP = 22;

export function autoScrollOnDrag(clientY: number, el: HTMLElement | null) {
  if (!el) return;
  const r = el.getBoundingClientRect();
  const intoTop = r.top + EDGE - clientY; // 正なら上端の範囲内（または上にはみ出し）
  const intoBottom = clientY - (r.bottom - EDGE); // 正なら下端の範囲内（または下にはみ出し）
  if (intoTop > 0) {
    el.scrollTop -= Math.min(MAX_STEP, Math.ceil((intoTop / EDGE) * MAX_STEP));
  } else if (intoBottom > 0) {
    el.scrollTop += Math.min(MAX_STEP, Math.ceil((intoBottom / EDGE) * MAX_STEP));
  }
}
