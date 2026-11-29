// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/KeepTextModeControl.tsx
// MuPDF 実装のテキスト保持版の、覆い層の出力方式 (従来 / ベクター) の切替。
// 描画エンジンが MuPDF のときだけ表示する (hayro・auto は、lopdf の実装で作るため、この設定は使わない)。
import { useI18n } from "../lib/i18n";
import { changeKeepTextMode, type KeepTextMode, useKeepTextMode } from "../lib/keepTextMode";
import { useRenderEngine } from "../lib/renderEngine";
import { EngineDropdown } from "./EngineDropdown";

const MODES: KeepTextMode[] = ["classic", "vector"];

export function KeepTextModeControl() {
  const { t } = useI18n();
  const { mode } = useKeepTextMode();
  const { engine } = useRenderEngine();
  if (engine !== "mupdf") return null;
  return (
    <EngineDropdown
      title={t("keeptext_mode.title")}
      short={t("keeptext_mode.short")}
      value={mode}
      options={MODES.map((id) => ({
        id,
        label: t(`keeptext_mode.${id}`),
        desc: t(`keeptext_mode.${id}_desc`),
      }))}
      onPick={(id) => void changeKeepTextMode(id as KeepTextMode).catch(() => {})}
    />
  );
}
