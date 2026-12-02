// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/components/KeepTextModeControl.tsx
// テキスト保持版のタイプ (覆いの扱い方) の選択。画像変換のオプション (テキスト保持版) の中に置く。
// 描画エンジンごとに、選択肢の名前と説明を変える (MuPDF: ベクター / 従来、hayro: 焼き込み / 文字層に分離)。
import { changeKeepTextMode, type KeepTextMode, useKeepTextMode } from "../lib/keepTextMode";
import { useI18n } from "../lib/i18n";
import { useRenderEngine } from "../lib/renderEngine";
import { FS } from "../lib/typography";

const MODES: KeepTextMode[] = ["vector", "classic"];

export function KeepTextModeControl() {
  const { t } = useI18n();
  const { mode } = useKeepTextMode();
  const { engine } = useRenderEngine();
  const prefix = engine === "mupdf" ? "keeptext_mode.mupdf" : "keeptext_mode.hayro";
  return (
    <div style={{ marginTop: 6 }}>
      <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: FS.caption }}>
        <strong>{t("keeptext_mode.title")}:</strong>
        <select
          value={mode}
          onChange={(e) => void changeKeepTextMode(e.target.value as KeepTextMode).catch(() => {})}
        >
          {MODES.map((id) => (
            <option key={id} value={id}>
              {t(`${prefix}_${id}`)}
            </option>
          ))}
        </select>
      </label>
      <div style={{ fontSize: FS.caption, color: "var(--c-textDim)", marginTop: 2 }}>
        {t(`${prefix}_${mode}_desc`)}
      </div>
    </div>
  );
}
