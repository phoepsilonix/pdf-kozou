// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/KeepTextModeControl.tsx
// MuPDF エンジンのテキスト保持版の判定方式 (従来 / lopdf 方式) の切替。
// 描画エンジンが MuPDF で、このビルドに hayro (= lopdf 方式) があるときだけ表示する。
import { useI18n } from "../lib/i18n";
import { changeKeepTextMode, type KeepTextMode, useKeepTextMode } from "../lib/keepTextMode";
import { useRenderEngine } from "../lib/renderEngine";
import { EngineDropdown } from "./EngineDropdown";

const MODES: KeepTextMode[] = ["classic", "lopdf"];

export function KeepTextModeControl() {
  const { t } = useI18n();
  const { mode } = useKeepTextMode();
  const { engine, available } = useRenderEngine();
  if (engine !== "mupdf" || !available.includes("hayro")) return null;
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
