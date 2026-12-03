// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

import { useI18n } from "../lib/i18n";
// src/components/KeepTextModeControl.tsx
// テキスト保持版のタイプ (覆いの扱い方) の選択。画像変換のオプション (テキスト保持版) の中に置く。
// 描画エンジンごとに、選択肢の名前と説明を変える (MuPDF: ベクター / 従来、hayro: 焼き込み / 文字層に分離)。
import { changeKeepTextMode, type KeepTextMode, useKeepTextMode } from "../lib/keepTextMode";
import { useRenderEngine } from "../lib/renderEngine";
import { FS } from "../lib/typography";

const MODES: KeepTextMode[] = ["vector", "classic"];

export function KeepTextModeControl() {
  const { t } = useI18n();
  const { mode } = useKeepTextMode();
  const { engine } = useRenderEngine();
  const prefix = engine === "mupdf" ? "keeptext_mode.mupdf" : "keeptext_mode.hayro";
  return (
    <div style={{ marginTop: 8 }}>
      <label
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          columnGap: 8,
          rowGap: 4,
          fontSize: FS.caption,
        }}
      >
        {/* タイトルは折り返さない (幅が足りないときは、選択欄が下の行へ回り込む) */}
        <strong style={{ whiteSpace: "nowrap" }}>{t("keeptext_mode.title")}</strong>
        <select
          value={mode}
          onChange={(e) => void changeKeepTextMode(e.target.value as KeepTextMode).catch(() => {})}
          style={{ flex: "1 1 12em", minWidth: 0, maxWidth: "100%", width: "auto" }}
        >
          {MODES.map((id) => (
            <option key={id} value={id}>
              {t(`${prefix}_${id}`)}
            </option>
          ))}
        </select>
      </label>
      <div
        style={{
          color: "var(--c-textDim)",
          marginTop: 4,
          lineHeight: 1.5,
          fontSize: FS.caption,
        }}
      >
        {t(`${prefix}_${mode}_desc`)}
      </div>
    </div>
  );
}
