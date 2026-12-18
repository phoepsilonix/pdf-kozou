// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/page_text.rs
// ビューアのテキスト選択・検索・リンク。
// 文字は hayro の解釈器から取り (不可視の OCR テキストも含む)、リンクは lopdf で読む。
// 座標はページ左上が原点の pt (CropBox と /Rotate を適用後) に scale を掛けたもの。

use std::collections::{HashMap, HashSet};

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::kurbo::{Affine, BezPath, Point, Rect};
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, SoftMask, TransformExt, interpret_page,
};
use lopdf::{Document, Object, ObjectId};

use crate::stext::{BBox, PageLink, SearchHit, TextBlock, TextChar, TextLine};

/// 1 文字。quad は [ul, ur, ll, lr]
struct Ch {
    c: String,
    quad: [Point; 4],
    origin: Point,
    /// 次の文字が続くはずの位置
    end: Point,
    /// ベースラインの向き (単位ベクトル)
    dir: (f64, f64),
    size: f64,
    vertical: bool,
}

#[derive(Default)]
struct Collector {
    chars: Vec<Ch>,
    /// 塗りと線の両方で描く文字などが二重に届くので、同じ位置の同じ文字は 1 つにする
    seen: HashSet<(i64, i64, String)>,
}

impl<'a> Device<'a> for Collector {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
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
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        let vertical = matches!(run.writing_mode(), WritingMode::Vertical);
        for g in run.glyphs() {
            let c = match g.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(s)) => s,
                None => "\u{FFFD}".to_string(),
            };
            // 文字の座標系は 1000 単位 = 1em、y は上向き
            let t = props.transform * g.transform();
            let advance = f64::from(
                match &**g {
                    Glyph::Outline(o) => o.advance_width(),
                    // Type3 の幅は FontMatrix 次第。1 前後の値は 1em = 1 単位とみなす
                    Glyph::Type3(t3) => t3
                        .advance_width()
                        .map(|w| if w.abs() < 10.0 { w * 1000.0 } else { w }),
                }
                .unwrap_or(500.0),
            );
            let origin = t * Point::ZERO;
            if !self.seen.insert((
                (origin.x * 10.0).round() as i64,
                (origin.y * 10.0).round() as i64,
                c.clone(),
            )) {
                continue;
            }
            let em = (t * Point::new(0.0, 1000.0)) - origin;
            let along = if vertical {
                (t * Point::new(0.0, -1000.0)) - origin
            } else {
                (t * Point::new(1000.0, 0.0)) - origin
            };
            let len = along.hypot();
            if len <= 0.0 || em.hypot() <= 0.0 {
                continue;
            }
            let end = if vertical {
                t * Point::new(0.0, -1000.0)
            } else {
                t * Point::new(advance, 0.0)
            };
            let width = if vertical { 1000.0 } else { advance };
            self.chars.push(Ch {
                c,
                quad: [
                    t * Point::new(0.0, 800.0),
                    t * Point::new(width, 800.0),
                    t * Point::new(0.0, -200.0),
                    t * Point::new(width, -200.0),
                ],
                origin,
                end,
                dir: (along.x / len, along.y / len),
                size: em.hypot(),
                vertical,
            });
        }
    }
}

/// 同じ行に続く文字をまとめ、離れている所には空白を補う
fn build_lines(chars: Vec<Ch>) -> Vec<Vec<Ch>> {
    let mut lines: Vec<Vec<Ch>> = Vec::new();
    for ch in chars {
        let gap = lines.last().and_then(|l| l.last()).and_then(|p| {
            let size = p.size.max(ch.size);
            let same_dir = p.dir.0 * ch.dir.0 + p.dir.1 * ch.dir.1 > 0.99;
            let (ox, oy) = (ch.origin.x - p.origin.x, ch.origin.y - p.origin.y);
            let perp = (p.dir.0 * oy - p.dir.1 * ox).abs();
            let along = (ch.origin.x - p.end.x) * p.dir.0 + (ch.origin.y - p.end.y) * p.dir.1;
            (same_dir && perp < 0.5 * size && along > -0.8 * size && along < 2.0 * size)
                .then_some(along / size)
        });
        let Some(gap) = gap else {
            lines.push(vec![ch]);
            continue;
        };
        let line = lines.last_mut().expect("gap implies a line");
        let prev = line.last().expect("gap implies a char");
        if gap > 0.15 && !ch.vertical && prev.c != " " && ch.c != " " {
            let space = Ch {
                c: " ".to_string(),
                quad: [prev.quad[1], ch.quad[0], prev.quad[3], ch.quad[2]],
                origin: prev.end,
                end: ch.origin,
                dir: ch.dir,
                size: ch.size,
                vertical: false,
            };
            line.push(space);
        }
        line.push(ch);
    }
    lines
}

fn bbox_of<'a>(chars: impl Iterator<Item = &'a Ch>) -> BBox {
    let mut b = BBox {
        x0: f32::MAX,
        y0: f32::MAX,
        x1: f32::MIN,
        y1: f32::MIN,
    };
    for p in chars.flat_map(|c| c.quad.iter()) {
        b.x0 = b.x0.min(p.x as f32);
        b.y0 = b.y0.min(p.y as f32);
        b.x1 = b.x1.max(p.x as f32);
        b.y1 = b.y1.max(p.y as f32);
    }
    b
}

fn flat_quad(q: [Point; 4]) -> [f32; 8] {
    let mut out = [0.0; 8];
    for (i, p) in q.iter().enumerate() {
        out[i * 2] = p.x as f32;
        out[i * 2 + 1] = p.y as f32;
    }
    out
}

/// ページの行と、ページの寸法 (どちらも scale 適用後)
fn collect(path: &str, page: i32, scale: f32) -> Result<(Vec<Vec<Ch>>, f32, f32), String> {
    let pdf = crate::render_hayro::load_pdf(path)?;
    let pages = pdf.pages();
    let page = usize::try_from(page)
        .ok()
        .and_then(|i| pages.get(i))
        .ok_or_else(|| format!("page {page} out of range"))?;
    let (w, h) = page.render_dimensions();
    let (w, h) = (w * scale, h * scale);
    let transform = Affine::scale(f64::from(scale)) * page.initial_transform(true).to_kurbo();
    let cache = InterpreterCache::new();
    let mut context = Context::new(
        transform,
        Rect::new(0.0, 0.0, f64::from(w), f64::from(h)),
        &cache,
        page.xref(),
        crate::render_hayro::interpreter_settings(),
    );
    let mut collector = Collector::default();
    interpret_page(page, &mut context, &mut collector);
    Ok((build_lines(collector.chars), w, h))
}

pub(crate) fn page_blocks(
    path: &str,
    page: i32,
    scale: f32,
) -> Result<(Vec<TextBlock>, f32, f32), String> {
    let (lines, w, h) = collect(path, page, scale)?;
    let mut blocks: Vec<TextBlock> = Vec::new();
    for line in lines {
        let size = line.iter().map(|c| c.size).fold(0.0, f64::max) as f32;
        let wmode = u8::from(line.first().is_some_and(|c| c.vertical));
        let bbox = bbox_of(line.iter());
        let text_line = TextLine {
            bbox,
            wmode,
            chars: line
                .into_iter()
                .map(|c| TextChar {
                    quad: flat_quad(c.quad),
                    size: c.size as f32,
                    origin: [c.origin.x as f32, c.origin.y as f32],
                    c: c.c,
                })
                .collect(),
        };
        // 直前の行のすぐ下にあり、横位置が重なる行は同じ段落にする
        let joins = blocks.last().is_some_and(|b| {
            b.lines.last().is_some_and(|p| {
                p.wmode == 0
                    && wmode == 0
                    && bbox.y0 >= p.bbox.y0
                    && bbox.y0 - p.bbox.y1 < 0.8 * size
                    && bbox.x0 < b.bbox.x1
                    && bbox.x1 > b.bbox.x0
            })
        });
        match blocks.last_mut() {
            Some(b) if joins => {
                b.bbox.x0 = b.bbox.x0.min(bbox.x0);
                b.bbox.x1 = b.bbox.x1.max(bbox.x1);
                b.bbox.y1 = b.bbox.y1.max(bbox.y1);
                b.lines.push(text_line);
            }
            _ => blocks.push(TextBlock {
                r#type: "text".into(),
                bbox,
                lines: vec![text_line],
            }),
        }
    }
    Ok((blocks, w, h))
}

/// 単語の区切りを持たない文字 (日本語・中国語など)
fn is_cjk(c: char) -> bool {
    c >= '\u{2E80}'
}

/// 検索対象の 1 文字と、その元の位置 (行, 行内の番号)。濁点などを結合した文字は 2 つの位置を持つ。
/// 補った空白は位置なし
type Hay = Vec<(char, [Option<(usize, usize)>; 2])>;

/// 半角カナ (U+FF61..U+FF9D) を全角にそろえるための表
const HALFWIDTH_KANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン";

/// 全角の英数字・記号は半角に、半角カナは全角にそろえる
fn fold_width(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '\u{FF61}'..='\u{FF9D}' => HALFWIDTH_KANA
            .chars()
            .nth((c as u32 - 0xFF61) as usize)
            .unwrap_or(c),
        _ => c,
    }
}

/// 濁点・半濁点 (結合用・半角・全角) なら、結合用の文字にして返す
fn voice_mark(c: char) -> Option<char> {
    match c {
        '\u{3099}' | '\u{FF9E}' | '\u{309B}' => Some('\u{3099}'),
        '\u{309A}' | '\u{FF9F}' | '\u{309C}' => Some('\u{309A}'),
        _ => None,
    }
}

/// 仮名に濁点・半濁点を付けた 1 文字 (「か」+「゛」→「が」)。付けられなければ None
fn compose_kana(base: char, mark: char) -> Option<char> {
    // ひらがなは、対応するカタカナで考える
    let hira = ('\u{3041}'..='\u{3096}').contains(&base);
    let kata = if hira {
        char::from_u32(base as u32 + 0x60)?
    } else {
        base
    };
    let k = kata as u32;
    let composed = match mark {
        '\u{3099}' => match k {
            // か〜ち (30AB..30C1)、つ・て・と、は行
            0x30AB..=0x30C1 if k % 2 == 1 => k + 1,
            0x30C4 | 0x30C6 | 0x30C8 | 0x30CF | 0x30D2 | 0x30D5 | 0x30D8 | 0x30DB => k + 1,
            0x30A6 => 0x30F4,
            _ => return None,
        },
        '\u{309A}' => match k {
            0x30CF | 0x30D2 | 0x30D5 | 0x30D8 | 0x30DB => k + 2,
            _ => return None,
        },
        _ => return None,
    };
    let out = if hira && composed != 0x30F4 {
        composed - 0x60
    } else if hira {
        0x3094
    } else {
        composed
    };
    char::from_u32(out)
}

fn push_hay(hay: &mut Hay, c: char, at: Option<(usize, usize)>) {
    if c.is_whitespace() {
        if hay.last().is_some_and(|(p, _)| *p != ' ') {
            hay.push((' ', [at, None]));
        }
        return;
    }
    let c = fold_width(c);
    if let Some(mark) = voice_mark(c)
        && let Some(last) = hay.last_mut()
        && let Some(composed) = compose_kana(last.0, mark)
    {
        last.0 = composed;
        last.1[1] = at;
        return;
    }
    hay.extend(c.to_lowercase().map(|l| (l, [at, None])));
}

/// 日本語などの文字に挟まれた空白は、行の折り返しや字間のためのものなので取り除く。
/// 末尾の空白も取り除く。
fn drop_cjk_spaces(hay: Hay) -> Hay {
    let mut out = Hay::with_capacity(hay.len());
    for (i, &(c, at)) in hay.iter().enumerate() {
        if c == ' ' {
            let next = hay.get(i + 1).map(|&(n, _)| n);
            let prev = out.last().map(|&(p, _)| p);
            match (prev, next) {
                (Some(p), Some(n)) if !(is_cjk(p) && is_cjk(n)) => {}
                _ => continue,
            }
        }
        out.push((c, at));
    }
    out
}

/// 大文字・小文字と全角・半角を区別せず、行の折り返しをまたいで探す。
/// 戻り値は一致ごとの (行, 行内の番号)
fn find_matches(lines: &[Vec<String>], needle: &str) -> Vec<Vec<(usize, usize)>> {
    let mut pattern = Hay::new();
    for c in needle.chars() {
        push_hay(&mut pattern, c, None);
    }
    let needle: Vec<char> = drop_cjk_spaces(pattern).iter().map(|&(c, _)| c).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut hay = Hay::new();
    for (li, line) in lines.iter().enumerate() {
        push_hay(&mut hay, ' ', None);
        for (ci, s) in line.iter().enumerate() {
            for c in s.chars() {
                push_hay(&mut hay, c, Some((li, ci)));
            }
        }
    }
    let hay = drop_cjk_spaces(hay);
    let mut found = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        let window = &hay[i..i + needle.len()];
        if window.iter().map(|(c, _)| *c).eq(needle.iter().copied()) {
            found.push(
                window
                    .iter()
                    .flat_map(|(_, at)| at.iter().flatten().copied())
                    .collect(),
            );
            i += needle.len();
        } else {
            i += 1;
        }
    }
    found
}

pub(crate) fn search(
    path: &str,
    page: i32,
    needle: &str,
    scale: f32,
) -> Result<Vec<SearchHit>, String> {
    let (lines, _, _) = collect(path, page, scale)?;
    let text: Vec<Vec<String>> = lines
        .iter()
        .map(|l| l.iter().map(|c| c.c.clone()).collect())
        .collect();
    let mut hits = Vec::new();
    for found in find_matches(&text, needle) {
        // 行ごとに 1 つの四角形にする
        for part in found.chunk_by(|a, b| a.0 == b.0) {
            let (Some(&(li, a)), Some(&(_, b))) = (part.first(), part.last()) else {
                continue;
            };
            let (a, b) = (&lines[li][a], &lines[li][b]);
            hits.push(SearchHit {
                page,
                quad: flat_quad([a.quad[0], b.quad[1], a.quad[2], b.quad[3]]),
            });
        }
    }
    Ok(hits)
}

// ── リンク ────────────────────────────────────────────────────────────────

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a lopdf::Dictionary> {
    crate::info::lp_resolve(doc, obj)?.as_dict().ok()
}

/// 名前ツリー (/Names → /Dests) を平らにする
fn name_tree(
    doc: &Document,
    node: &lopdf::Dictionary,
    depth: u32,
    out: &mut HashMap<Vec<u8>, Object>,
) {
    if depth > 32 {
        return;
    }
    let array = |key: &[u8]| {
        node.get(key)
            .ok()
            .and_then(|o| crate::info::lp_resolve(doc, o))
            .and_then(|o| o.as_array().ok())
    };
    if let Some(names) = array(b"Names") {
        for pair in names.chunks_exact(2) {
            if let Ok(name) = pair[0].as_str() {
                out.insert(name.to_vec(), pair[1].clone());
            }
        }
    }
    for kid in array(b"Kids").into_iter().flatten() {
        if let Some(d) = resolve_dict(doc, kid) {
            name_tree(doc, d, depth + 1, out);
        }
    }
}

fn named_destinations(doc: &Document) -> HashMap<Vec<u8>, Object> {
    let mut out = HashMap::new();
    let Ok(catalog) = doc.catalog() else {
        return out;
    };
    if let Some(dests) = catalog
        .get(b"Dests")
        .ok()
        .and_then(|o| resolve_dict(doc, o))
    {
        for (name, value) in dests.iter() {
            out.insert(name.clone(), value.clone());
        }
    }
    if let Some(tree) = catalog
        .get(b"Names")
        .ok()
        .and_then(|o| resolve_dict(doc, o))
        .and_then(|n| n.get(b"Dests").ok())
        .and_then(|o| resolve_dict(doc, o))
    {
        name_tree(doc, tree, 0, &mut out);
    }
    out
}

/// 行き先 (配列・名前・/D を持つ辞書) を 0 始まりのページ番号にする
fn dest_page(
    doc: &Document,
    dest: &Object,
    named: &HashMap<Vec<u8>, Object>,
    pages: &HashMap<ObjectId, i32>,
) -> Option<i32> {
    let mut cur = crate::info::lp_resolve(doc, dest)?;
    for _ in 0..4 {
        match cur {
            Object::Array(a) => return pages.get(&a.first()?.as_reference().ok()?).copied(),
            Object::Name(n) => cur = crate::info::lp_resolve(doc, named.get(n)?)?,
            Object::String(n, _) => cur = crate::info::lp_resolve(doc, named.get(n)?)?,
            Object::Dictionary(d) => cur = crate::info::lp_resolve(doc, d.get(b"D").ok()?)?,
            _ => return None,
        }
    }
    None
}

pub(crate) fn links(path: &str, page: i32, scale: f32) -> Result<Vec<PageLink>, String> {
    // 画像ファイルにはリンクが無い
    if !crate::convert::is_pdf(path) {
        return Ok(Vec::new());
    }
    let pdf = crate::render_hayro::load_pdf(path)?;
    let hayro_pages = pdf.pages();
    let geometry = usize::try_from(page)
        .ok()
        .and_then(|i| hayro_pages.get(i))
        .ok_or_else(|| format!("page {page} out of range"))?;
    let transform = Affine::scale(f64::from(scale)) * geometry.initial_transform(true).to_kurbo();

    let (doc, _) = crate::safe_load::load_checked(path).map_err(|e| e.to_string())?;
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let numbers: HashMap<ObjectId, i32> = page_ids.iter().copied().zip(0..).collect();
    let page_id = usize::try_from(page)
        .ok()
        .and_then(|i| page_ids.get(i))
        .ok_or_else(|| format!("page {page} out of range"))?;
    let annots = doc
        .get_dictionary(*page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| crate::info::lp_resolve(&doc, o))
        .and_then(|o| o.as_array().ok());
    let named = named_destinations(&doc);

    let mut out = Vec::new();
    for annot in annots.into_iter().flatten() {
        let Some(annot) = resolve_dict(&doc, annot) else {
            continue;
        };
        if !annot
            .get(b"Subtype")
            .and_then(Object::as_name)
            .is_ok_and(|n| n == b"Link")
        {
            continue;
        }
        let Some(rect) = annot
            .get(b"Rect")
            .ok()
            .and_then(|o| crate::info::lp_resolve(&doc, o))
            .and_then(|o| o.as_array().ok())
        else {
            continue;
        };
        let v: Vec<f64> = rect
            .iter()
            .filter_map(|o| crate::info::lp_num(&doc, o))
            .collect();
        if v.len() != 4 {
            continue;
        }
        let a = transform * Point::new(v[0], v[1]);
        let b = transform * Point::new(v[2], v[3]);
        let action = annot.get(b"A").ok().and_then(|o| resolve_dict(&doc, o));
        let uri = action
            .and_then(|d| d.get(b"URI").ok())
            .and_then(|o| crate::info::lp_resolve(&doc, o))
            .and_then(|o| o.as_str().ok())
            .map(|s| String::from_utf8_lossy(s).into_owned());
        let dest = annot.get(b"Dest").ok().or_else(|| {
            action
                .filter(|d| {
                    d.get(b"S")
                        .and_then(Object::as_name)
                        .is_ok_and(|n| n == b"GoTo")
                })
                .and_then(|d| d.get(b"D").ok())
        });
        let dest_page = dest.and_then(|d| dest_page(&doc, d, &named, &numbers));
        let Some(uri) = uri.or_else(|| dest_page.map(|n| format!("#page={}", n + 1))) else {
            continue;
        };
        out.push(PageLink {
            bbox: BBox {
                x0: a.x.min(b.x) as f32,
                y0: a.y.min(b.y) as f32,
                x1: a.x.max(b.x) as f32,
                y1: a.y.max(b.y) as f32,
            },
            uri,
            dest_page,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[&str]) -> Vec<Vec<String>> {
        v.iter()
            .map(|l| l.chars().map(String::from).collect())
            .collect()
    }

    #[test]
    fn search_ignores_case_and_crosses_line_breaks() {
        let found = find_matches(&lines(&["Hello", "World"]), "o  w");
        assert_eq!(found, vec![vec![(0, 4), (1, 0)]]);
    }

    #[test]
    fn search_joins_cjk_lines_without_space() {
        let found = find_matches(&lines(&["日本", "語"]), "本語");
        assert_eq!(found, vec![vec![(0, 1), (1, 0)]]);
    }

    #[test]
    fn search_ignores_spaces_between_cjk_and_width() {
        let found = find_matches(&lines(&["東 京 ＡＢＣ"]), "東京 abc");
        assert_eq!(
            found,
            vec![vec![(0, 0), (0, 2), (0, 3), (0, 4), (0, 5), (0, 6)]]
        );
    }

    #[test]
    fn search_folds_halfwidth_kana_and_voice_marks() {
        // 半角「ｶﾞｷﾞ」は全角「ガギ」と、濁点を別の文字にした「か゛き゛」は「がぎ」と一致する
        for (text, needle) in [
            ("ｶﾞｷﾞ", "ガギ"),
            ("ガギ", "ｶﾞｷﾞ"),
            ("か\u{3099}き\u{3099}", "がぎ"),
        ] {
            assert_eq!(find_matches(&lines(&[text]), needle).len(), 1, "{text}");
        }
        // ひらがなとカタカナは区別する
        assert!(find_matches(&lines(&["ガギ"]), "がぎ").is_empty());
        // 濁点の文字も、ハイライトの範囲に含める
        let found = find_matches(&lines(&["ｶﾞ"]), "ガ");
        assert_eq!(found, vec![vec![(0, 0), (0, 1)]]);
        assert_eq!(compose_kana('ハ', '\u{309A}'), Some('パ'));
        assert_eq!(compose_kana('ほ', '\u{3099}'), Some('ぼ'));
        assert_eq!(compose_kana('う', '\u{3099}'), Some('ゔ'));
        assert_eq!(compose_kana('ア', '\u{3099}'), None);
    }
}
