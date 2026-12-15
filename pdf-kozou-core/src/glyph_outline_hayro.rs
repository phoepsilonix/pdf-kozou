// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/glyph_outline_hayro.rs
// hayro でページを解釈して、文字の字形の輪郭 (画素座標) を集める。
//
// テキスト保持版 (render_hayro::keep_text_pdf) の「覆いを背景へ全て焼き込み、文字層の覆いを字形の形で
// クリップして重ねる」方式 (MuPDF 実装 mupdf_safe.c の kozou_glyphclip_* と同じ考え方) のための部品。
//
// - 文字のインクは不透明なので、インクの画素は「覆い over インク」= 元の見た目になる。インク以外の画素は、
//   背景に焼いた覆いがそのまま見える (二重に掛かる画素も、矩形の縁の境目もできない)。
// - 字形の輪郭は、塗り (Fill) はアウトラインそのまま、縁取り (Stroke) は線幅の分ふくらませたもの。
//   Type3 フォントは、字形の描画を流して、塗り・縁取り・画像 (単位正方形の範囲) の形を集める。
// - 輪郭の向きは、すべて同じ向き (面積が正) にそろえる。クリップは nonzero の和集合として使うので、
//   向きが逆の輪郭が重なると、巻き数が打ち消し合って穴があくため。

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_syntax::page::Page;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, StrokeProps, TransformExt, interpret_page,
};
use hayro::kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Stroke, StrokeOpts};

use crate::content_filter::{ClipPathSegs, clip_seg};

/// 1 つの字形 (または Type3 の 1 つの塗り・縁取り・画像) の輪郭。画素座標 (左上原点・Y 下向き)
pub struct GlyphShape {
    /// 外接矩形 `[x0, y0, x1, y1]` (画素)
    pub bbox: [f64; 4],
    /// 輪郭 (面積が正の向きにそろえてある)
    pub path: BezPath,
}

/// ページの字形の輪郭の集まり
pub struct PageGlyphs {
    pub shapes: Vec<GlyphShape>,
}

/// 字形クリップの基本のふくらみ (画素)。クリップの縁と、文字層の文字のレンダリングの、わずかな
/// 食い違いを吸収する。そのまま + 上下左右に `GLYPH_GROW_PX` ずらした 5 つを重ねる
/// (MuPDF 実装は斜めを加えた 9 つ。PDF のサイズが、字形のパスの数にほぼ比例して増えるので、5 つに減らした。
/// 斜めの食い違いは 0.1 画素ほどで、見た目には出ない)
pub const GLYPH_GROW_PX: f64 = 0.25;

/// パスの座標を丸める細かさ (画素)。丸めた座標は、数字の桁が短くなり、圧縮後のサイズが 1/3 以下になる
pub const GLYPH_QUANT_PX: f64 = 0.05;

/// 1 つの覆いのクリップのパスに入れてよい要素の数の上限 (これを超えるときは、字形クリップをやめる)
pub const MAX_CLIP_SEGS: usize = 400_000;

/// 字形が「原本で見えているか」(覆いより上に描かれているか) の判定に使う描画 (すべて tw×th・RGB8 の等倍)。
/// 文字層に覆いを重ねる (サンドイッチ) 必要があるのは、覆いに隠されている字形だけで、覆いより上に描かれ、
/// 原本でも見えている字形には要らない。描画順を数えるのではなく、画素で判定する。
pub struct InkRefs<'a> {
    /// 文字だけの描画から求めた文字のアルファ (`cover_patch::text_alpha`)。長さ tw×th
    pub alpha: &'a [u8],
    /// 文字だけを黒い背景に描いた画像 (= アルファ × 文字の色)
    pub t0b: &'a [u8],
    /// 原本の、文字を除いた描画 (覆いは含む)
    pub nt: &'a [u8],
    /// 原本の描画
    pub full: &'a [u8],
    pub tw: u32,
    pub th: u32,
}

/// 文字の中身とみなすアルファの下限 (縁のぼけた画素は使わない)
pub const INK_ALPHA_MIN: u8 = 230;
/// 「見えている」とみなす、原本の画素と、文字が見えている場合の画素の差 (各色の最大値)
pub const VISIBLE_TOL: f64 = 24.0;
/// 字形のインクの画素のうち、これ以上が「見えている」とき、見えている字形とみなす
pub const VISIBLE_MIN_RATIO: f64 = 0.95;
/// 判定に必要な、インクの画素の最小数 (これより少ないときは、見えているとは断定しない)
pub const VISIBLE_MIN_SAMPLES: usize = 4;
/// 「見えている」の例外: 食い違う画素のうち、食い違う画素が隣り合って連なっているもの (他の 2 画素以上の
/// 食い違う画素と隣接する画素) の数がこれを超える字形は、割合が VISIBLE_MIN_RATIO 以上でも、見えているとは
/// みなさない。細い線 (星を吊るす 0.3pt ほどの線など) が大きな字形を横切るとき、食い違う画素は字形の
/// 1 % にも満たず、割合だけでは「見えている字形」と誤判定され、線が字形の下に回ってしまう。
/// 線は連なった画素になるが、縁・描画の誤差による食い違いは、孤立した画素になる。
pub const VISIBLE_MAX_RUN_PX: usize = 4;

impl InkRefs<'_> {
    fn valid(&self) -> bool {
        let n = (self.tw as usize) * (self.th as usize);
        n > 0
            && self.alpha.len() == n
            && self.t0b.len() == n * 3
            && self.nt.len() == n * 3
            && self.full.len() == n * 3
    }
}

impl GlyphShape {
    /// 原本で、この字形のインクが見えているか。見えていれば (覆いより上にあるので)、文字層の覆いの字形クリップに
    /// 入れなくてよい。断定できないとき (画素の根拠が足りない・一部でも違う)、false を返す。false は安全な側
    /// (字形クリップに入れる。入れ過ぎても見た目は変わらず、PDF が少し大きくなるだけ)。
    ///
    /// インクの画素 (この字形の中で、文字のアルファが高い画素) ごとに、「文字が見えているときの画素」
    /// = `t0b + (1 - アルファ) × nt` と原本の画素を比べる。覆いに隠されていれば、原本の画素は覆いの色
    /// (= `nt`) で、文字の色と食い違う。文字の色が覆いの色とほぼ同じ画素は、見えていると数えるが、
    /// 重ねても見た目は変わらない (インクの色 = 覆いを焼いた背景の色)。
    /// 食い違う画素が少なくても、細い線のように連なっていれば (VISIBLE_MAX_RUN_PX)、見えているとはみなさない。
    pub fn visible_in_original(&self, r: &InkRefs) -> bool {
        if !r.valid() {
            return false;
        }
        let (tw, th) = (r.tw as i64, r.th as i64);
        let x0 = (self.bbox[0].floor() as i64).max(0);
        let y0 = (self.bbox[1].floor() as i64).max(0);
        let x1 = (self.bbox[2].ceil() as i64).min(tw - 1);
        let y1 = (self.bbox[3].ceil() as i64).min(th - 1);
        let (mut n, mut ok) = (0usize, 0usize);
        // 食い違う画素 (外接矩形の中の局所座標)。連なっているかの判定に使う
        let (bw, bh) = ((x1 - x0 + 1).max(0) as usize, (y1 - y0 + 1).max(0) as usize);
        let mut bad = vec![false; bw * bh];
        for y in y0..=y1 {
            for x in x0..=x1 {
                let i = (y * tw + x) as usize;
                let a = r.alpha[i];
                if a < INK_ALPHA_MIN {
                    continue;
                }
                if self
                    .path
                    .winding(Point::new(x as f64 + 0.5, y as f64 + 0.5))
                    == 0
                {
                    continue;
                }
                n += 1;
                let af = f64::from(a) / 255.0;
                let mut worst = 0.0f64;
                for c in 0..3 {
                    let expected =
                        f64::from(r.t0b[i * 3 + c]) + (1.0 - af) * f64::from(r.nt[i * 3 + c]);
                    worst = worst.max((f64::from(r.full[i * 3 + c]) - expected).abs());
                }
                if worst <= VISIBLE_TOL {
                    ok += 1;
                } else {
                    bad[((y - y0) as usize) * bw + (x - x0) as usize] = true;
                }
            }
        }
        // 食い違う画素のうち、隣り合う 8 画素に、別の食い違う画素が 2 つ以上ある画素 (線・面の一部) の数
        let mut run = 0usize;
        for by in 0..bh {
            for bx in 0..bw {
                if !bad[by * bw + bx] {
                    continue;
                }
                let mut nb = 0usize;
                for dy in -1i64..=1 {
                    for dx in -1i64..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let (nx, ny) = (bx as i64 + dx, by as i64 + dy);
                        if nx >= 0
                            && ny >= 0
                            && (nx as usize) < bw
                            && (ny as usize) < bh
                            && bad[(ny as usize) * bw + nx as usize]
                        {
                            nb += 1;
                        }
                    }
                }
                if nb >= 2 {
                    run += 1;
                }
            }
        }
        n >= VISIBLE_MIN_SAMPLES
            && (ok as f64) >= VISIBLE_MIN_RATIO * (n as f64)
            && run <= VISIBLE_MAX_RUN_PX
    }
}

struct Collector {
    shapes: Vec<GlyphShape>,
    /// Type3 の字形を流している間だけ true (その間の塗り・縁取り・画像を、字形の形として集める)
    in_t3: bool,
}

impl Collector {
    fn push_path(&mut self, mut path: BezPath) {
        if path.elements().is_empty() {
            return;
        }
        let bb = path.bounding_box();
        if !(bb.x0.is_finite() && bb.y0.is_finite() && bb.x1.is_finite() && bb.y1.is_finite()) {
            return;
        }
        // 向きをそろえる (面積が負なら反転)
        if path.area() < 0.0 {
            path = path.reverse_subpaths();
        }
        self.shapes.push(GlyphShape {
            bbox: [bb.x0, bb.y0, bb.x1, bb.y1],
            path,
        });
    }

    /// `user` (ユーザー空間の輪郭) を、`tf` (ユーザー空間 → 画素) で、`mode` に従って集める
    fn push_drawn(&mut self, user: &BezPath, tf: Affine, mode: &DrawMode) {
        match mode {
            DrawMode::Fill(_) => self.push_path(tf * user.clone()),
            DrawMode::Stroke(s) => self.push_stroked(user, tf, s),
            DrawMode::FillAndStroke(_, s) => {
                self.push_path(tf * user.clone());
                self.push_stroked(user, tf, s);
            }
            DrawMode::Invisible => {}
        }
    }

    /// 縁取りの形 (線幅の分ふくらませた輪郭) を集める
    fn push_stroked(&mut self, user: &BezPath, tf: Affine, s: &StrokeProps) {
        let width = f64::from(s.line_width);
        if !(width.is_finite() && width > 0.0) {
            return;
        }
        let k = tf.determinant().abs().sqrt().max(1e-6);
        let style = Stroke::new(width);
        let outline = hayro::kurbo::stroke(
            user.elements().iter().copied(),
            &style,
            &StrokeOpts::default(),
            0.2 / k,
        );
        self.push_path(tf * outline);
    }
}

impl<'a> Device<'a> for Collector {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode) {
        // ページの図形は集めない (字形の形だけが必要)。Type3 の字形の中の描画だけを集める
        if self.in_t3 {
            self.push_drawn(path, props.transform, draw_mode);
        }
    }

    fn push_clip_path(&mut self, _: &ClipPath) {}

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }

    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    ) {
        // Type3 の字形の中の文字は、集めない
        if self.in_t3 || matches!(draw_mode, DrawMode::Invisible) {
            return;
        }
        for glyph in glyph_run.glyphs() {
            match &**glyph {
                Glyph::Outline(outline) => {
                    let user = glyph.transform() * outline.outline();
                    self.push_drawn(&user, props.transform, draw_mode);
                }
                Glyph::Type3(t3) => {
                    self.in_t3 = true;
                    t3.interpret(self, props.transform, glyph.transform(), &props.paint);
                    self.in_t3 = false;
                }
            }
        }
    }

    fn draw_image(&mut self, _image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        // Type3 の画像マスク・画像の字形: 単位正方形の範囲
        if self.in_t3 {
            let r = Rect::new(0.0, 0.0, 1.0, 1.0);
            self.push_path(props.transform * r.to_path(0.1));
        }
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}
}

/// 原本のページ `page` の字形の輪郭を、`tw`×`th` 画素のページ画像と同じ座標 (左上原点) で集める。
/// 描画 (`raster_rgb`) と同じ変換を使うので、描画の画素と位置が一致する。
pub fn collect_page_glyphs<'a>(
    page: &'a Page<'a>,
    settings: &InterpreterSettings,
    tw: u32,
    th: u32,
) -> PageGlyphs {
    let (pw, ph) = page.render_dimensions();
    let sx = f64::from(tw) / f64::from(pw);
    let sy = f64::from(th) / f64::from(ph);
    let transform = Affine::scale_non_uniform(sx, sy) * page.initial_transform(true).to_kurbo();
    let cache = InterpreterCache::new();
    let target = Rect::new(0.0, 0.0, f64::from(tw), f64::from(th));
    let mut ctx = Context::new(transform, target, &cache, page.xref(), settings.clone());
    let mut dev = Collector {
        shapes: Vec::new(),
        in_t3: false,
    };
    interpret_page(page, &mut ctx, &mut dev);
    PageGlyphs { shapes: dev.shapes }
}

impl PageGlyphs {
    /// 画素の矩形 `r` (`[x0, y0, x1, y1]`) を `pad` 画素広げた範囲に外接矩形が掛かる字形
    pub fn near(&self, r: [f64; 4], pad: f64) -> Vec<&GlyphShape> {
        self.shapes
            .iter()
            .filter(|s| {
                !(s.bbox[2] < r[0] - pad
                    || s.bbox[0] > r[2] + pad
                    || s.bbox[3] < r[1] - pad
                    || s.bbox[1] > r[3] + pad)
            })
            .collect()
    }
}

/// 字形 `shapes` (画素座標) を、`px_to_local` (画素 → ストリームのユーザー空間) で写したクリップのパスにする。
/// 字形を上下左右に `GLYPH_GROW_PX` ずつずらしたものと、そのままのものを重ねる (nonzero の和集合)。
/// 座標は、`GLYPH_QUANT_PX` 画素相当に丸める (ユーザー空間の 1 単位が何画素かに合わせて桁数を決める)。
/// 要素の数が `MAX_CLIP_SEGS` を超えるとき、字形が無いときは、空を返す (字形クリップをやめる)。
pub fn clip_segs(shapes: &[&GlyphShape], px_to_local: Affine) -> ClipPathSegs {
    let g = GLYPH_GROW_PX;
    let offsets: [(f64, f64); 5] = [(0.0, 0.0), (g, 0.0), (-g, 0.0), (0.0, g), (0.0, -g)];
    // ユーザー空間の座標を丸める (1 画素に相当するユーザー空間の長さ k から、小数の桁数を決める)
    let k = px_to_local.determinant().abs().sqrt();
    let quantum = GLYPH_QUANT_PX * k;
    let round_to: Option<f64> = if quantum.is_finite() && quantum > 0.0 {
        let decimals = (-quantum.log10()).ceil().clamp(0.0, 6.0);
        Some(10f64.powf(decimals))
    } else {
        None
    };
    let rq = |v: f64| -> f64 {
        match round_to {
            Some(m) => {
                let r = (v * m).round() / m;
                if r == 0.0 { 0.0 } else { r } // -0 を避ける
            }
            None => v,
        }
    };
    let mut out: ClipPathSegs = Vec::new();
    for s in shapes {
        for (dx, dy) in offsets {
            let tf = px_to_local * Affine::translate((dx, dy));
            let mut cur = Point::ORIGIN;
            let mut start = Point::ORIGIN;
            for el in s.path.elements() {
                match *el {
                    PathEl::MoveTo(p) => {
                        let q = tf * p;
                        out.push(clip_seg(b'm', &[rq(q.x), rq(q.y)]));
                        cur = p;
                        start = p;
                    }
                    PathEl::LineTo(p) => {
                        let q = tf * p;
                        out.push(clip_seg(b'l', &[rq(q.x), rq(q.y)]));
                        cur = p;
                    }
                    PathEl::QuadTo(c, p) => {
                        // 2 次曲線 → 3 次曲線
                        let c1 = Point::new(
                            cur.x + 2.0 / 3.0 * (c.x - cur.x),
                            cur.y + 2.0 / 3.0 * (c.y - cur.y),
                        );
                        let c2 = Point::new(
                            p.x + 2.0 / 3.0 * (c.x - p.x),
                            p.y + 2.0 / 3.0 * (c.y - p.y),
                        );
                        let (a, b, q) = (tf * c1, tf * c2, tf * p);
                        out.push(clip_seg(
                            b'c',
                            &[rq(a.x), rq(a.y), rq(b.x), rq(b.y), rq(q.x), rq(q.y)],
                        ));
                        cur = p;
                    }
                    PathEl::CurveTo(c1, c2, p) => {
                        let (a, b, q) = (tf * c1, tf * c2, tf * p);
                        out.push(clip_seg(
                            b'c',
                            &[rq(a.x), rq(a.y), rq(b.x), rq(b.y), rq(q.x), rq(q.y)],
                        ));
                        cur = p;
                    }
                    PathEl::ClosePath => {
                        out.push(clip_seg(b'h', &[]));
                        cur = start;
                    }
                }
            }
            if out.len() > MAX_CLIP_SEGS {
                return Vec::new();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> GlyphShape {
        let mut p = BezPath::new();
        p.move_to((x0, y0));
        p.line_to((x1, y0));
        p.line_to((x1, y1));
        p.line_to((x0, y1));
        p.close_path();
        GlyphShape {
            bbox: [x0, y0, x1, y1],
            path: p,
        }
    }

    #[test]
    fn near_picks_shapes_in_the_padded_rect() {
        let g = PageGlyphs {
            shapes: vec![
                square(0.0, 0.0, 10.0, 10.0),
                square(100.0, 100.0, 110.0, 110.0),
            ],
        };
        assert_eq!(g.near([5.0, 5.0, 20.0, 20.0], 0.0).len(), 1);
        assert_eq!(g.near([12.0, 12.0, 20.0, 20.0], 3.0).len(), 1);
        assert_eq!(g.near([12.0, 12.0, 20.0, 20.0], 1.0).len(), 0);
        assert_eq!(g.near([0.0, 0.0, 200.0, 200.0], 0.0).len(), 2);
    }

    #[test]
    fn clip_segs_repeats_the_outline_five_times() {
        let s = square(0.0, 0.0, 10.0, 10.0);
        let segs = clip_segs(&[&s], Affine::IDENTITY);
        // 1 つの四角形: m l l l h = 5 要素 × 5 つ
        assert_eq!(segs.len(), 5 * 5);
        assert_eq!(segs[0].0, b'm');
        assert_eq!(segs[4].0, b'h');
        // 先頭 (ずらさない) の最初の点
        assert_eq!(f64::from_bits(segs[0].1[0]), 0.0);
        assert_eq!(f64::from_bits(segs[0].1[1]), 0.0);
    }

    #[test]
    fn clip_segs_applies_the_matrix() {
        let s = square(0.0, 0.0, 10.0, 10.0);
        let segs = clip_segs(&[&s], Affine::new([2.0, 0.0, 0.0, -2.0, 5.0, 7.0]));
        assert_eq!(f64::from_bits(segs[1].1[0]), 25.0);
        assert_eq!(f64::from_bits(segs[1].1[1]), 7.0);
    }

    #[test]
    fn clip_segs_converts_quads_to_cubics() {
        let mut p = BezPath::new();
        p.move_to((0.0, 0.0));
        p.quad_to((3.0, 3.0), (6.0, 0.0));
        p.close_path();
        let s = GlyphShape {
            bbox: [0.0, 0.0, 6.0, 3.0],
            path: p,
        };
        let segs = clip_segs(&[&s], Affine::IDENTITY);
        assert_eq!(segs[1].0, b'c');
        // 制御点 1 = (0,0) + 2/3 * ((3,3) - (0,0)) = (2, 2)
        assert!((f64::from_bits(segs[1].1[0]) - 2.0).abs() < 1e-9);
        assert!((f64::from_bits(segs[1].1[1]) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn clip_segs_rounds_coordinates_to_the_quantum() {
        // 1 画素 = 1 単位 → 0.05 画素の丸め → 小数 2 桁
        let s = square(0.123456, 0.0, 10.0, 10.0);
        let segs = clip_segs(&[&s], Affine::IDENTITY);
        assert_eq!(f64::from_bits(segs[0].1[0]), 0.12);
        // 1 画素 = 0.001 単位 (大きく拡大したユーザー空間の逆) → 桁数が増える (小数 5 桁)
        let segs = clip_segs(&[&s], Affine::scale(0.001));
        assert_eq!(f64::from_bits(segs[0].1[0]), 0.00012);
    }

    /// 10×10 の画像で、字形 (2..8 の四角) の中だけ、黒いインクがある (アルファ 255)
    fn ink_images(full_inside: u8) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let n = 100usize;
        let mut alpha = vec![0u8; n];
        let t0b = vec![0u8; n * 3]; // 黒いインク (黒い背景に描いても黒)
        let nt = vec![255u8; n * 3]; // 覆い (白) を含む、文字なしの描画
        let mut full = vec![255u8; n * 3];
        for y in 2..8 {
            for x in 2..8 {
                alpha[y * 10 + x] = 255;
                for c in 0..3 {
                    full[(y * 10 + x) * 3 + c] = full_inside;
                }
            }
        }
        (alpha, t0b, nt, full)
    }

    #[test]
    fn glyph_is_visible_when_the_ink_shows_in_the_original() {
        let (alpha, t0b, nt, full) = ink_images(0); // 原本でも黒いインクが見える
        let r = InkRefs {
            alpha: &alpha,
            t0b: &t0b,
            nt: &nt,
            full: &full,
            tw: 10,
            th: 10,
        };
        assert!(square(2.0, 2.0, 8.0, 8.0).visible_in_original(&r));
    }

    #[test]
    fn glyph_is_not_visible_when_a_cover_hides_the_ink() {
        let (alpha, t0b, nt, full) = ink_images(255); // 原本では覆い (白) に隠れて、インクが見えない
        let r = InkRefs {
            alpha: &alpha,
            t0b: &t0b,
            nt: &nt,
            full: &full,
            tw: 10,
            th: 10,
        };
        assert!(!square(2.0, 2.0, 8.0, 8.0).visible_in_original(&r));
    }

    #[test]
    fn partly_hidden_glyph_is_not_visible() {
        let (alpha, t0b, nt, mut full) = ink_images(0);
        // 字形の右半分が、覆いで隠れている
        for y in 2..8 {
            for x in 5..8 {
                for c in 0..3 {
                    full[(y * 10 + x) * 3 + c] = 255;
                }
            }
        }
        let r = InkRefs {
            alpha: &alpha,
            t0b: &t0b,
            nt: &nt,
            full: &full,
            tw: 10,
            th: 10,
        };
        assert!(!square(2.0, 2.0, 8.0, 8.0).visible_in_original(&r));
    }

    #[test]
    fn glyph_crossed_by_a_thin_line_is_not_visible() {
        // 大きな字形 (60x60) を、幅 1 画素の線 (覆い) が縦に横切る。食い違う画素は字形の 2 % 未満だが、
        // 連なっているので、見えている字形とはみなさない
        let (w, h) = (80usize, 80usize);
        let n = w * h;
        let mut alpha = vec![0u8; n];
        let t0b = vec![0u8; n * 3];
        let nt = vec![255u8; n * 3];
        let mut full = vec![255u8; n * 3];
        for y in 10..70 {
            for x in 10..70 {
                alpha[y * w + x] = 255;
                for c in 0..3 {
                    full[(y * w + x) * 3 + c] = 0;
                }
            }
        }
        for y in 10..70 {
            for c in 0..3 {
                full[(y * w + 40) * 3 + c] = 255;
            }
        }
        let r = InkRefs {
            alpha: &alpha,
            t0b: &t0b,
            nt: &nt,
            full: &full,
            tw: w as u32,
            th: h as u32,
        };
        assert!(!square(10.0, 10.0, 70.0, 70.0).visible_in_original(&r));
    }

    #[test]
    fn glyph_with_isolated_noise_pixels_is_still_visible() {
        let (w, h) = (80usize, 80usize);
        let n = w * h;
        let mut alpha = vec![0u8; n];
        let t0b = vec![0u8; n * 3];
        let nt = vec![255u8; n * 3];
        let mut full = vec![255u8; n * 3];
        for y in 10..70 {
            for x in 10..70 {
                alpha[y * w + x] = 255;
                for c in 0..3 {
                    full[(y * w + x) * 3 + c] = 0;
                }
            }
        }
        // 離れた孤立した食い違い (描画の誤差)
        for &(x, y) in &[
            (20usize, 20usize),
            (30, 45),
            (50, 25),
            (60, 60),
            (25, 55),
            (45, 15),
        ] {
            for c in 0..3 {
                full[(y * w + x) * 3 + c] = 255;
            }
        }
        let r = InkRefs {
            alpha: &alpha,
            t0b: &t0b,
            nt: &nt,
            full: &full,
            tw: w as u32,
            th: h as u32,
        };
        assert!(square(10.0, 10.0, 70.0, 70.0).visible_in_original(&r));
    }

    #[test]
    fn glyph_without_enough_ink_samples_is_not_called_visible() {
        let (_, t0b, nt, full) = ink_images(0);
        let alpha = vec![0u8; 100]; // インクの画素が無い
        let r = InkRefs {
            alpha: &alpha,
            t0b: &t0b,
            nt: &nt,
            full: &full,
            tw: 10,
            th: 10,
        };
        assert!(!square(2.0, 2.0, 8.0, 8.0).visible_in_original(&r));
        // 画像の大きさが合わないときも、断定しない
        let r = InkRefs {
            alpha: &alpha[..50],
            t0b: &t0b,
            nt: &nt,
            full: &full,
            tw: 10,
            th: 10,
        };
        assert!(!square(2.0, 2.0, 8.0, 8.0).visible_in_original(&r));
    }

    #[test]
    fn empty_input_gives_no_clip() {
        assert!(clip_segs(&[], Affine::IDENTITY).is_empty());
    }
}
