// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/cover_patch.rs
// hayro 版キープテキスト画像化の「隠し直しパッチ」(画素差分の計算部分)。
//
// 背景: キープテキスト版は、非テキスト要素を 1 枚の背景画像に焼き込み、テキストをその上に
// ベクターで重ねる。元の PDF で「後から描いた図形・画像でテキストの一部を隠していた」場合、
// 隠していた物は背景画像に入る一方、テキストは常に最前面に来るため、隠れていた文字が見えてしまう。
//
// 対処 (MuPDF 実装の kozou_keeptext_add_partial_covers と同じ考え方):
//   full : 元のページ全体の描画 (テキスト込み)
//   nt   : テキストを除いた描画 (背景画像の元になった画素)
//   bg   : 実際に埋め込む背景画像を復号した画素 (JPEG の場合は圧縮後の画素)
//   comp : 出力 PDF のページ (背景 + ベクターのテキスト) を描いた画素
// full と comp が食い違う画素のうち、テキストが描かれている近傍だけを対象に、
//   パッチ画素 = bg + (full - nt)   (元の見た目でテキストが与えていた変化分だけを背景に足す)
// を、マスク付きの小さな画像としてテキストの上に重ねる。
// 不透明な物に隠れていた文字は full == nt なので、パッチは背景と同じ画素になり、文字が消える。
// 半透明の物越しに薄く見えていた文字は、その薄い見え方で再現される。
// マスクは二値ではなく画素ごとのアルファ。元でも文字が見えている画素 (出力と見え方が同じ画素) は 0 にして
// ベクターの文字を残し、縁は文字でない画素へ向けて SOFT_FEATHER 画素かけて 0 へ落とす (拡大したときに、
// パッチの縁が 1 画素幅の段差・縦線に見えないようにする)。
//
// hayro は full も comp も同じエンジンで描くため、本当に見え方が違う箇所だけが差分になる。
// このモジュールは hayro / lopdf に依存しない (単体でテストできるようにするため)。

/// パッチ 1 枚分 (画像座標は左上原点・画素単位)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub x0: u32,
    pub y0: u32,
    pub w: u32,
    pub h: u32,
    /// RGB8 (w*h*3)
    pub rgb: Vec<u8>,
    /// 8 ビットのマスク (w*h)。255 = パッチを描く
    pub mask: Vec<u8>,
}

/// 判定のしきい値
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// comp と bg の差がこの値を超えた画素を「テキストが描かれている」とみなす (0-255)
    pub text_thr: i32,
    /// comp と full の差がこの値を超えた画素を「見え方が違う」とみなす (0-255)
    pub diff_thr: i32,
    /// full と nt の差がこの値以下の画素だけを、パッチの対象にする (0-255)。元でも文字が見えている
    /// 画素 (full が nt と違う) は、文字の描き方の違い (縁取り・影・にじみ) であって、隠された文字では
    /// ない。そこにパッチを置くと、文字そのものを画素として焼き込んでしまう (拡大でぼやける、
    /// ビューアで濃さが変わる)。元で文字が隠れている画素 (full == nt) だけを、背景の画素で隠し直す。
    pub hide_thr: i32,
    /// 差分マスクの膨張半径 (画素)。文字の縁のにじみまで覆う
    pub dilate: u32,
    /// 近接する領域をまとめるためのタイルの大きさ (画素)
    pub tile: u32,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            text_thr: 10,
            diff_thr: 28,
            hide_thr: 12,
            dilate: 2,
            tile: 32,
        }
    }
}

#[inline]
pub fn max_abs_diff(a: &[u8], b: &[u8]) -> i32 {
    let mut m = 0;
    for c in 0..3 {
        let d = (a[c] as i32 - b[c] as i32).abs();
        if d > m {
            m = d;
        }
    }
    m
}

/// 正方形 (半径 r) の膨張。横→縦の 2 段階 (O(n*r))
// 複数の配列で添字を共有する画素処理のため、添字ループのまま保つ。
#[allow(clippy::needless_range_loop)]
pub fn dilate(src: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    if r == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![false; w * h];
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        for x in 0..w {
            if row[x] {
                let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
                for t in &mut tmp[y * w + a..=y * w + b] {
                    *t = true;
                }
            }
        }
    }
    let mut out = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            if tmp[y * w + x] {
                let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
                for yy in a..=b {
                    out[yy * w + x] = true;
                }
            }
        }
    }
    out
}

/// パッチ画素と出力 (`comp`) の差がこの値以下の画素は、パッチを重ねても見え方が変わらない (0-255)。
/// そのような画素にはパッチを置かず、ベクターの文字をそのまま残す。
pub const SOFT_MIN_DIFF: i32 = 4;
/// 実測したアルファが、これ未満なら 0、`SOFT_ALPHA_HI` 以上なら 255 にそろえる (0-255)。
/// 縁のかすかな残りと、ほぼ不透明なのに少し透ける画素を作らないため。
pub const SOFT_ALPHA_LO: u8 = 16;
pub const SOFT_ALPHA_HI: u8 = 239;
/// パッチの縁を、見え方が変わらない画素へ向けて 0 まで落とす幅 (画素)。
/// 背景 (JPEG の復号の違い) とパッチ画素の微小な差が、1 画素幅の線に見えるのを防ぐ。
pub const SOFT_FEATHER: usize = 2;

/// パッチ画素 = bg + (full − nt)。
#[inline]
fn patch_px(bg: &[u8], full: &[u8], nt: &[u8], c: usize) -> i32 {
    (bg[c] as i32 + full[c] as i32 - nt[c] as i32).clamp(0, 255)
}

/// 1 画素について、「出力 `comp` にパッチ P を α で重ねた結果が、元 `full` に最も近くなる α」
/// (最小二乗: α = (comp−full)·(comp−P) / |comp−P|²) と、comp と P の最大差を返す。
/// comp と P の差が `SOFT_MIN_DIFF` 以下なら、重ねても同じなので α は 0。
fn soft_alpha(comp: &[u8], full: &[u8], nt: &[u8], bg: &[u8]) -> (u8, i32) {
    let (mut dd, mut ed, mut md) = (0i64, 0i64, 0i32);
    for c in 0..3 {
        let d = comp[c] as i32 - patch_px(bg, full, nt, c);
        let e = comp[c] as i32 - full[c] as i32;
        dd += (d * d) as i64;
        ed += (e * d) as i64;
        md = md.max(d.abs());
    }
    if md <= SOFT_MIN_DIFF || dd == 0 {
        return (0, md);
    }
    let a = ((ed as f64 / dd as f64).clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = if a < SOFT_ALPHA_LO {
        0
    } else if a >= SOFT_ALPHA_HI {
        255
    } else {
        a
    };
    (a, md)
}

/// アルファの縁を、`eligible` が真の画素 (文字ではなく、重ねても見え方が変わらない画素) へ向けて、
/// `r` 画素かけて 0 まで落とす。eligible が偽の画素 (文字のある画素など) へは広げない。
fn feather_alpha(alpha: &mut [u8], w: usize, h: usize, r: usize, eligible: &dyn Fn(usize) -> bool) {
    if r == 0 {
        return;
    }
    let core = alpha.to_vec();
    let ri = r as i64;
    for y in 0..h {
        for x in 0..w {
            let a = core[y * w + x];
            if a == 0 {
                continue;
            }
            for dy in -ri..=ri {
                for dx in -ri..=ri {
                    let k = dx.abs().max(dy.abs());
                    if k == 0 {
                        continue;
                    }
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let ni = ny as usize * w + nx as usize;
                    if core[ni] != 0 {
                        continue;
                    }
                    let v = (a as i64 * (ri + 1 - k) / (ri + 1)) as u8;
                    if v > alpha[ni] && eligible(ni) {
                        alpha[ni] = v;
                    }
                }
            }
        }
    }
}

/// 差分からパッチを求める。いずれの画素列も RGB8 で `w`×`h`。
/// 長さが合わないとき・差分が無いときは空を返す。
#[allow(clippy::too_many_arguments)]
pub fn compute_patches(
    full: &[u8],
    nt: &[u8],
    comp: &[u8],
    bg: &[u8],
    w: u32,
    h: u32,
    p: &Params,
    allowed: Option<&[bool]>,
) -> Vec<Patch> {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if n == 0 || [full, nt, comp, bg].iter().any(|s| s.len() != n * 3) {
        return Vec::new();
    }
    // 置いてよい範囲の指定 (画素ごと)。長さが合わなければ何も置かない
    if allowed.is_some_and(|a| a.len() != n) {
        return Vec::new();
    }

    // テキストが描かれている画素 / その中で元の見た目と違う画素
    let mut text = vec![false; n];
    let mut bad = vec![false; n];
    let mut any_bad = false;
    for i in 0..n {
        let o = i * 3;
        if max_abs_diff(&comp[o..o + 3], &bg[o..o + 3]) > p.text_thr {
            text[i] = true;
            if allowed.is_none_or(|a| a[i])
                && max_abs_diff(&comp[o..o + 3], &full[o..o + 3]) > p.diff_thr
                && max_abs_diff(&full[o..o + 3], &nt[o..o + 3]) <= p.hide_thr
            {
                bad[i] = true;
                any_bad = true;
            }
        }
    }
    if !any_bad {
        return Vec::new();
    }

    // 縁のにじみまで覆う。ただし、テキストの近傍からは広げない
    let r = p.dilate as usize;
    let text_d = dilate(&text, wu, hu, r);
    let mut mask = dilate(&bad, wu, hu, r);
    for (m, t) in mask.iter_mut().zip(text_d.iter()) {
        *m = *m && *t;
    }

    // 二値のマスクを、画素ごとのアルファにする。
    //  - 隠れていた画素 (bad) は 255。
    //  - 膨張で加わった画素は、実測のアルファ (soft_alpha)。パッチを重ねても見え方が変わらない画素や、
    //    元でも文字が見えている画素は 0 になり、ベクターの文字がそのまま残る
    //    (二値のままだと、覆いの縁で見えているべき文字の角まで、画素に置き換わって欠ける)。
    //  - 最後に、縁を見え方が変わらない画素へ向けてぼかし、パッチと背景の継ぎ目を目立たなくする。
    let mut alpha = vec![0u8; n];
    for i in 0..n {
        if !mask[i] {
            continue;
        }
        let o = i * 3;
        alpha[i] = if bad[i] {
            255
        } else {
            soft_alpha(
                &comp[o..o + 3],
                &full[o..o + 3],
                &nt[o..o + 3],
                &bg[o..o + 3],
            )
            .0
        };
    }
    feather_alpha(&mut alpha, wu, hu, SOFT_FEATHER, &|i| {
        // 文字の画素には広げない (ベクターのまま残す)。文字でなく、重ねても変わらない画素だけ
        let o = i * 3;
        !text[i]
            && soft_alpha(
                &comp[o..o + 3],
                &full[o..o + 3],
                &nt[o..o + 3],
                &bg[o..o + 3],
            )
            .1 <= SOFT_MIN_DIFF
    });
    for (m, a) in mask.iter_mut().zip(alpha.iter()) {
        *m = *a > 0;
    }

    pack_patches(&alpha, wu, hu, p.tile, &|i| {
        let o = i * 3;
        // アルファが 0 の画素 (パッチを重ねない画素。元でも文字が見えている画素など) は、`full` (文字を含む
        // 描画) の画素にしない。文字の色の画素を、パッチの画像に入れない (文字はベクターのまま残す)
        if alpha[i] == 0 {
            return [nt[o], nt[o + 1], nt[o + 2]];
        }
        [
            patch_px(&bg[o..o + 3], &full[o..o + 3], &nt[o..o + 3], 0) as u8,
            patch_px(&bg[o..o + 3], &full[o..o + 3], &nt[o..o + 3], 1) as u8,
            patch_px(&bg[o..o + 3], &full[o..o + 3], &nt[o..o + 3], 2) as u8,
        ]
    })
}

/// アルファが 0 でない画素を、タイル `tile` (画素) の 8 近傍の塊ごとに、1 枚のパッチにする。
/// パッチの画素は `rgb_of(画素の番号)`、マスクは `alpha`。
fn pack_patches(
    alpha: &[u8],
    wu: usize,
    hu: usize,
    tile: u32,
    rgb_of: &dyn Fn(usize) -> [u8; 3],
) -> Vec<Patch> {
    let mask: Vec<bool> = alpha.iter().map(|&a| a > 0).collect();
    let tile = tile.max(4) as usize;
    let (tx, ty) = (wu.div_ceil(tile), hu.div_ceil(tile));
    let mut occ = vec![false; tx * ty];
    for y in 0..hu {
        for x in 0..wu {
            if mask[y * wu + x] {
                occ[(y / tile) * tx + x / tile] = true;
            }
        }
    }
    let mut seen = vec![false; tx * ty];
    let mut patches = Vec::new();
    for start in 0..tx * ty {
        if !occ[start] || seen[start] {
            continue;
        }
        // 塊のタイルを集める
        let mut stack = vec![start];
        seen[start] = true;
        let mut tiles = Vec::new();
        while let Some(t) = stack.pop() {
            tiles.push(t);
            let (cx, cy) = ((t % tx) as i64, (t / tx) as i64);
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (nx, ny) = (cx + dx, cy + dy);
                    if nx < 0 || ny < 0 || nx >= tx as i64 || ny >= ty as i64 {
                        continue;
                    }
                    let ni = ny as usize * tx + nx as usize;
                    if occ[ni] && !seen[ni] {
                        seen[ni] = true;
                        stack.push(ni);
                    }
                }
            }
        }
        // 塊の中のマスク画素の外接矩形
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for &t in &tiles {
            let (ax, ay) = ((t % tx) * tile, (t / tx) * tile);
            for y in ay..(ay + tile).min(hu) {
                for x in ax..(ax + tile).min(wu) {
                    if mask[y * wu + x] {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x + 1);
                        y1 = y1.max(y + 1);
                    }
                }
            }
        }
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let (pw, ph) = (x1 - x0, y1 - y0);
        let mut rgb = Vec::with_capacity(pw * ph * 3);
        let mut m = Vec::with_capacity(pw * ph);
        for y in y0..y1 {
            for x in x0..x1 {
                let i = y * wu + x;
                rgb.extend_from_slice(&rgb_of(i));
                m.push(alpha[i]);
            }
        }
        patches.push(Patch {
            x0: x0 as u32,
            y0: y0 as u32,
            w: pw as u32,
            h: ph as u32,
            rgb,
            mask: m,
        });
    }
    patches
}

/// 覆いを文字層へ残した範囲の縁から内側へ、境目を隠す帯の幅 (画素)
pub const SEAM_RING_IN: usize = 3;
/// 同じく、縁から外側へ (画素)
pub const SEAM_RING_OUT: usize = 3;
/// 帯から、文字の画素を除くときの、文字の膨張 (画素)。文字そのもの (ベクター) には触らない
pub const SEAM_INK_DILATE: usize = 2;

/// 覆いを文字層へ残した範囲 (`zones`、画素座標の矩形) の縁に沿った帯に、「覆いを含む、文字だけを除いた
/// 描画」`nt` の画素を、文字以外の画素にだけ敷くパッチを返す。
/// 背景のラスターは、範囲の中だけ覆いが無く、外は焼き込んである。ビューアが背景を補間・縮小すると、
/// その境目が滲み、覆いのベクターが掛からない範囲の外側に、暗い (または明るい) 細線が出る。
/// 帯を本来の画素で覆うと、その滲みが隠れる。縁は `SOFT_FEATHER` 画素かけて薄くする (背景との継ぎ目を
/// 作らない)。`ink` は文字の画素のマスク (長さ w*h)。長さが合わなければ空。
pub fn seam_patches(
    nt: &[u8],
    ink: &[bool],
    zones: &[[f64; 4]],
    w: u32,
    h: u32,
    tile: u32,
) -> Vec<Patch> {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if n == 0 || nt.len() != n * 3 || ink.len() != n || zones.is_empty() {
        return Vec::new();
    }
    let ink_d = dilate(ink, wu, hu, SEAM_INK_DILATE);
    let mut alpha = vec![0u8; n];
    for z in zones {
        let x0 = z[0].floor().max(0.0) as i64;
        let y0 = z[1].floor().max(0.0) as i64;
        let x1 = (z[2].ceil().max(0.0) as i64).min(wu as i64);
        let y1 = (z[3].ceil().max(0.0) as i64).min(hu as i64);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let (ro, ri) = (SEAM_RING_OUT as i64, SEAM_RING_IN as i64);
        let (ex0, ey0) = ((x0 - ro).max(0), (y0 - ro).max(0));
        let (ex1, ey1) = ((x1 + ro).min(wu as i64), (y1 + ro).min(hu as i64));
        // 内側 (帯から除く) の矩形。幅・高さが足りなければ空 (範囲全体が帯)
        let (ix0, iy0, ix1, iy1) = (x0 + ri, y0 + ri, x1 - ri, y1 - ri);
        let inner_empty = ix1 <= ix0 || iy1 <= iy0;
        for y in ey0..ey1 {
            for x in ex0..ex1 {
                let in_inner = !inner_empty && x >= ix0 && x < ix1 && y >= iy0 && y < iy1;
                let i = y as usize * wu + x as usize;
                if !in_inner && !ink_d[i] {
                    alpha[i] = 255;
                }
            }
        }
    }
    feather_alpha(&mut alpha, wu, hu, SOFT_FEATHER, &|i| !ink_d[i]);
    pack_patches(&alpha, wu, hu, tile, &|i| {
        [nt[i * 3], nt[i * 3 + 1], nt[i * 3 + 2]]
    })
}

/// 層分割 (覆いをベクターのまま文字層に残す) の検証に使う値。
///
/// 覆いを背景から抜いて文字層へ移すと、元の描画順で覆いより後に描かれる画像・図形が、
/// 覆いの下に回ってしまうことがある。そこで、
///   予測 = 覆いの層 (白地と黒地の 2 回の描画から色とアルファを復元) を、覆いを除いた背景の上に重ねたもの
/// が、元の「文字を除いた描画」(nt) と一致するかを画素で確かめる。文字は元の順序のまま文字層に
/// 残るので、ここでは文字を除いた描画だけを比べる。
pub const LAYER_ERR_THR: i32 = 24;
/// 許す食い違いの画素数 = `LAYER_BAD_BASE + 画素数 / LAYER_BAD_DIV`
pub const LAYER_BAD_BASE: usize = 120;
pub const LAYER_BAD_DIV: usize = 10_000;
/// 覆いが、文字の近く (`text_near` が真の画素) に掛かっている画素数の下限。
/// 文字に掛からない覆いは、層分割せず従来どおり一枚画像に焼き込む。
pub const LAYER_MIN_OVERLAP: usize = 30;
/// 文字の画素を、覆いとの重なりの判定のために広げる半径 (画素)
pub const LAYER_TEXT_DILATE: usize = 3;
/// `text_near_mask` で、full と nt の差がこの値を超えた画素を文字とみなす (0-255)
const TEXT_DIFF_THR: i32 = 10;

/// 文字のアルファがこの値以上の画素を「文字の中身」とみなす (0-255。縁のにじみを除く)
pub const TEXT_CORE_ALPHA: u8 = 243;
/// 文字の中身の画素が、覆いを加えた描画で元からこの値を超えて変わったら、覆いに隠された (または
/// 色が変わった) とみなす (0-255)
pub const HIDE_DIFF_THR: i32 = 24;

/// 文字だけを白地・黒地に描いた 2 枚 (`t0w` / `t0b`、RGB8 `w`×`h`) から、「文字の中身」の画素
/// マスクを返す。文字の色によらない (白い文字も拾える)。
///   白地 = (1−A)·255 + A·C,  黒地 = A·C   →   255·(1−A) = 白地 − 黒地
/// 長さが合わなければ None。
// 複数の配列で添字を共有する画素処理のため、添字ループのまま保つ。
#[allow(clippy::needless_range_loop)]
pub fn text_core_mask(t0w: &[u8], t0b: &[u8], w: u32, h: u32) -> Option<Vec<bool>> {
    let n = (w as usize) * (h as usize);
    if n == 0 || t0w.len() != n * 3 || t0b.len() != n * 3 {
        return None;
    }
    let mut m = vec![false; n];
    for i in 0..n {
        let o = i * 3;
        // チャンネルごとの (白地 − 黒地) の最小 = 最大のアルファ
        let tr = (0..3)
            .map(|c| (t0w[o + c] as i32 - t0b[o + c] as i32).clamp(0, 255))
            .min()
            .unwrap_or(255);
        m[i] = (255 - tr) >= TEXT_CORE_ALPHA as i32;
    }
    Some(m)
}

/// 覆い 1 つが、その手前 (先) に描かれた文字を隠している画素数。
/// - `core`: `text_core_mask` の結果
/// - `t0w`: 文字だけの描画 (白地)
/// - `tcw`: 文字 + その覆いを、元の描画順で重ねた描画 (白地)
/// - `rect`: 覆いの外接矩形 (画素座標、左上原点)
///
/// 文字が覆いより後に描かれていれば、文字の中身の画素は覆いの有無で変わらない。覆いより前なら、
/// 覆いが文字を隠す (半透明ならその色に染める) ので、画素が変わる。
/// 長さが合わなければ 0。
pub fn count_hidden_text(
    core: &[bool],
    t0w: &[u8],
    tcw: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
) -> usize {
    let (wu, hu) = (w as usize, h as usize);
    if wu == 0
        || hu == 0
        || core.len() != wu * hu
        || t0w.len() != wu * hu * 3
        || tcw.len() != wu * hu * 3
    {
        return 0;
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    if x0 >= x1 || y0 >= y1 {
        return 0;
    }
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            if core[i]
                && max_abs_diff(&t0w[i * 3..i * 3 + 3], &tcw[i * 3..i * 3 + 3]) > HIDE_DIFF_THR
            {
                n += 1;
            }
        }
    }
    n
}

/// 画素マスク `hid` (覆いに隠された・染められた文字の画素) を、近くにあるもの
/// ごとにまとめた外接矩形 `[x0, y0, x1, y1]` (画素座標、右下は含まない) の一覧。互いに重ならない。
/// 覆いを文字層に残す範囲として使う。文字の行ごとに狭い範囲になる (文字から離れた覆いの部分は
/// 背景に焼き込む)。
/// - `tile`: 近いとみなす距離 (画素)。この間隔のタイルが隣り合う画素どうしをまとめる
/// - `pad`: 矩形を広げる余白 (画素。文字の縁のにじみ分)
///   長さが合わない・該当する画素が無いときは空。
#[allow(clippy::too_many_arguments)]
pub fn rects_from_mask(
    hid: &[bool],
    w: u32,
    h: u32,
    rect: [f64; 4],
    tile: u32,
    pad: u32,
) -> Vec<[f64; 4]> {
    let (wu, hu) = (w as usize, h as usize);
    if wu == 0 || hu == 0 || hid.len() != wu * hu {
        return Vec::new();
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    let t = tile.max(1) as usize;
    let (tx, ty) = (wu.div_ceil(t), hu.div_ceil(t));
    // タイルごとの、該当画素の外接矩形
    let mut cell: Vec<Option<[usize; 4]>> = vec![None; tx * ty];
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            if hid[i] {
                let c = &mut cell[(y / t) * tx + x / t];
                *c = Some(match *c {
                    None => [x, y, x + 1, y + 1],
                    Some(b) => [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)],
                });
            }
        }
    }
    // 隣り合う (8 近傍) タイルをまとめる
    let mut seen = vec![false; tx * ty];
    let mut rects: Vec<[f64; 4]> = Vec::new();
    for start in 0..tx * ty {
        if cell[start].is_none() || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut stack = vec![start];
        let mut b = cell[start].unwrap();
        while let Some(c) = stack.pop() {
            let (cx, cy) = ((c % tx) as i64, (c / tx) as i64);
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (nx, ny) = (cx + dx, cy + dy);
                    if nx < 0 || ny < 0 || nx >= tx as i64 || ny >= ty as i64 {
                        continue;
                    }
                    let ni = ny as usize * tx + nx as usize;
                    if let Some(nb) = cell[ni]
                        && !seen[ni]
                    {
                        seen[ni] = true;
                        b = [
                            b[0].min(nb[0]),
                            b[1].min(nb[1]),
                            b[2].max(nb[2]),
                            b[3].max(nb[3]),
                        ];
                        stack.push(ni);
                    }
                }
            }
        }
        let pd = pad as f64;
        rects.push([
            (b[0] as f64 - pd).max(0.0),
            (b[1] as f64 - pd).max(0.0),
            (b[2] as f64 + pd).min(w as f64),
            (b[3] as f64 + pd).min(h as f64),
        ]);
    }
    // 重なる矩形は 1 つにまとめる (偶奇則のクリップで内外が反転しないように、互いに重ならなくする)
    loop {
        let mut merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let (a, b) = (rects[i], rects[j]);
                if a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3] {
                    rects[i] = [
                        a[0].min(b[0]),
                        a[1].min(b[1]),
                        a[2].max(b[2]),
                        a[3].max(b[3]),
                    ];
                    rects.remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
    rects
}

/// 文字の縁取りとみなす、図形が文字の中身から離れてよい距離 (画素)
pub const HUG_RADIUS_PX: usize = 6;
/// 文字の縁取りとみなす図形の、最小の塗り画素数
pub const HUG_MIN_PX: usize = 24;

/// 図形 1 つ (覆いだけを白地・黒地に描いた `cw` / `cb`) の塗り画素 (アルファが半分以上) のうち、
/// 文字の中身の近く (`core_near` は、文字の中身を `HUG_RADIUS_PX` だけ膨らませたもの) にある画素数。
/// 戻り値: (外接矩形 `rect` の中の塗り画素数, そのうち文字の近くにある画素数)。長さが合わなければ (0, 0)。
/// 文字の縁取り (文字の輪郭に沿った線・塗り) は、塗り画素のほとんどが文字の近くにある。文字の背景の
/// 箱・大きな飾りは、塗り画素の多くが文字から離れている。
pub fn hug_stats(
    core_near: &[bool],
    cw: &[u8],
    cb: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
) -> (usize, usize) {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if wu == 0 || hu == 0 || core_near.len() != n || cw.len() != n * 3 || cb.len() != n * 3 {
        return (0, 0);
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    let (mut total, mut near) = (0usize, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            let o = i * 3;
            // アルファ = 1 − (白地 − 黒地) / 255。チャンネルのうち最大
            let a = (0..3)
                .map(|c| 255 - (cw[o + c] as i32 - cb[o + c] as i32).clamp(0, 255))
                .max()
                .unwrap_or(0);
            if a >= 128 {
                total += 1;
                if core_near[i] {
                    near += 1;
                }
            }
        }
    }
    (total, near)
}

/// `count_hidden_text` と同じ条件の画素 (文字の中身で、覆いを加えると変わる画素) を、近くにあるものごと
/// にまとめた外接矩形の一覧。`rects_from_mask` に渡すマスクを、その条件で作る。
#[allow(clippy::too_many_arguments)]
pub fn hidden_text_rects(
    core: &[bool],
    t0w: &[u8],
    tcw: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
    tile: u32,
    pad: u32,
) -> Vec<[f64; 4]> {
    let (wu, hu) = (w as usize, h as usize);
    if wu == 0
        || hu == 0
        || core.len() != wu * hu
        || t0w.len() != wu * hu * 3
        || tcw.len() != wu * hu * 3
    {
        return Vec::new();
    }
    let hid: Vec<bool> = (0..wu * hu)
        .map(|i| {
            core[i] && max_abs_diff(&t0w[i * 3..i * 3 + 3], &tcw[i * 3..i * 3 + 3]) > HIDE_DIFF_THR
        })
        .collect();
    rects_from_mask(&hid, w, h, rect, tile, pad)
}

/// 文字のアルファがこの値以上の画素を「文字の画素」とみなす (0-255。縁のぼけた画素も含む)。
/// 文字の中身だけ (`TEXT_CORE_ALPHA`) だと、小さい文字・細い画線では、画素が足りなくなる
pub const TEXT_ALPHA_MIN: u8 = 40;
/// 覆いの外接矩形に必要な、文字の画素の数 (候補にする最小。これ未満は、文字に掛かっていないとみなす)
pub const TEXT_PRE_MIN: usize = 12;

/// 文字だけを白地・黒地に描いた 2 枚から、文字のアルファ (0-255) を画素ごとに返す。文字の色によらない。
/// 長さが合わなければ None。
// 複数の配列で添字を共有する画素処理のため、添字ループのまま保つ。
#[allow(clippy::needless_range_loop)]
pub fn text_alpha(t0w: &[u8], t0b: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let n = (w as usize) * (h as usize);
    if n == 0 || t0w.len() != n * 3 || t0b.len() != n * 3 {
        return None;
    }
    let mut out = vec![0u8; n];
    for i in 0..n {
        let o = i * 3;
        let tr = (0..3)
            .map(|c| (t0w[o + c] as i32 - t0b[o + c] as i32).clamp(0, 255))
            .min()
            .unwrap_or(255);
        out[i] = (255 - tr) as u8;
    }
    Some(out)
}

/// `text_alpha` の結果から、「文字の画素」(アルファが `TEXT_ALPHA_MIN` 以上) のマスクを返す。
pub fn text_mask_from_alpha(alpha: &[u8]) -> Vec<bool> {
    alpha.iter().map(|&a| a >= TEXT_ALPHA_MIN).collect()
}

/// 覆いを (すべての文字の後に) 重ねたとき、文字の画素が変わる数。覆いが文字より先か後かは見ない。
/// 候補をまとめて絞り込むのに使う (見落としを避けるため、緩い条件)。長さが合わなければ 0。
pub fn count_changed_text(
    alpha: &[u8],
    t0w: &[u8],
    tcw: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
) -> usize {
    let (wu, hu) = (w as usize, h as usize);
    if wu == 0
        || hu == 0
        || alpha.len() != wu * hu
        || t0w.len() != wu * hu * 3
        || tcw.len() != wu * hu * 3
    {
        return 0;
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            if alpha[i] >= TEXT_ALPHA_MIN
                && max_abs_diff(&t0w[i * 3..i * 3 + 3], &tcw[i * 3..i * 3 + 3]) > HIDE_DIFF_THR
            {
                n += 1;
            }
        }
    }
    n
}

/// 覆いを文字層に残す範囲の縁を決める、弱い判定のしきい値 (0-255)。範囲の縁では、覆いが文字を
/// 染める量をこの値以下にして、範囲の内外で文字の色が段差 (縦線) にならないようにする。
pub const ZONE_FAINT_THR: i32 = 4;
/// 弱い判定の画素が、強い判定の画素 (または、すでに加えた画素) から、この距離 (画素) 以内なら
/// つながっているとみなす (文字の画線のすきま・字間をまたげるように)。
pub const ZONE_GROW_PX: usize = 4;

/// 覆いを文字層に残す範囲のマスクを作る。強い判定 `strict` の画素から、弱い判定 `faint` の画素へ、
/// `ZONE_GROW_PX` 以内のつながりをたどって広げる (離れた弱い画素 = ノイズは加えない)。
/// 範囲の縁で、覆いが文字を染める量が小さくなるまで広がるので、縁が段差に見えない。
/// 長さが合わなければ `strict` を返す。
pub fn grow_zone_mask(strict: &[bool], faint: &[bool], w: u32, h: u32) -> Vec<bool> {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if strict.len() != n || faint.len() != n || n == 0 {
        return strict.to_vec();
    }
    // 弱い画素を膨らませてつなぎ、強い画素を含む連結成分だけを残す
    let faint_d = dilate(faint, wu, hu, ZONE_GROW_PX / 2);
    let mut keep = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    for i in 0..n {
        if strict[i] && !keep[i] {
            keep[i] = true;
            stack.push(i);
            while let Some(c) = stack.pop() {
                let (cx, cy) = ((c % wu) as i64, (c / wu) as i64);
                for dy in -1i64..=1 {
                    for dx in -1i64..=1 {
                        let (nx, ny) = (cx + dx, cy + dy);
                        if nx < 0 || ny < 0 || nx >= wu as i64 || ny >= hu as i64 {
                            continue;
                        }
                        let ni = ny as usize * wu + nx as usize;
                        if !keep[ni] && (faint_d[ni] || strict[ni]) {
                            keep[ni] = true;
                            stack.push(ni);
                        }
                    }
                }
            }
        }
    }
    (0..n).map(|i| strict[i] || (faint[i] && keep[i])).collect()
}

/// 覆い 1 つが、その手前 (先) に描かれた文字を隠している (染めている) 画素のマスク (画素ごと、
/// 外接矩形 `rect` の中だけ)。
/// - `alpha`: `text_alpha` の結果 (文字のアルファ)
/// - `t0b`: 文字だけの描画 (黒地)。文字の色 × アルファ
/// - `tcw`: 文字 + その覆いを、元の描画順で重ねた描画 (白地)
/// - `cw`: その覆いだけの描画 (白地)
///   文字が覆いより後に描かれていれば、`tcw` は、「覆いを先に描いて、その上に文字を描く」とした
///   画素 (`t0b + (1 − アルファ) × cw`) と一致する。違うのは、文字が覆いより先に描かれた画素だけ。
///   縁のぼけた画素でも、文字が覆いの後か先かを正しく見分ける (文字の中身だけでは、小さい文字で
///   画素が足りなくなる)。長さが合わなければ、すべて false。
pub fn hidden_mask(
    alpha: &[u8],
    t0b: &[u8],
    tcw: &[u8],
    cw: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
) -> Vec<bool> {
    hidden_mask_thr(alpha, t0b, tcw, cw, w, h, rect, HIDE_DIFF_THR)
}

/// `hidden_mask` のしきい値 `thr` (0-255) を指定できる版。小さい値にすると、覆いが文字をわずかに
/// 染めているだけの画素まで拾う (覆いを文字層に残す範囲の縁を決めるのに使う)。
#[allow(clippy::too_many_arguments)]
pub fn hidden_mask_thr(
    alpha: &[u8],
    t0b: &[u8],
    tcw: &[u8],
    cw: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
    thr: i32,
) -> Vec<bool> {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    let mut out = vec![false; n];
    if wu == 0
        || hu == 0
        || alpha.len() != n
        || [t0b.len(), tcw.len(), cw.len()].iter().any(|&l| l != n * 3)
    {
        return out;
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            let a = alpha[i] as i32;
            if a < TEXT_ALPHA_MIN as i32 {
                continue;
            }
            let o = i * 3;
            let diff = (0..3)
                .map(|c| {
                    let expected = t0b[o + c] as i32 + ((255 - a) * cw[o + c] as i32) / 255;
                    (tcw[o + c] as i32 - expected).abs()
                })
                .max()
                .unwrap_or(0);
            if diff > thr {
                out[i] = true;
            }
        }
    }
    out
}

/// マスク `hid` の画素のうち、覆い自身が不透明な画素の数 (`hidden_opacity` のマスク版)。
/// 戻り値: (マスクの画素数, そのうち覆いが不透明な画素数)。長さが合わなければ (0, 0)。
pub fn opaque_in_mask(
    hid: &[bool],
    cw: &[u8],
    cb: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
) -> (usize, usize) {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if wu == 0 || hu == 0 || hid.len() != n || cw.len() != n * 3 || cb.len() != n * 3 {
        return (0, 0);
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    let (mut hidden, mut opaque) = (0usize, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            if !hid[i] {
                continue;
            }
            hidden += 1;
            let o = i * 3;
            if (0..3).all(|c| (cw[o + c] as i32 - cb[o + c] as i32) <= OPAQUE_TRANS_MAX) {
                opaque += 1;
            }
        }
    }
    (hidden, opaque)
}

/// 覆いの層が「不透明」とみなす、白地・黒地の描画の差の上限 (0-255。アルファ 1 なら 0)
pub const OPAQUE_TRANS_MAX: i32 = 12;

/// 覆い 1 つが文字を隠している画素 (`count_hidden_text` と同じ条件) のうち、覆い自身が不透明な画素数。
/// 戻り値: (文字を隠している画素数, そのうち覆いが不透明な画素数)。
/// - `cw` / `cb`: その覆いだけを白地・黒地に描いたもの (覆いが塗らない画素は 255 / 0)
///   不透明な覆いは、背景に焼いて隠し直しパッチ (背景と同じ画素の写し) で再現できる。半透明な覆い
///   (ソフトマスクの帯・影など) は、パッチにすると文字まで画素になりぼやけるので、元のオブジェクトの
///   まま重ねる必要がある。長さが合わなければ (0, 0)。
#[allow(clippy::too_many_arguments)]
pub fn hidden_opacity(
    core: &[bool],
    t0w: &[u8],
    tcw: &[u8],
    cw: &[u8],
    cb: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
) -> (usize, usize) {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if wu == 0
        || hu == 0
        || core.len() != n
        || [t0w.len(), tcw.len(), cw.len(), cb.len()]
            .iter()
            .any(|&l| l != n * 3)
    {
        return (0, 0);
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    if x0 >= x1 || y0 >= y1 {
        return (0, 0);
    }
    let (mut hidden, mut opaque) = (0usize, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            if !core[i]
                || max_abs_diff(&t0w[i * 3..i * 3 + 3], &tcw[i * 3..i * 3 + 3]) <= HIDE_DIFF_THR
            {
                continue;
            }
            hidden += 1;
            let o = i * 3;
            if (0..3).all(|c| (cw[o + c] as i32 - cb[o + c] as i32) <= OPAQUE_TRANS_MAX) {
                opaque += 1;
            }
        }
    }
    (hidden, opaque)
}

/// 層分割の検証結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerCheck {
    /// 予測と nt が `LAYER_ERR_THR` を超えて食い違う画素数
    pub bad: usize,
    /// 覆い (アルファがある画素) が、文字の近くに掛かる画素数
    pub text_overlap: usize,
}

impl LayerCheck {
    /// 描画順を保てているか (予測との食い違いが少ないか)
    pub fn order_ok(&self, pixels: usize) -> bool {
        self.bad <= LAYER_BAD_BASE + pixels / LAYER_BAD_DIV
    }

    /// 描画順を保てていて、かつ覆いが文字に掛かっているか
    pub fn accepted(&self, pixels: usize) -> bool {
        self.order_ok(pixels) && self.text_overlap >= LAYER_MIN_OVERLAP
    }
}

/// 文字の画素 (`full` = 元のページ、`nt` = そこから文字を除いたもの。差がある画素) を
/// `r` 画素だけ四方に広げたマスクを返す。長さが合わなければ None。
pub fn text_near_mask(full: &[u8], nt: &[u8], w: u32, h: u32, r: usize) -> Option<Vec<bool>> {
    let (w, h) = (w as usize, h as usize);
    let n = w * h;
    if n == 0 || full.len() != n * 3 || nt.len() != n * 3 {
        return None;
    }
    let mut m = vec![false; n];
    for i in 0..n {
        m[i] = max_abs_diff(&full[i * 3..i * 3 + 3], &nt[i * 3..i * 3 + 3]) > TEXT_DIFF_THR;
    }
    if r == 0 {
        return Some(m);
    }
    // 横方向 → 縦方向の順に、半径 r の箱で広げる
    let mut hz = vec![false; n];
    for y in 0..h {
        let row = &m[y * w..(y + 1) * w];
        for x in 0..w {
            let lo = x.saturating_sub(r);
            let hi = (x + r).min(w - 1);
            hz[y * w + x] = row[lo..=hi].iter().any(|&b| b);
        }
    }
    let mut out = vec![false; n];
    for y in 0..h {
        let lo = y.saturating_sub(r);
        let hi = (y + r).min(h - 1);
        for x in 0..w {
            out[y * w + x] = (lo..=hi).any(|yy| hz[yy * w + x]);
        }
    }
    Some(out)
}

/// `mask` (w×h) の、矩形 `r = [x0, y0, x1, y1]` (画素座標、左上原点) の中の真の画素数。
/// 矩形は画像の範囲に切り詰める。
pub fn count_in_rect(mask: &[bool], w: u32, h: u32, r: [f64; 4]) -> usize {
    let (w, h) = (w as usize, h as usize);
    if mask.len() != w * h || w == 0 || h == 0 {
        return 0;
    }
    let x0 = r[0].floor().max(0.0) as usize;
    let y0 = r[1].floor().max(0.0) as usize;
    let x1 = (r[2].ceil().max(0.0) as usize).min(w);
    let y1 = (r[3].ceil().max(0.0) as usize).min(h);
    if x0 >= x1 || y0 >= y1 {
        return 0;
    }
    let mut n = 0;
    for y in y0..y1 {
        n += mask[y * w + x0..y * w + x1].iter().filter(|&&b| b).count();
    }
    n
}

/// 層分割を検証する (`layering_errors` で、食い違いの画素マスクも返す)。
/// - `nt`: 元の、文字を除いた描画
/// - `below`: そこから覆いも除いた描画 (覆いの下層)
/// - `cw` / `cb`: 覆いだけの描画を、白地・黒地に描いたもの
/// - `text_near`: `text_near_mask` の結果
///
/// 覆いの層の、チャンネルごとの (アルファ, 色) は
///   cw = A·C + (1−A)·255,  cb = A·C   →   (1−A) = (cw − cb) / 255
/// で復元でき、背景の上に重ねた予測は `cb + (cw − cb)/255 · below` になる。
/// 長さが合わなければ None。
pub fn layering_errors(
    nt: &[u8],
    below: &[u8],
    cw: &[u8],
    cb: &[u8],
    text_near: &[bool],
    w: u32,
    h: u32,
) -> Option<(LayerCheck, Vec<bool>)> {
    let n = (w as usize) * (h as usize);
    if n == 0
        || [nt.len(), below.len(), cw.len(), cb.len()]
            .iter()
            .any(|&l| l != n * 3)
        || text_near.len() != n
    {
        return None;
    }
    let (mut bad, mut overlap) = (0usize, 0usize);
    let mut err_mask = vec![false; n];
    for i in 0..n {
        let o = i * 3;
        let mut worst = 0i32;
        let mut covered = false;
        for c in 0..3 {
            let (wv, bv) = (cw[o + c] as i32, cb[o + c] as i32);
            // 覆いが塗らない画素は cw == 255, cb == 0 (透明)
            let trans = (wv - bv).clamp(0, 255);
            if trans < 250 {
                covered = true;
            }
            let pred = bv + (trans * below[o + c] as i32 + 127) / 255;
            worst = worst.max((pred - nt[o + c] as i32).abs());
        }
        if worst > LAYER_ERR_THR {
            bad += 1;
            err_mask[i] = true;
        }
        if covered && text_near[i] {
            overlap += 1;
        }
    }
    Some((
        LayerCheck {
            bad,
            text_overlap: overlap,
        },
        err_mask,
    ))
}

/// `layering_errors` の、食い違いの画素マスクを返さない版
pub fn check_layering(
    nt: &[u8],
    below: &[u8],
    cw: &[u8],
    cb: &[u8],
    text_near: &[bool],
    w: u32,
    h: u32,
) -> Option<LayerCheck> {
    layering_errors(nt, below, cw, cb, text_near, w, h).map(|(c, _)| c)
}

/// 行列の合成 (`a` を先に適用し、次に `b`)。PDF の [a b c d e f]
pub fn mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// 背景画像 (単位正方形に置く行列 `bg_m`、`tw`×`th` 画素) の部分矩形
/// (左上原点・画素単位 [x0,x1) × [y0,y1)) を、同じ位置に置く行列。
pub fn patch_matrix(
    bg_m: [f32; 6],
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    tw: u32,
    th: u32,
) -> [f32; 6] {
    let (tw, th) = (tw as f32, th as f32);
    let local = [
        (x1 - x0) as f32 / tw,
        0.0,
        0.0,
        (y1 - y0) as f32 / th,
        x0 as f32 / tw,
        1.0 - y1 as f32 / th,
    ];
    mul(local, bg_m)
}

/// 文字の縁取りとみなす図形の、塗りの内側の深さ (縁から何画素入っているか) の上限 (画素)。
/// 縁取り (文字の輪郭に沿った線・塗り) は細いので、深く入った画素がほとんどない。顔アイコンの
/// ような塊の図形は、縁から 10 画素以上深く入った画素が多い。
pub const HUG_MAX_DEPTH_PX: usize = 12;
/// 縁取りとみなす図形で、深さが `HUG_MAX_DEPTH_PX` を超える画素の割合の上限 (パーセント)
pub const HUG_DEEP_MAX_PCT: usize = 5;

/// 図形 1 つ (覆いだけを白地・黒地に描いた `cw` / `cb`) の塗り画素 (アルファが半分以上) の数と、
/// そのうち図形の縁から `min_depth` 画素より深く入った画素の数を返す。範囲は外接矩形 `rect`。
/// 範囲の外は塗りが無いものとして、縁との距離を測る (チャンファー距離: 縦横 3・斜め 4)。
/// 戻り値: (塗り画素数, 深い画素数)。長さが合わなければ (0, 0)。
pub fn deep_stats(
    cw: &[u8],
    cb: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
    min_depth: usize,
) -> (usize, usize) {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if wu == 0 || hu == 0 || cw.len() != n * 3 || cb.len() != n * 3 {
        return (0, 0);
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    if x1 <= x0 || y1 <= y0 {
        return (0, 0);
    }
    let (rw, rh) = (x1 - x0, y1 - y0);
    let mut fill = vec![false; rw * rh];
    let mut total = 0usize;
    for y in 0..rh {
        for x in 0..rw {
            let o = ((y0 + y) * wu + (x0 + x)) * 3;
            let a = (0..3)
                .map(|c| 255 - (cw[o + c] as i32 - cb[o + c] as i32).clamp(0, 255))
                .max()
                .unwrap_or(0);
            if a >= 128 {
                fill[y * rw + x] = true;
                total += 1;
            }
        }
    }
    if total == 0 {
        return (0, 0);
    }
    // チャンファー距離 (3-4)。範囲の外・塗りの無い画素は 0
    let mut d = vec![0u32; rw * rh];
    let at = |d: &Vec<u32>, x: isize, y: isize| -> u32 {
        if x < 0 || y < 0 || x >= rw as isize || y >= rh as isize {
            0
        } else {
            d[y as usize * rw + x as usize]
        }
    };
    for y in 0..rh as isize {
        for x in 0..rw as isize {
            if !fill[y as usize * rw + x as usize] {
                continue;
            }
            let v = (at(&d, x - 1, y) + 3)
                .min(at(&d, x, y - 1) + 3)
                .min(at(&d, x - 1, y - 1) + 4)
                .min(at(&d, x + 1, y - 1) + 4);
            d[y as usize * rw + x as usize] = v;
        }
    }
    for y in (0..rh as isize).rev() {
        for x in (0..rw as isize).rev() {
            if !fill[y as usize * rw + x as usize] {
                continue;
            }
            let cur = d[y as usize * rw + x as usize];
            let v = cur
                .min(at(&d, x + 1, y) + 3)
                .min(at(&d, x, y + 1) + 3)
                .min(at(&d, x + 1, y + 1) + 4)
                .min(at(&d, x - 1, y + 1) + 4);
            d[y as usize * rw + x as usize] = v;
        }
    }
    let lim = 3 * min_depth as u32;
    let deep = d.iter().filter(|&&v| v > lim).count();
    (total, deep)
}

/// 覆いを背景へ焼き込むとき、覆いが不透明とみなせる画素の、白地と黒地の描画の差の上限 (0-255)。
/// `OPAQUE_TRANS_MAX` より厳しくする。不透明な画素は、背景に焼いた上に同じ覆いを重ねても
/// 見え方がほぼ変わらない (二重に掛けた誤差が 4% 未満)。
pub const BAKE_TRANS_MAX: i32 = 8;

/// 文字層へ残す画像の覆い (顔隠しのアイコンなど) のうち、不透明な画素の位置を `out` に足す。
/// 覆いを背景から外したままだと、覆いの下の写真 (顔) が背景一枚画像にそのまま残る。
/// 覆いを外しても顔が見えないように、不透明な画素だけは背景へ焼き込む (`bake_pixels`)。
/// `cw` / `cb` はその覆いだけを白地・黒地に描いた画素 (RGB8、`w`×`h`)。`rect` は調べる範囲 (画素座標)。
/// 覆いが無い画素は、白地と黒地の差が 255 になるので数えない。長さが合わなければ何もしない。
pub fn opaque_cover_pixels(
    cw: &[u8],
    cb: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
    out: &mut Vec<u32>,
) {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if wu == 0 || hu == 0 || cw.len() != n * 3 || cb.len() != n * 3 || n > u32::MAX as usize {
        return;
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            let o = i * 3;
            if (0..3).all(|c| (cw[o + c] as i32 - cb[o + c] as i32) <= BAKE_TRANS_MAX) {
                out.push(i as u32);
            }
        }
    }
}

/// 覆いが掛かる画素 (白地・黒地のどちらかの描画に、覆いの色が出る画素) を調べる許容差
pub const FLAT_COVER_TOL: i32 = 8;
/// 覆いの下の描画で、隣り合う画素 (上下左右) の差がこれを超える画素は、模様・縁がある (平坦でない)
pub const FLAT_EDGE_TOL: i32 = 10;
/// 模様・縁がある画素が、覆いが掛かる画素のうち、これを超える割合 (%) なら、平坦でない
pub const FLAT_TEXTURED_MAX_PCT: usize = 5;
/// 模様・縁がある画素が、これ以下なら、割合によらず平坦 (細い線が写真の端をかするだけ、などを許す)
pub const FLAT_TEXTURED_MAX_PX: usize = 24;

/// 覆いの下が平坦 (単色・なだらかなグラデーションだけで、写真・イラストの縁がない) か。
/// 覆いが、文字と平坦な背景にしか重なっていなければ、覆いを外しても、隠れていたものは見えない。
/// 背景へ焼き込む (プライバシー保護の) 必要は無い。
/// `cw` / `cb` はその覆いだけを白地・黒地に描いた画素、`under` は、その覆いと文字を除いたページの描画
/// (RGB8、`w`×`h`)。`rect` は調べる範囲 (画素座標)。覆いが掛かる画素が無い・長さが合わないときは false
/// (焼き込む側に倒す)。
pub fn underlay_is_flat(
    cw: &[u8],
    cb: &[u8],
    under: &[u8],
    w: u32,
    h: u32,
    rect: [f64; 4],
) -> bool {
    let (wu, hu) = (w as usize, h as usize);
    let n = wu * hu;
    if wu == 0
        || hu == 0
        || cw.len() != n * 3
        || cb.len() != n * 3
        || under.len() != n * 3
        || n > u32::MAX as usize
    {
        return false;
    }
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[2].ceil().max(0.0) as usize).min(wu);
    let y1 = (rect[3].ceil().max(0.0) as usize).min(hu);
    let diff = |a: usize, b: usize| -> i32 {
        (0..3)
            .map(|c| (under[a * 3 + c] as i32 - under[b * 3 + c] as i32).abs())
            .max()
            .unwrap_or(0)
    };
    let (mut covered, mut textured) = (0usize, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * wu + x;
            let o = i * 3;
            let hit = (0..3).any(|c| {
                255 - cw[o + c] as i32 > FLAT_COVER_TOL || cb[o + c] as i32 > FLAT_COVER_TOL
            });
            if !hit {
                continue;
            }
            covered += 1;
            let mut t = false;
            if x > 0 {
                t |= diff(i, i - 1) > FLAT_EDGE_TOL;
            }
            if x + 1 < wu {
                t |= diff(i, i + 1) > FLAT_EDGE_TOL;
            }
            if y > 0 {
                t |= diff(i, i - wu) > FLAT_EDGE_TOL;
            }
            if y + 1 < hu {
                t |= diff(i, i + wu) > FLAT_EDGE_TOL;
            }
            if t {
                textured += 1;
            }
        }
    }
    covered > 0
        && (textured <= FLAT_TEXTURED_MAX_PX || textured * 100 <= covered * FLAT_TEXTURED_MAX_PCT)
}

/// `idx` の画素の背景 `bg` を、覆いを含む描画 `nt` の画素に置き換える。置き換えた画素数を返す。
/// 長さが合わないときは何もしない (0)。
pub fn bake_pixels(bg: &mut [u8], nt: &[u8], idx: &[u32]) -> usize {
    if bg.len() != nt.len() || !bg.len().is_multiple_of(3) {
        return 0;
    }
    let n = bg.len() / 3;
    let mut done = 0usize;
    for &i in idx {
        let i = i as usize;
        if i < n {
            bg[i * 3..i * 3 + 3].copy_from_slice(&nt[i * 3..i * 3 + 3]);
            done += 1;
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_fixture(w: usize, h: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        // 白地・黒地の描画: 中央の縦線 (x = 10) だけ覆いの色 (金色)。下は緑一色
        let n = w * h;
        let mut cw = vec![255u8; n * 3];
        let mut cb = vec![0u8; n * 3];
        for y in 0..h {
            let o = (y * w + 10) * 3;
            cw[o..o + 3].copy_from_slice(&[219, 168, 19]);
            cb[o..o + 3].copy_from_slice(&[219, 168, 19]);
        }
        let mut under = vec![0u8; n * 3];
        for i in 0..n {
            under[i * 3..i * 3 + 3].copy_from_slice(&[93, 142, 85]);
        }
        (cw, cb, under)
    }

    #[test]
    fn cover_over_flat_background_is_flat() {
        let (cw, cb, under) = flat_fixture(32, 64);
        assert!(underlay_is_flat(
            &cw,
            &cb,
            &under,
            32,
            64,
            [0.0, 0.0, 32.0, 64.0]
        ));
    }

    #[test]
    fn cover_over_photo_like_edges_is_not_flat() {
        let (cw, cb, mut under) = flat_fixture(32, 64);
        // 覆いの下に、縦に連なる縁 (明暗の境目) がある
        for y in 0..64 {
            for x in 0..10 {
                under[(y * 32 + x) * 3..(y * 32 + x) * 3 + 3].copy_from_slice(&[240, 220, 200]);
            }
        }
        assert!(!underlay_is_flat(
            &cw,
            &cb,
            &under,
            32,
            64,
            [0.0, 0.0, 32.0, 64.0]
        ));
    }

    #[test]
    fn flat_check_is_conservative_without_cover_or_with_bad_lengths() {
        let (cw, cb, under) = flat_fixture(32, 64);
        let blank_w = vec![255u8; 32 * 64 * 3];
        let blank_b = vec![0u8; 32 * 64 * 3];
        assert!(!underlay_is_flat(
            &blank_w,
            &blank_b,
            &under,
            32,
            64,
            [0.0, 0.0, 32.0, 64.0]
        ));
        assert!(!underlay_is_flat(
            &cw,
            &cb,
            &under[..10],
            32,
            64,
            [0.0, 0.0, 32.0, 64.0]
        ));
    }

    fn solid(w: u32, h: u32, v: u8) -> Vec<u8> {
        vec![v; (w * h * 3) as usize]
    }

    fn fill(img: &mut [u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32, v: u8) {
        for y in y0..y1 {
            for x in x0..x1 {
                let o = ((y * w + x) * 3) as usize;
                img[o..o + 3].fill(v);
            }
        }
    }

    #[test]
    fn no_diff_no_patch() {
        let (w, h) = (64, 48);
        let bg = solid(w, h, 255);
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 20, 14, 0);
        let mut full = bg.clone();
        fill(&mut full, w, 10, 10, 20, 14, 0); // 元でも見えている文字
        let p = compute_patches(&full, &bg, &comp, &bg, w, h, &Params::default(), None);
        assert!(p.is_empty());
    }

    #[test]
    fn hidden_text_is_covered_with_background() {
        let (w, h) = (64, 48);
        let mut bg = solid(w, h, 255);
        fill(&mut bg, w, 0, 0, 64, 48, 200); // 背景は灰色
        let nt = bg.clone();
        let full = bg.clone(); // 元では文字は見えない
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 20, 14, 0); // 出力では文字が見える
        let ps = compute_patches(&full, &nt, &comp, &bg, w, h, &Params::default(), None);
        assert_eq!(ps.len(), 1);
        let p = &ps[0];
        // 文字を含み、縁の膨張分 (2) だけ広い
        assert!(p.x0 <= 10 && p.y0 <= 10 && p.x0 + p.w >= 20 && p.y0 + p.h >= 14);
        assert!(p.x0 >= 8 && p.y0 >= 8);
        // 文字の位置のパッチ画素は背景と同じ、マスクは 255
        let (lx, ly) = (12 - p.x0, 11 - p.y0);
        let o = (ly * p.w + lx) as usize;
        assert_eq!(&p.rgb[o * 3..o * 3 + 3], &[200, 200, 200]);
        assert_eq!(p.mask[o], 255);
    }

    #[test]
    fn text_that_is_visible_in_the_original_is_never_baked() {
        let (w, h) = (64, 48);
        let bg = solid(w, h, 255);
        let nt = bg.clone();
        let mut full = bg.clone();
        fill(&mut full, w, 10, 10, 20, 14, 180); // 薄く見えていた (半透明の覆いの下)
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 20, 14, 0); // 出力では濃く見える
        // 元でも文字が見えている画素は、パッチにしない (文字を画素として焼き込まない)。
        // 半透明の覆いは、元のオブジェクトのまま文字層に重ねて再現する
        let ps = compute_patches(&full, &nt, &comp, &bg, w, h, &Params::default(), None);
        assert!(ps.is_empty());
    }

    #[test]
    fn patch_does_not_spread_onto_text_that_is_visible_in_the_original() {
        let (w, h) = (64, 48);
        let mut bg = solid(w, h, 255);
        fill(&mut bg, w, 0, 0, 64, 48, 200);
        let nt = bg.clone();
        let mut full = bg.clone();
        fill(&mut full, w, 20, 10, 30, 14, 0); // x=20..30 は元でも文字が見える
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 30, 14, 0); // 出力では x=10..30 に文字
        let ps = compute_patches(&full, &nt, &comp, &bg, w, h, &Params::default(), None);
        assert_eq!(ps.len(), 1);
        let p = &ps[0];
        let at = |x: u32, y: u32| -> u8 {
            if x >= p.x0 && x < p.x0 + p.w && y >= p.y0 && y < p.y0 + p.h {
                p.mask[((y - p.y0) * p.w + (x - p.x0)) as usize]
            } else {
                0
            }
        };
        // 隠れていた x=10..20 はパッチ。膨張・ぼかしで、見えているべき文字 (x>=20) は置き換えない
        assert_eq!(at(15, 11), 255);
        assert_eq!(at(19, 11), 255);
        assert_eq!(at(20, 11), 0);
        assert_eq!(at(21, 11), 0);
        assert_eq!(at(25, 12), 0);
    }

    #[test]
    fn patch_edge_is_feathered_toward_background() {
        let (w, h) = (64, 48);
        let mut bg = solid(w, h, 255);
        fill(&mut bg, w, 0, 0, 64, 48, 200);
        let nt = bg.clone();
        let full = bg.clone(); // 元では文字は見えない
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 20, 14, 0);
        let ps = compute_patches(&full, &nt, &comp, &bg, w, h, &Params::default(), None);
        assert_eq!(ps.len(), 1);
        let p = &ps[0];
        let at = |x: u32, y: u32| p.mask[((y - p.y0) * p.w + (x - p.x0)) as usize];
        // 文字の中は 255、外へ 2 画素かけて 0 へ落ちる (段差の線にならない)
        assert_eq!(at(10, 11), 255);
        assert!(at(9, 11) > 0 && at(9, 11) < 255);
        assert!(at(8, 11) > 0 && at(8, 11) < at(9, 11));
        assert!(p.x0 >= 8 && p.y0 >= 8);
        // 縁の画素のパッチ画素は背景と同じ (ぼかしても色は変わらない)
        let o = (((11 - p.y0) * p.w + (9 - p.x0)) * 3) as usize;
        assert_eq!(&p.rgb[o..o + 3], &[200, 200, 200]);
    }

    #[test]
    fn grow_zone_follows_faint_tail_but_not_isolated_noise() {
        let (w, h) = (40u32, 8u32);
        let n = (w * h) as usize;
        let mut strict = vec![false; n];
        let mut faint = vec![false; n];
        let set = |m: &mut Vec<bool>, x0: u32, x1: u32| {
            for y in 3..5u32 {
                for x in x0..x1 {
                    m[(y * w + x) as usize] = true;
                }
            }
        };
        set(&mut strict, 5, 10); // 強い判定
        set(&mut faint, 5, 10);
        set(&mut faint, 10, 20); // 弱い判定の裾 (つながっている)
        set(&mut faint, 33, 36); // 離れたノイズ
        let z = grow_zone_mask(&strict, &faint, w, h);
        let at = |x: u32, y: u32| z[(y * w + x) as usize];
        assert!(at(7, 3), "strict stays");
        assert!(at(15, 3), "faint tail connected to strict is added");
        assert!(at(19, 4));
        assert!(!at(20, 3), "beyond the faint tail is not added");
        assert!(!at(34, 3), "isolated faint noise is not added");
    }

    #[test]
    fn hidden_mask_thr_picks_fainter_changes() {
        let (w, h) = (8u32, 1u32);
        let n = (w * h) as usize;
        let alpha = vec![255u8; n];
        let t0b = vec![0u8; n * 3]; // 文字の色 (黒地)
        let cw = vec![200u8; n * 3]; // 覆いだけ (白地)
        // 期待値 = t0b + (255-a)*cw/255 = 0。 tcw が 0 から離れた分が差
        let mut tcw = vec![0u8; n * 3];
        for c in 0..3 {
            tcw[2 * 3 + c] = 30; // 差 30 (強い)
            tcw[4 * 3 + c] = 8; // 差 8 (弱い)
            tcw[6 * 3 + c] = 2; // 差 2 (どちらでもない)
        }
        let rect = [0.0, 0.0, 8.0, 1.0];
        let strict = hidden_mask(&alpha, &t0b, &tcw, &cw, w, h, rect);
        let faint = hidden_mask_thr(&alpha, &t0b, &tcw, &cw, w, h, rect, ZONE_FAINT_THR);
        assert_eq!(
            strict,
            vec![false, false, true, false, false, false, false, false]
        );
        assert_eq!(
            faint,
            vec![false, false, true, false, true, false, false, false]
        );
    }

    #[test]
    fn seam_patch_covers_the_zone_edge_but_never_text() {
        let (w, h) = (60u32, 40u32);
        let n = (w * h) as usize;
        let mut nt = vec![0u8; n * 3];
        for i in 0..n {
            nt[i * 3] = 120;
            nt[i * 3 + 1] = 80;
            nt[i * 3 + 2] = 40;
        }
        let mut ink = vec![false; n];
        // 範囲 (20,10)-(40,30) の右辺 (x=40 付近) を、文字が縦に横切る (x=39..42, y=18..22)
        for y in 18..22u32 {
            for x in 39..42u32 {
                ink[(y * w + x) as usize] = true;
            }
        }
        let zones = [[20.0, 10.0, 40.0, 30.0]];
        let ps = seam_patches(&nt, &ink, &zones, w, h, 8);
        assert!(!ps.is_empty());
        let at = |x: u32, y: u32| -> u8 {
            for p in &ps {
                if x >= p.x0 && x < p.x0 + p.w && y >= p.y0 && y < p.y0 + p.h {
                    let a = p.mask[((y - p.y0) * p.w + (x - p.x0)) as usize];
                    if a > 0 {
                        return a;
                    }
                }
            }
            0
        };
        // 右辺の外側 (x=41) の、文字から離れた画素: 帯の中なので 255
        assert_eq!(at(41, 12), 255);
        // 右辺の内側 (x=38): 帯の中
        assert_eq!(at(38, 12), 255);
        // 範囲の中心 (内側の矩形) は帯ではない
        assert_eq!(at(30, 20), 0);
        // 範囲から離れた画素は 0
        assert_eq!(at(55, 5), 0);
        // 文字の画素と、その近く (膨張 2 画素) には置かない
        assert_eq!(at(40, 20), 0);
        assert_eq!(at(40, 19), 0);
        // 縁は薄くなって 0 へ落ちる (外側の帯の外)
        let outer = at(44, 12);
        assert!(outer > 0 && outer < 255, "feathered: {outer}");
        // パッチの画素は nt のまま
        let p = &ps[0];
        let o = (((12 - p.y0) * p.w + (41 - p.x0)) * 3) as usize;
        if 41 >= p.x0 && 41 < p.x0 + p.w && 12 >= p.y0 && 12 < p.y0 + p.h {
            assert_eq!(&p.rgb[o..o + 3], &[120, 80, 40]);
        }
    }

    #[test]
    fn seam_patches_ignore_bad_input() {
        let nt = vec![0u8; 10 * 10 * 3];
        let ink = vec![false; 10 * 10];
        assert!(seam_patches(&nt, &ink, &[], 10, 10, 8).is_empty());
        assert!(seam_patches(&nt, &ink[..50], &[[1.0, 1.0, 5.0, 5.0]], 10, 10, 8).is_empty());
    }

    #[test]
    fn layering_matches_when_cover_is_on_top() {
        let (w, h) = (40u32, 30u32);
        let below = solid(w, h, 200);
        // 覆い: 赤 (255,0,0) をアルファ 0.5 で、(10..30, 10..20) に
        let (mut cw, mut cb) = (solid(w, h, 255), solid(w, h, 0));
        let mut nt = below.clone();
        for y in 10..20 {
            for x in 10..30 {
                let o = ((y * w + x) * 3) as usize;
                // 白地: 0.5·C + 0.5·255, 黒地: 0.5·C
                cw[o..o + 3].copy_from_slice(&[255, 128, 128]);
                cb[o..o + 3].copy_from_slice(&[128, 0, 0]);
                // 元の nt: 背景 200 の上に重ねた結果
                nt[o..o + 3].copy_from_slice(&[228, 100, 100]);
            }
        }
        let mut near = vec![false; (w * h) as usize];
        for x in 5..35 {
            near[(12 * w + x) as usize] = true;
        }
        let c = check_layering(&nt, &below, &cw, &cb, &near, w, h).unwrap();
        assert_eq!(c.bad, 0);
        assert_eq!(c.text_overlap, 20);
        assert!(c.accepted((w * h) as usize) == (c.text_overlap >= LAYER_MIN_OVERLAP));
    }

    #[test]
    fn layering_detects_later_paint_hiding_the_cover() {
        let (w, h) = (200u32, 100u32);
        let below = solid(w, h, 200);
        let (mut cw, mut cb) = (solid(w, h, 255), solid(w, h, 0));
        // 覆いは広い範囲を塗るが、元の描画では、後から描かれた不透明な図形 (nt が青) で隠れている
        let mut nt = below.clone();
        for y in 10..90 {
            for x in 10..190 {
                let o = ((y * w + x) * 3) as usize;
                cw[o..o + 3].copy_from_slice(&[255, 128, 128]);
                cb[o..o + 3].copy_from_slice(&[128, 0, 0]);
                nt[o..o + 3].copy_from_slice(&[0, 0, 255]);
            }
        }
        let near = vec![true; (w * h) as usize];
        let c = check_layering(&nt, &below, &cw, &cb, &near, w, h).unwrap();
        assert!(c.bad > 10_000);
        assert!(!c.accepted((w * h) as usize));
    }

    #[test]
    fn layering_errors_mark_the_mismatching_pixels() {
        let (w, h) = (30u32, 20u32);
        let below = solid(w, h, 200);
        let (mut cw, mut cb) = (solid(w, h, 255), solid(w, h, 0));
        let mut nt = below.clone();
        // 覆いが (5..15, 5..15) を塗るが、nt ではその右半分が後から別の図形で隠されている
        for y in 5..15 {
            for x in 5..15 {
                let o = ((y * w + x) * 3) as usize;
                cw[o..o + 3].copy_from_slice(&[255, 128, 128]);
                cb[o..o + 3].copy_from_slice(&[128, 0, 0]);
                let v: [u8; 3] = if x < 10 { [228, 100, 100] } else { [0, 0, 255] };
                nt[o..o + 3].copy_from_slice(&v);
            }
        }
        let near = vec![true; (w * h) as usize];
        let (c, m) = layering_errors(&nt, &below, &cw, &cb, &near, w, h).unwrap();
        assert_eq!(c.bad, 50);
        assert!(m[(10 * w + 12) as usize]);
        assert!(!m[(10 * w + 7) as usize]);
        assert_eq!(m.iter().filter(|&&b| b).count(), 50);
    }

    #[test]
    fn cover_away_from_text_is_not_accepted() {
        let (w, h) = (60u32, 40u32);
        let below = solid(w, h, 255);
        let (mut cw, mut cb) = (solid(w, h, 255), solid(w, h, 0));
        let mut nt = below.clone();
        for y in 5..35 {
            for x in 5..55 {
                let o = ((y * w + x) * 3) as usize;
                cw[o..o + 3].copy_from_slice(&[255, 200, 200]);
                cb[o..o + 3].copy_from_slice(&[0, 0, 0]);
                nt[o..o + 3].copy_from_slice(&[255, 200, 200]);
            }
        }
        // 文字は覆いから離れた隅だけ
        let mut full = nt.clone();
        full[0] = 0;
        let near = text_near_mask(&full, &nt, w, h, LAYER_TEXT_DILATE).unwrap();
        let c = check_layering(&nt, &below, &cw, &cb, &near, w, h).unwrap();
        assert_eq!(c.bad, 0);
        assert!(c.text_overlap < LAYER_MIN_OVERLAP);
        assert!(!c.accepted((w * h) as usize));
    }

    #[test]
    fn count_in_rect_clips_to_image() {
        let (w, h) = (10u32, 8u32);
        let mut m = vec![false; (w * h) as usize];
        m[(2 * w + 3) as usize] = true;
        m[(7 * w + 9) as usize] = true;
        assert_eq!(count_in_rect(&m, w, h, [3.0, 2.0, 4.0, 3.0]), 1);
        assert_eq!(count_in_rect(&m, w, h, [-5.0, -5.0, 100.0, 100.0]), 2);
        assert_eq!(count_in_rect(&m, w, h, [4.0, 3.0, 9.0, 7.0]), 0);
        assert_eq!(count_in_rect(&m, w, h, [50.0, 50.0, 60.0, 60.0]), 0);
    }

    #[test]
    fn text_near_mask_dilates() {
        let (w, h) = (20u32, 20u32);
        let nt = solid(w, h, 255);
        let mut full = nt.clone();
        let o = ((10 * w + 10) * 3) as usize;
        full[o..o + 3].copy_from_slice(&[0, 0, 0]);
        let m = text_near_mask(&full, &nt, w, h, 2).unwrap();
        assert!(m[(10 * w + 10) as usize] && m[(12 * w + 12) as usize] && m[(8 * w + 8) as usize]);
        assert!(!m[(13 * w + 10) as usize]);
    }

    #[test]
    fn far_regions_make_separate_patches() {
        let (w, h) = (256, 128);
        let bg = solid(w, h, 255);
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 20, 14, 0);
        fill(&mut comp, w, 200, 100, 210, 104, 0);
        let ps = compute_patches(&bg, &bg, &comp, &bg, w, h, &Params::default(), None);
        assert_eq!(ps.len(), 2);
    }

    #[test]
    fn size_mismatch_is_ignored() {
        let bg = solid(8, 8, 255);
        let ps = compute_patches(&bg, &bg, &bg[..10], &bg, 8, 8, &Params::default(), None);
        assert!(ps.is_empty());
    }

    #[test]
    fn matrix_for_unrotated_background() {
        // 背景: 画素 100x50 を [0,0]-[200,100] pt に置く
        let m = [200.0, 0.0, 0.0, 100.0, 0.0, 0.0];
        // 左上 (0,0)-(50,25) の画素 → 左上 4 分の 1 = x:[0,100], y:[50,100]
        let q = patch_matrix(m, 0, 0, 50, 25, 100, 50);
        assert_eq!(q, [100.0, 0.0, 0.0, 50.0, 0.0, 50.0]);
    }

    #[test]
    fn text_core_mask_finds_white_and_black_text() {
        let (w, h) = (4u32, 1u32);
        // 画素 0: 文字なし, 1: 黒い文字, 2: 白い文字, 3: 縁 (アルファ 0.5)
        let t0w = [255, 255, 255, 0, 0, 0, 255, 255, 255, 128, 128, 128];
        let t0b = [0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 0, 0];
        let m = text_core_mask(&t0w, &t0b, w, h).unwrap();
        assert_eq!(m, vec![false, true, true, false]);
        assert!(text_core_mask(&t0w[..9], &t0b, w, h).is_none());
    }

    #[test]
    fn hidden_text_counts_only_text_drawn_before_the_cover() {
        let (w, h) = (6u32, 2u32);
        let n = (w * h) as usize;
        let mut core = vec![false; n];
        // 上の行 0..3 = 覆いより前の文字、下の行 3..6 = 覆いより後の文字
        core[..3].fill(true);
        for x in 3..6 {
            core[w as usize + x] = true;
        }
        let t0w = solid(w, h, 0);
        let mut tcw = solid(w, h, 0);
        // 覆い (白い塗り) が全面に掛かり、前の文字だけが隠れる (後の文字は文字が上に来る)
        for i in 0..n {
            tcw[i * 3..i * 3 + 3].fill(255);
        }
        for x in 3..6 {
            let i = w as usize + x;
            tcw[i * 3..i * 3 + 3].fill(0);
        }
        let all = [0.0, 0.0, w as f64, h as f64];
        assert_eq!(count_hidden_text(&core, &t0w, &tcw, w, h, all), 3);
        // 外接矩形が文字に掛からなければ 0
        assert_eq!(
            count_hidden_text(&core, &t0w, &tcw, w, h, [3.0, 0.0, 6.0, 1.0]),
            0
        );
        // 長さが合わなければ 0
        assert_eq!(count_hidden_text(&core, &t0w[..6], &tcw, w, h, all), 0);
    }

    #[test]
    fn hidden_opacity_separates_opaque_from_translucent_covers() {
        let (w, h) = (4u32, 1u32);
        let core = vec![true; 4];
        let t0w = solid(w, h, 0);
        let tcw = solid(w, h, 200); // 全画素で文字が変わる (隠れる・染まる)
        let all = [0.0, 0.0, 4.0, 1.0];
        // 不透明な覆い: cw == cb
        let cw = solid(w, h, 200);
        let cb = solid(w, h, 200);
        assert_eq!(
            hidden_opacity(&core, &t0w, &tcw, &cw, &cb, w, h, all),
            (4, 4)
        );
        // 半透明な覆い (アルファ約 0.5): cw − cb ≈ 128
        let cw = solid(w, h, 228);
        let cb = solid(w, h, 100);
        assert_eq!(
            hidden_opacity(&core, &t0w, &tcw, &cw, &cb, w, h, all),
            (4, 0)
        );
        // 長さが合わなければ (0, 0)
        assert_eq!(
            hidden_opacity(&core, &t0w, &tcw, &cw[..6], &cb, w, h, all),
            (0, 0)
        );
    }

    #[test]
    fn hidden_text_rects_split_far_lines_and_wrap_only_hidden_pixels() {
        let (w, h) = (64u32, 64u32);
        let n = (w * h) as usize;
        let mut core = vec![false; n];
        let t0w = solid(w, h, 0);
        let mut tcw = solid(w, h, 0);
        // 離れた 2 か所 (4,4)-(8,6) と (50,50)-(54,52) が隠される。(30,30) は文字が上に描かれ、変わらない
        for &(x0, y0, x1, y1, hide) in &[
            (4usize, 4usize, 8usize, 6usize, true),
            (50, 50, 54, 52, true),
            (30, 30, 34, 32, false),
        ] {
            for y in y0..y1 {
                for x in x0..x1 {
                    core[y * w as usize + x] = true;
                    if hide {
                        let i = y * w as usize + x;
                        tcw[i * 3..i * 3 + 3].fill(255);
                    }
                }
            }
        }
        let all = [0.0, 0.0, w as f64, h as f64];
        let r = hidden_text_rects(&core, &t0w, &tcw, w, h, all, 8, 2);
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r.contains(&[2.0, 2.0, 10.0, 8.0]), "{r:?}");
        assert!(r.contains(&[48.0, 48.0, 56.0, 54.0]), "{r:?}");
        // 外接矩形に掛からなければ空 / 長さが合わなければ空
        assert!(
            hidden_text_rects(&core, &t0w, &tcw, w, h, [20.0, 20.0, 40.0, 40.0], 8, 2).is_empty()
        );
        assert!(hidden_text_rects(&core, &t0w[..6], &tcw, w, h, all, 8, 2).is_empty());
    }

    #[test]
    fn patches_stay_inside_the_allowed_zone() {
        let (w, h) = (256, 128);
        let bg = solid(w, h, 255);
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 20, 14, 0);
        fill(&mut comp, w, 200, 100, 210, 104, 0);
        // 左上の範囲だけを許す: 右下の差は無視される
        let mut allowed = vec![false; (w * h) as usize];
        for y in 0..40usize {
            for x in 0..60usize {
                allowed[y * w as usize + x] = true;
            }
        }
        let ps = compute_patches(
            &bg,
            &bg,
            &comp,
            &bg,
            w,
            h,
            &Params::default(),
            Some(&allowed),
        );
        assert_eq!(ps.len(), 1);
        assert!(ps[0].x0 < 60);
        // 範囲の長さが合わなければ何も置かない
        assert!(
            compute_patches(
                &bg,
                &bg,
                &comp,
                &bg,
                w,
                h,
                &Params::default(),
                Some(&allowed[..10])
            )
            .is_empty()
        );
    }

    #[test]
    fn hug_stats_counts_painted_pixels_near_text() {
        let (w, h) = (8u32, 1u32);
        // 画素 0-3 を塗る (アルファ 1): 白地 = 黒地。画素 4-7 は塗らない: 白地 255、黒地 0
        let mut cw = vec![255u8; 8 * 3];
        let mut cb = vec![0u8; 8 * 3];
        for i in 0..4 {
            cw[i * 3..i * 3 + 3].fill(10);
            cb[i * 3..i * 3 + 3].fill(10);
        }
        // 文字の近くは、画素 0-1 だけ
        let mut near = vec![false; 8];
        near[0] = true;
        near[1] = true;
        let all = [0.0, 0.0, 8.0, 1.0];
        assert_eq!(hug_stats(&near, &cw, &cb, w, h, all), (4, 2));
        // 長さが合わなければ (0, 0)
        assert_eq!(hug_stats(&near[..4], &cw, &cb, w, h, all), (0, 0));
    }

    #[test]
    fn hidden_mask_tells_cover_after_text_from_cover_before_text() {
        let (w, h) = (4u32, 1u32);
        // 画素 0: 文字 (黒、アルファ 1)、1: 縁 (黒、アルファ 0.5)、2: 文字なし、3: 文字 (黒、アルファ 1)
        let t0w = [0, 0, 0, 128, 128, 128, 255, 255, 255, 0, 0, 0];
        let t0b = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let alpha = text_alpha(&t0w, &t0b, w, h).unwrap();
        // 覆いは全面の白 50% (白地に重ねると白): cw = 255。文字の後に覆いを重ねる: 文字は薄まる
        let cw = [255u8; 12];
        // 実際の描画 (文字 → 覆い): 黒 → 0.5 白 = 128。縁 (0.5 黒) → 0.5×128 + 0.5×255 ≈ 191。文字なし → 255。
        // ただし画素 3 は、覆いより後に文字が描かれるので、黒のまま
        let tcw = [128, 128, 128, 191, 191, 191, 255, 255, 255, 0, 0, 0];
        let all = [0.0, 0.0, 4.0, 1.0];
        let m = hidden_mask(&alpha, &t0b, &tcw, &cw, w, h, all);
        assert_eq!(m, vec![true, true, false, false]);
        assert_eq!(count_changed_text(&alpha, &t0w, &tcw, w, h, all), 2);
        // 長さが合わなければ、すべて false
        assert_eq!(
            hidden_mask(&alpha, &t0b[..6], &tcw, &cw, w, h, all),
            vec![false; 4]
        );
    }

    #[test]
    fn rects_from_mask_matches_hidden_text_rects() {
        let (w, h) = (32u32, 16u32);
        let mut hid = vec![false; (w * h) as usize];
        for y in 4..6usize {
            for x in 4..8usize {
                hid[y * w as usize + x] = true;
            }
        }
        let r = rects_from_mask(&hid, w, h, [0.0, 0.0, w as f64, h as f64], 8, 2);
        assert_eq!(r, vec![[2.0, 2.0, 10.0, 8.0]]);
        assert!(rects_from_mask(&hid[..10], w, h, [0.0, 0.0, 8.0, 8.0], 8, 2).is_empty());
    }

    #[test]
    fn opaque_cover_pixels_picks_only_opaque_pixels() {
        let (w, h) = (8, 4);
        let mut cw = solid(w, h, 255);
        let mut cb = solid(w, h, 0);
        // x 0..3: 不透明な覆い (白地でも黒地でも同じ色)
        fill(&mut cw, w, 0, 0, 3, 4, 90);
        fill(&mut cb, w, 0, 0, 3, 4, 90);
        // x 3..5: 半透明な覆い (差が大きい)
        fill(&mut cw, w, 3, 0, 5, 4, 200);
        fill(&mut cb, w, 3, 0, 5, 4, 100);
        // x 5..8: 覆いが無い (白 / 黒のまま)
        let mut out = Vec::new();
        opaque_cover_pixels(&cw, &cb, w, h, [0.0, 0.0, w as f64, h as f64], &mut out);
        assert_eq!(out.len(), 12);
        assert!(out.iter().all(|&i| (i % w) < 3));
        // 範囲を絞ると、その中だけ
        let mut part = Vec::new();
        opaque_cover_pixels(&cw, &cb, w, h, [1.0, 1.0, 2.0, 3.0], &mut part);
        assert_eq!(part, vec![9, 17]);
        // 長さが合わなければ何もしない
        let mut none = Vec::new();
        opaque_cover_pixels(&cw[..10], &cb, w, h, [0.0, 0.0, 8.0, 4.0], &mut none);
        assert!(none.is_empty());
    }

    #[test]
    fn bake_pixels_copies_only_listed_pixels() {
        let (w, h) = (4, 2);
        let mut bg = solid(w, h, 10);
        let nt = solid(w, h, 200);
        let n = bake_pixels(&mut bg, &nt, &[0, 5, 99]);
        assert_eq!(n, 2);
        assert_eq!(&bg[0..3], &[200, 200, 200]);
        assert_eq!(&bg[3..6], &[10, 10, 10]);
        assert_eq!(&bg[15..18], &[200, 200, 200]);
        // 長さが合わなければ何もしない
        let mut short = vec![10u8; 6];
        assert_eq!(bake_pixels(&mut short, &nt, &[0]), 0);
        assert_eq!(short, vec![10u8; 6]);
    }

    #[test]
    fn deep_stats_separates_blob_from_thin_outline() {
        let (w, h) = (80u32, 80u32);
        // 塊 (50×50 の塗り): 縁から深く入った画素が多い
        let mut cw = solid(w, h, 255);
        let mut cb = solid(w, h, 0);
        fill(&mut cw, w, 10, 10, 60, 60, 200);
        fill(&mut cb, w, 10, 10, 60, 60, 200);
        let (total, deep) = deep_stats(&cw, &cb, w, h, [0.0, 0.0, 80.0, 80.0], HUG_MAX_DEPTH_PX);
        assert_eq!(total, 2500);
        assert!(deep * 100 > total * HUG_DEEP_MAX_PCT);
        // 細い枠 (幅 5 の輪): 深い画素はない
        let mut cw = solid(w, h, 255);
        let mut cb = solid(w, h, 0);
        for (x0, y0, x1, y1) in [
            (10, 10, 60, 15),
            (10, 55, 60, 60),
            (10, 10, 15, 60),
            (55, 10, 60, 60),
        ] {
            fill(&mut cw, w, x0, y0, x1, y1, 200);
            fill(&mut cb, w, x0, y0, x1, y1, 200);
        }
        let (total, deep) = deep_stats(&cw, &cb, w, h, [0.0, 0.0, 80.0, 80.0], HUG_MAX_DEPTH_PX);
        assert!(total > 0);
        assert_eq!(deep, 0);
        // 長さが合わなければ (0, 0)
        assert_eq!(
            deep_stats(&cw[..9], &cb, w, h, [0.0, 0.0, 8.0, 8.0], 12),
            (0, 0)
        );
    }

    #[test]
    fn patch_rgb_has_no_text_color_where_the_patch_is_transparent() {
        let (w, h) = (64u32, 48u32);
        let mut bg = solid(w, h, 255);
        fill(&mut bg, w, 0, 0, 64, 48, 200);
        let nt = bg.clone();
        let mut full = bg.clone();
        fill(&mut full, w, 15, 12, 16, 13, 0); // 元で見えている文字の画素 (覆いの中に 1 つ)
        let mut comp = bg.clone();
        fill(&mut comp, w, 10, 10, 20, 14, 0); // 出力では範囲の全体に文字が見える
        let ps = compute_patches(&full, &nt, &comp, &bg, w, h, &Params::default(), None);
        assert_eq!(ps.len(), 1);
        let p = &ps[0];
        // 元でも文字が見えている画素は、パッチを重ねない (アルファ 0)。その画素の色も、文字の色にしない
        let o = ((12 - p.y0) * p.w + (15 - p.x0)) as usize;
        assert_eq!(p.mask[o], 0);
        // アルファ 0 の画素は、どれも文字の色 (0) でなく、文字を含まない描画 (nt) の色
        let mut n_zero = 0;
        for (i, &m) in p.mask.iter().enumerate() {
            if m == 0 {
                n_zero += 1;
                assert_eq!(&p.rgb[i * 3..i * 3 + 3], &[200, 200, 200]);
            }
        }
        assert!(n_zero >= 1);
        // 隠れていた画素のマスクは 255
        let o2 = ((12 - p.y0) * p.w + (12 - p.x0)) as usize;
        assert_eq!(p.mask[o2], 255);
    }
}
