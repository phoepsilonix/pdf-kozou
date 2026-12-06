// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/DiagLogControl.tsx
// ヘッダーのメニューに置く「診断ログ」ボタン。モバイルのときだけ表示する
// （デスクトップではコンソールで見られるため、メニューを増やさない）。
// 画面本体は DiagLogModal (App 直下)。

import { useMobilePlatformState } from "../hooks/usePlatform";
import { useI18n } from "../lib/i18n";
import { FS } from "../lib/typography";
import { useDiagLogStore } from "../store/useDiagLogStore";

export function DiagLogControl() {
  const { t } = useI18n();
  const mobile = useMobilePlatformState();
  const show = useDiagLogStore((s) => s.show);
  if (mobile !== true) return null;
  return (
    <button
      type="button"
      onClick={show}
      title={t("diag_log.title")}
      aria-label={t("diag_log.title")}
      style={{
        display: "flex",
        alignItems: "center",
        gap: 6,
        padding: "5px 12px",
        background: "var(--c-bg)",
        border: "1px solid var(--c-borderHi)",
        borderRadius: 7,
        color: "var(--c-textSub)",
        cursor: "pointer",
        fontFamily: "'JetBrains Mono','Noto Sans JP',monospace",
        fontSize: FS.small,
      }}
    >
      {t("diag_log.short")}
    </button>
  );
}
