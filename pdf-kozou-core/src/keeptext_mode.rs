// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/keeptext_mode.rs
// MuPDF 実装 (C: mupdf_safe.c) のテキスト保持版 (キープテキスト) の、覆い層の出力方式の切り替え。
//
//   classic : 覆い層を RGBA の画像 (KzOv) に描いて、テキストの上に重ねる (従来)。
//   vector  : (既定) 覆い層を、元の部品 (画像・図形・シェーディング) のまま (ベクターで) テキストの上に重ねる。
//             lopdf・hayro の実装と同じ考え方で、拡大しても鮮明になり、SMask 付きの画像 (キラキラ
//             など) も元の合成のまま残る。MuPDF の pdf_device (描画命令を PDF の内容ストリームへ
//             書き出すデバイス) を使い、lopdf の実装には頼らない。pdf_device が再現できない描画
//             (画像マスクの塗り、不透明度が 1 でない・ブレンドモードが通常でない透明グループの内側の
//             覆い) や失敗のときは、その領域だけ classic で出力する。 (試験的)
//             あわせて、覆いにできる領域の判定を緩める: 覆いの塗りより後に描かれて重なる塗り (キラキラ
//             同士の重なりなど) も覆いに加え (閉包)、文字との衝突は、覆いの外接矩形ではなく、実際の
//             不透明度で判定する。lopdf・hayro の実装は、覆いを元の描画順のまま文字層に残すので、この種の
//             制約が無く、文字を焼き込むパッチにならない。
//             さらに、覆いにできず残った領域の隠し直しパッチ (KzCov) も、文字を焼き込まない: パッチの画素は
//             背景そのままにして、元の見た目で見えていた文字の割合を、パッチの不透明度 (ソフトアルファ) で表す。
//             (環境変数 KOZOU_KEEPTEXT_SOFT_PATCH=1|0 で、この点だけ切り替えられる)
//             覆い層に残す覆いは、背景の一枚画像にも焼き込む (顔隠しのキラキラ・吹き出しの枠が、覆い層を外しても
//             背景に残る)。文字と顔の両方に被る覆いは、背景に焼いて顔を隠しつつ、同じ覆いを文字の上にもベクターの
//             まま重ねる (拡大しても文字がぼやけず、ジャギーが出ない)。半透明の覆いは、重ねる範囲 (文字を隠している
//             範囲) の中だけ二重に掛かる。 (環境変数 KOZOU_KEEPTEXT_BAKE=all|opaque|none。opaque は不透明な画素だけ
//             焼く (lopdf・hayro の cover_patch::bake_pixels 相当)、none は従来)
//             覆いを全て焼いたときは、文字の上に重ねるベクターの覆いを、文字の字形の形でクリップする。インクは不透明なので
//             「覆い over インク」は元の見た目と一致し、インク以外は背景に焼いた覆いがそのまま見える (二重掛けと境目が
//             できない)。 (環境変数 KOZOU_KEEPTEXT_GLYPH_CLIP=0 で、従来の矩形クリップ)
//             字形クリップの外側は背景の画素 (ラスタ) のままなので、拡大するとぼやける。そこで、lopdf・hayro の
//             実装では、半透明でないベクターのパスの塗り (星・線などの飾り) は、字形クリップを掛けず、従来方式
//             (背景から外し、元の描画順のまま全体をベクターで文字層に残す) にする。後ろに重なる覆いが字形クリップの
//             側にあるときは、描画順が崩れるので、字形クリップのままにする。
//             さらに、覆いの下 (その覆いと文字を除いた描画) が平坦で、文字と平坦な背景にしか重なっていない覆いは、
//             種類 (画像・Form・パス・半透明) によらず、同じく従来方式にし、背景へも焼かない (覆いを外しても、隠れて
//             いたものは見えないため)。写真・イラストの縁に重なる覆いは、これまでどおり背景へ焼く。
//             MuPDF の実装は、覆いの単位が、文字を隠している領域 (クラスタ) なので、クラスタごとに判定する。
//             平坦なクラスタは、背景を覆いを除いた下層にし、字形クリップを掛けずにベクターで重ねる (可能なら、
//             触れている覆いの図形全体へ広げる)。ベクターで重ねる結果が元の背景と食い違うクラスタ (覆いの上に
//             後から描かれた図形がある) は、平坦とみなさない。環境変数 KOZOU_KEEPTEXT_FLAT=0 で無効。
//             背景の穴・覆い層の範囲は、塗りの外接矩形ではなく、層分割する領域 (文字の矩形 + 余白) だけに絞る
//             (lopdf・hayro の実装の「文字を隠している範囲だけ文字層に残し、範囲の外は背景に焼く」と同じ。
//             環境変数 KOZOU_KEEPTEXT_ZONE=1|0)。
//
// 設定の優先順位: set_mode (GUI) → 環境変数 KOZOU_KEEPTEXT_VECTOR_COVER (1 | 0) → vector (既定)
// 設定は、C 側の mupdf_safe.c の kozou_keeptext_set_vector_cover へ渡す。

use std::sync::atomic::{AtomicU8, Ordering};

/// GUI 等から設定するプロセス全体の指定 (0 = 未設定, 1 = classic, 2 = vector)
static OVERRIDE: AtomicU8 = AtomicU8::new(0);

fn parse_env(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" | "vector" => Some(true),
        "0" | "off" | "false" | "no" | "classic" => Some(false),
        _ => None,
    }
}

/// ベクターの覆い層を使うか (set_mode → 環境変数 → 使わない)
pub fn vector_cover() -> bool {
    match OVERRIDE.load(Ordering::Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    if let Ok(v) = std::env::var("KOZOU_KEEPTEXT_VECTOR_COVER")
        && !v.trim().is_empty()
        && let Some(b) = parse_env(&v)
    {
        return b;
    }
    true
}

/// lopdf・hayro 実装のテキスト保持版で、新方式 (覆いを背景へ全て焼き込み、文字層の覆いを字形の形で
/// クリップして重ねる) を使うか。MuPDF の「ベクター」と同じ考え方。`vector_cover()` に従う
/// (GUI の「テキスト保持版のタイプ」。環境変数 KOZOU_KEEPTEXT_VECTOR_COVER=0 / 1 でも切り替わる)。
/// 従来方式は、覆いを背景から外して、元の描画順のまま文字層へ残す (覆いの不透明な画素だけ背景へ焼く)。
pub fn hayro_bake_all() -> bool {
    vector_cover()
}

/// 現在の設定の名前 ("classic" | "vector")
pub fn current_name() -> &'static str {
    if vector_cover() { "vector" } else { "classic" }
}

/// プロセス全体の指定を設定する ("classic" | "vector" | "default" (未設定に戻す))。
/// 以降のテキスト保持版から反映される。
pub fn set_mode(spec: &str) -> Result<(), String> {
    let (ov, c_value): (u8, i32) = match spec.trim().to_ascii_lowercase().as_str() {
        "" | "default" => (0, -1),
        "classic" => (1, 0),
        "vector" => (2, 1),
        _ => {
            return Err(format!(
                "unknown keep-text mode {spec:?} (use classic|vector|default)"
            ));
        }
    };
    OVERRIDE.store(ov, Ordering::Relaxed);
    // C 側 (mupdf_safe.c) は、-1 = 未設定 (環境変数に従う)、0 = 使わない、1 = 使う
    unsafe { crate::ffi::kozou_keeptext_set_vector_cover(c_value) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_env_values() {
        assert_eq!(parse_env("1"), Some(true));
        assert_eq!(parse_env("ON"), Some(true));
        assert_eq!(parse_env("off"), Some(false));
        assert_eq!(parse_env("bogus"), None);
    }
}
