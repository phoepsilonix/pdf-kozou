// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/touchDragDrop.ts
//
// Android の WebView で、`draggable` な要素を「長押ししてドラッグ」で並べ替えられるようにする。
//
// 並べ替えは HTML5 のドラッグ&ドロップ (draggable / onDragStart / onDragOver / onDrop) で
// 実装している。iPhone の WKWebView はタッチの長押しでこれを起動するが、Android の WebView は
// タッチからは起動しないため、並べ替えができなかった。
// ここでは、タッチの長押しを検出して、同じ名前のイベント (dragstart → dragenter → dragover →
// drop → dragend) を、本物の DataTransfer 付きで発行する。既存の各画面のハンドラは
// 変えずに、そのまま動く。
//
// 動き:
//   1. 指を置いて、一定時間 (既定 350ms) ほぼ動かさない → ドラッグ開始 (dragstart)
//      その前に指が動いたら、スクロールとみなして何もしない
//   2. 指に追従する半透明のコピー (ghost) を出し、指の下の要素へ dragenter / dragleave / dragover
//   3. 指を離す → dragover が許可されていれば drop、最後に dragend
//
// iPhone・デスクトップには入れない (呼び出し側が Android のときだけ呼ぶ)。

export interface TouchDragOptions {
  /** 長押しとみなす時間 (ミリ秒) */
  longPressMs?: number;
  /** 長押しの判定中に、これ以上動いたらスクロールとみなす距離 (px) */
  moveTolerancePx?: number;
  /** 診断ログ。開始・終了などの要点を渡す */
  log?: (msg: string) => void;
  /** 画面全体の表示倍率 (#root の zoom)。ghost の大きさをそろえる */
  getScale?: () => number;
}

const DEFAULT_LONG_PRESS_MS = 350;
const DEFAULT_MOVE_TOLERANCE_PX = 10;
/** 指が止まっていても dragover を出し続ける間隔 (本物のドラッグと同じく定期的に出す) */
const OVER_INTERVAL_MS = 80;

/** Android の WebView か (Tauri の Android も同じ UA に "Android" を含む) */
export function isAndroidWebView(): boolean {
  return typeof navigator !== "undefined" && /Android/i.test(navigator.userAgent);
}

type Phase = "idle" | "pending" | "dragging";

/**
 * タッチ長押しのドラッグ&ドロップを有効にする。戻り値の関数で解除する。
 * 何度呼んでも二重に入らないよう、呼び出し側で1回だけ呼ぶこと。
 */
export function installTouchDragDrop(opts: TouchDragOptions = {}): () => void {
  const longPressMs = opts.longPressMs ?? DEFAULT_LONG_PRESS_MS;
  const tolerance = opts.moveTolerancePx ?? DEFAULT_MOVE_TOLERANCE_PX;
  const log = opts.log ?? (() => {});
  const getScale = opts.getScale ?? (() => 1);

  let phase: Phase = "idle";
  let source: HTMLElement | null = null;
  let touchId: number | null = null;
  let startX = 0;
  let startY = 0;
  let curX = 0;
  let curY = 0;
  let longPressTimer: ReturnType<typeof setTimeout> | undefined;
  let overTimer: ReturnType<typeof setInterval> | undefined;
  let dt: DataTransfer | null = null;
  let ghost: HTMLElement | null = null;
  let ghostDx = 0;
  let ghostDy = 0;
  let current: Element | null = null; // 指の下の要素
  let lastOverAllowed = false; // 直近の dragover が preventDefault されたか (= drop できる)

  // 長押し・ドラッグ中に text 選択やコンテキストメニューが出ないようにする
  const style = document.createElement("style");
  style.textContent =
    '[draggable="true"],[draggable="true"] *{-webkit-user-select:none;user-select:none;-webkit-touch-callout:none;}';
  document.head.appendChild(style);

  const fire = (type: string, target: Element, related: Element | null = null): DragEvent => {
    const ev = new DragEvent(type, {
      bubbles: true,
      cancelable: true,
      composed: true,
      clientX: curX,
      clientY: curY,
      relatedTarget: related,
      dataTransfer: dt,
    });
    target.dispatchEvent(ev);
    return ev;
  };

  const findTouch = (list: TouchList): Touch | null => {
    for (let i = 0; i < list.length; i++) {
      if (list[i].identifier === touchId) return list[i];
    }
    return null;
  };

  const makeGhost = () => {
    if (!source) return;
    const r = source.getBoundingClientRect();
    const s = getScale() || 1;
    const g = source.cloneNode(true) as HTMLElement;
    // canvas の中身は cloneNode ではコピーされないので、描き写す
    const from = source.querySelectorAll("canvas");
    const to = g.querySelectorAll("canvas");
    from.forEach((c, i) => {
      const d = to[i];
      if (d instanceof HTMLCanvasElement) {
        try {
          d.getContext("2d")?.drawImage(c, 0, 0);
        } catch {}
      }
    });
    g.removeAttribute("draggable");
    g.removeAttribute("tabindex");
    g.removeAttribute("id");
    Object.assign(g.style, {
      position: "fixed",
      left: `${r.left}px`,
      top: `${r.top}px`,
      width: `${r.width / s}px`,
      height: `${r.height / s}px`,
      margin: "0",
      opacity: "0.85",
      pointerEvents: "none",
      zIndex: "2147483647",
      transformOrigin: "0 0",
      transform: `scale(${s})`,
      boxShadow: "0 6px 20px rgba(0,0,0,0.35)",
    });
    ghostDx = curX - r.left;
    ghostDy = curY - r.top;
    document.body.appendChild(g);
    ghost = g;
  };

  const moveGhost = () => {
    if (!ghost) return;
    ghost.style.left = `${curX - ghostDx}px`;
    ghost.style.top = `${curY - ghostDy}px`;
  };

  /** 指の下の要素を調べ、変わっていれば dragenter / dragleave、続けて dragover を出す。 */
  const updateOver = () => {
    const hit = document.elementFromPoint(curX, curY);
    if (hit !== current) {
      const prev = current;
      current = hit;
      // 仕様どおり、新しい要素の dragenter → 前の要素の dragleave の順
      if (hit) fire("dragenter", hit, prev);
      if (prev) fire("dragleave", prev, hit);
    }
    if (current) {
      lastOverAllowed = fire("dragover", current).defaultPrevented;
    } else {
      lastOverAllowed = false;
    }
  };

  const reset = () => {
    clearTimeout(longPressTimer);
    clearInterval(overTimer);
    longPressTimer = undefined;
    overTimer = undefined;
    ghost?.remove();
    ghost = null;
    dt = null;
    source = null;
    current = null;
    touchId = null;
    lastOverAllowed = false;
    phase = "idle";
  };

  const begin = () => {
    longPressTimer = undefined;
    const src = source;
    if (!src?.isConnected || phase !== "pending") {
      reset();
      return;
    }
    try {
      dt = new DataTransfer();
    } catch {
      reset();
      return;
    }
    // dragstart で画面側が「ドラッグ中」の見た目に変えるので、先に ghost を作っておく
    makeGhost();
    const ev = fire("dragstart", src);
    if (ev.defaultPrevented) {
      // 画面側がドラッグを拒んだ
      reset();
      return;
    }
    phase = "dragging";
    try {
      navigator.vibrate?.(15); // 掴んだことを触感で知らせる (使えない端末では何も起きない)
    } catch {}
    log("タッチ並べ替え: 開始");
    updateOver();
    overTimer = setInterval(updateOver, OVER_INTERVAL_MS);
  };

  const finish = (drop: boolean) => {
    const src = source;
    if (phase === "dragging" && src) {
      if (drop) updateOver(); // 最後の位置で、もう一度確かめる
      const target = current;
      const allowed = lastOverAllowed;
      if (drop && target && allowed) {
        fire("drop", target);
        log("タッチ並べ替え: ドロップ");
      } else {
        log(`タッチ並べ替え: 中止 (drop=${drop} 先=${target ? "あり" : "なし"} 許可=${allowed})`);
      }
      fire("dragend", src);
    }
    reset();
  };

  const onTouchStart = (e: TouchEvent) => {
    if (phase !== "idle") {
      // 2本目の指が置かれたら、判定中のものは取り消す (ピンチなどとみなす)
      if (phase === "pending") reset();
      return;
    }
    if (e.touches.length !== 1) return;
    const target = e.target;
    if (!(target instanceof Element)) return;
    if (target.closest('input,textarea,select,[contenteditable="true"]')) return;
    const el = target.closest<HTMLElement>('[draggable="true"]');
    if (!el) return;
    const t = e.touches[0];
    source = el;
    touchId = t.identifier;
    startX = curX = t.clientX;
    startY = curY = t.clientY;
    phase = "pending";
    longPressTimer = setTimeout(begin, longPressMs);
  };

  const onTouchMove = (e: TouchEvent) => {
    if (phase === "idle") return;
    const t = findTouch(e.touches);
    if (!t) return;
    curX = t.clientX;
    curY = t.clientY;
    if (phase === "pending") {
      // 長押しになる前に動いた → スクロールとみなして取り消す
      if (Math.hypot(curX - startX, curY - startY) > tolerance) reset();
      return;
    }
    // ドラッグ中: 画面がスクロールしないようにして、ghost と判定を更新する
    if (e.cancelable) e.preventDefault();
    moveGhost();
    updateOver();
  };

  const onTouchEnd = (e: TouchEvent) => {
    if (phase === "idle") return;
    if (phase === "pending") {
      reset(); // 長押しになる前に離した → ふつうのタップ (click はそのまま発生させる)
      return;
    }
    // ドラッグ中に離した: 続けて click が発生しないようにする
    if (e.cancelable) e.preventDefault();
    finish(true);
  };

  const onTouchCancel = () => {
    if (phase === "idle") return;
    finish(false);
  };

  // 長押しで出る OS のコンテキストメニュー (画像の保存など) を、判定中・ドラッグ中は出さない
  const onContextMenu = (e: Event) => {
    if (phase !== "idle") e.preventDefault();
  };

  // 端末が本物のドラッグを始めた場合 (touch のドラッグに対応した WebView) は、こちらで
  // 動かしている間は本物のほうを取り消して、二重に動かないようにする
  const onNativeDragStart = (e: DragEvent) => {
    if (e.isTrusted && phase !== "idle") e.preventDefault();
  };

  // touchmove は、ドラッグ中だけ preventDefault できるよう passive: false で登録する
  window.addEventListener("touchstart", onTouchStart, { capture: true, passive: true });
  window.addEventListener("touchmove", onTouchMove, { capture: true, passive: false });
  window.addEventListener("touchend", onTouchEnd, { capture: true, passive: false });
  window.addEventListener("touchcancel", onTouchCancel, { capture: true });
  window.addEventListener("contextmenu", onContextMenu, { capture: true });
  window.addEventListener("dragstart", onNativeDragStart, { capture: true });

  return () => {
    window.removeEventListener("touchstart", onTouchStart, { capture: true });
    window.removeEventListener("touchmove", onTouchMove, { capture: true });
    window.removeEventListener("touchend", onTouchEnd, { capture: true });
    window.removeEventListener("touchcancel", onTouchCancel, { capture: true });
    window.removeEventListener("contextmenu", onContextMenu, { capture: true });
    window.removeEventListener("dragstart", onNativeDragStart, { capture: true });
    reset();
    style.remove();
  };
}
