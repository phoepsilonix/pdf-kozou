// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// pdf-kozou-core/src/pattern_fix_lopdf.rs
// シェーディングパターンの /Matrix が壊れている (要素が 9223372036854775807 などの桁あふれの値)
// PDF を、どのビューワーでも同じ見た目で開けるように直す (lopdf、MuPDF を使わない)。
//
// 症状: Canva が書く PDF には、半径が数ポイントの小さな放射グラデーション (白→灰色の影など) の
// パターンで、/Matrix に i64 の最大値・最小値が入っているものがある。MuPDF・pdfium・ブラウザの
// 多くは、この行列を気にせず描くが、Windows の Edge の PDF ビューワーでは、このパターンを持つ
// ページの文字が出ない (一度は表示されても、再読み込みで消える)。
//
// 直し方: 行列が壊れたパターンは、パターン空間の原点 (0, 0) に全ての点が潰れるので、
// グラデーションの色は、原点が終端 (または始端) の円・点の外にあるときの延長部分の色 (終端色・始端色)
// 一色になる。この色を一定の関数 (C0 = C1) にして、/Matrix を単位行列にする。描かれる色は変わらない。
//
// 直すのは、次の証拠が揃ったパターンだけ (それ以外は、そのまま残す):
//   - /PatternType 2 (シェーディング)、/Matrix の要素が有限でない、または絶対値が 1e12 を超える
//   - /ShadingType 2 (軸): 原点の位置が、始端・終端の外 (延長する側の Extend が真)
//   - /ShadingType 3 (放射): 2 つの円が同心で、原点が終端の円の外 (r0 < r1、Extend[1] が真)
//   - /Function が、形式 2 (指数)・形式 3 (つなぎ) だけで、端の色を決められる

use crate::crop_redact_lopdf::{deref, num};
use lopdf::{Dictionary, Document, Object, ObjectId};

/// 行列の要素の絶対値がこれを超えたら、壊れているとみなす (正常な行列は、ページ座標程度)
const HUGE: f64 = 1e12;

/// 行列が壊れたシェーディングパターンを直す。直したパターンの数を返す。
/// 直せないもの (上の条件を満たさないもの) は、黙って残す。
pub(crate) fn fix_degenerate_pattern_matrices(doc: &mut Document) -> usize {
    let updates: Vec<(ObjectId, Dictionary)> = doc
        .objects
        .iter()
        .filter_map(|(id, obj)| match obj {
            Object::Dictionary(d) => repaired(doc, d).map(|n| (*id, n)),
            _ => None,
        })
        .collect();
    let n = updates.len();
    for (id, dict) in updates {
        doc.objects.insert(id, Object::Dictionary(dict));
    }
    n
}

/// 直したパターンの辞書。直す必要がない・直せないときは None。
fn repaired(doc: &Document, pat: &Dictionary) -> Option<Dictionary> {
    if num(deref(doc, pat.get(b"PatternType").ok()?))? as i64 != 2 {
        return None;
    }
    let matrix = array_nums(doc, pat.get(b"Matrix").ok()?)?;
    if matrix.len() != 6 || !matrix.iter().any(|v| !v.is_finite() || v.abs() > HUGE) {
        return None;
    }
    let Object::Dictionary(shading) = deref(doc, pat.get(b"Shading").ok()?) else {
        return None;
    };
    let color = constant_color(doc, shading)?;

    let real = |v: f32| Object::Real(v);
    let mut func = Dictionary::new();
    func.set("FunctionType", Object::Integer(2));
    func.set("Domain", Object::Array(vec![real(0.0), real(1.0)]));
    func.set("C0", Object::Array(color.iter().map(|v| real(*v)).collect()));
    func.set("C1", Object::Array(color.iter().map(|v| real(*v)).collect()));
    func.set("N", Object::Integer(1));
    let mut new_shading = shading.clone();
    new_shading.set("Function", Object::Dictionary(func));
    // 色が一定なので、どこまで延長しても同じ (全面を同じ色で塗る)
    new_shading.set(
        "Extend",
        Object::Array(vec![Object::Boolean(true), Object::Boolean(true)]),
    );
    let mut out = pat.clone();
    out.set(
        "Matrix",
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(0),
        ]),
    );
    out.set("Shading", Object::Dictionary(new_shading));
    Some(out)
}

fn array_nums(doc: &Document, o: &Object) -> Option<Vec<f64>> {
    match deref(doc, o) {
        Object::Array(a) => a.iter().map(|x| num(deref(doc, x))).collect(),
        _ => None,
    }
}

/// /Extend の (始端, 終端)。無ければ (false, false)。
fn extend_flags(doc: &Document, sh: &Dictionary) -> (bool, bool) {
    let flag = |o: Option<&Object>| matches!(o.map(|x| deref(doc, x)), Some(Object::Boolean(true)));
    match sh.get(b"Extend").ok().map(|o| deref(doc, o)) {
        Some(Object::Array(a)) => (flag(a.first()), flag(a.get(1))),
        _ => (false, false),
    }
}

/// 行列が壊れたとき、パターン空間の全ての点が潰れる原点 (0, 0) の色。決められなければ None。
fn constant_color(doc: &Document, sh: &Dictionary) -> Option<Vec<f32>> {
    let stype = num(deref(doc, sh.get(b"ShadingType").ok()?))? as i64;
    let c = array_nums(doc, sh.get(b"Coords").ok()?)?;
    let (ext0, ext1) = extend_flags(doc, sh);
    // true: 終端の色、false: 始端の色
    let at_end = match stype {
        2 => {
            let [x0, y0, x1, y1] = c[..] else {
                return None;
            };
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len2 = dx * dx + dy * dy;
            if len2 <= 0.0 {
                return None;
            }
            // 原点を、始端→終端の軸へ射影した位置 (0 が始端、1 が終端)
            let s = (-x0 * dx - y0 * dy) / len2;
            if s >= 1.01 && ext1 {
                true
            } else if s <= -0.01 && ext0 {
                false
            } else {
                return None;
            }
        }
        3 => {
            let [x0, y0, r0, x1, y1, r1] = c[..] else {
                return None;
            };
            let concentric = (x0 - x1).abs() < 1e-6 && (y0 - y1).abs() < 1e-6;
            if !concentric || r0 < 0.0 || r1 <= r0 {
                return None;
            }
            if x1.hypot(y1) > r1 + 1.0 && ext1 {
                true
            } else {
                return None;
            }
        }
        _ => return None,
    };
    function_end_color(doc, sh.get(b"Function").ok()?, at_end, 0)
}

/// 関数の、終端 (`at_end`) または始端の色。形式 2・3 (と、その配列) だけ。
fn function_end_color(doc: &Document, f: &Object, at_end: bool, depth: usize) -> Option<Vec<f32>> {
    if depth > 8 {
        return None;
    }
    match deref(doc, f) {
        // 成分ごとの関数の配列: 各関数の出力は 1 成分
        Object::Array(a) => a
            .iter()
            .map(|o| match function_end_color(doc, o, at_end, depth + 1)?[..] {
                [v] => Some(v),
                _ => None,
            })
            .collect(),
        Object::Dictionary(d) => match num(deref(doc, d.get(b"FunctionType").ok()?))? as i64 {
            2 => {
                let key: &[u8] = if at_end { b"C1" } else { b"C0" };
                match d.get(key) {
                    Ok(o) => Some(
                        array_nums(doc, o)?
                            .into_iter()
                            .map(|v| v as f32)
                            .collect(),
                    ),
                    Err(_) => Some(vec![if at_end { 1.0 } else { 0.0 }]),
                }
            }
            3 => {
                let Object::Array(fs) = deref(doc, d.get(b"Functions").ok()?) else {
                    return None;
                };
                let k = if at_end { fs.len().checked_sub(1)? } else { 0 };
                // /Encode が区間を逆向きに使うときは、端が入れ替わるので、直さない
                if let Some(e) = d.get(b"Encode").ok().and_then(|o| array_nums(doc, o))
                    && e.get(2 * k)? >= e.get(2 * k + 1)?
                {
                    return None;
                }
                function_end_color(doc, fs.get(k)?, at_end, depth + 1)
            }
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(v: f32) -> Object {
        Object::Real(v)
    }
    fn arr(v: Vec<Object>) -> Object {
        Object::Array(v)
    }
    fn exp(c0: [f32; 3], c1: [f32; 3]) -> Object {
        let mut d = Dictionary::new();
        d.set("FunctionType", Object::Integer(2));
        d.set("Domain", arr(vec![r(0.0), r(1.0)]));
        d.set("C0", arr(c0.iter().map(|v| r(*v)).collect()));
        d.set("C1", arr(c1.iter().map(|v| r(*v)).collect()));
        d.set("N", Object::Integer(1));
        Object::Dictionary(d)
    }
    fn shading(stype: i64, coords: Vec<f32>, extend: [bool; 2], func: Object) -> Object {
        let mut d = Dictionary::new();
        d.set("ShadingType", Object::Integer(stype));
        d.set("ColorSpace", "DeviceRGB");
        d.set("Coords", arr(coords.into_iter().map(r).collect()));
        d.set(
            "Extend",
            arr(vec![Object::Boolean(extend[0]), Object::Boolean(extend[1])]),
        );
        d.set("Function", func);
        Object::Dictionary(d)
    }
    fn pattern(matrix: Vec<Object>, sh: Object) -> Dictionary {
        let mut d = Dictionary::new();
        d.set("Type", "Pattern");
        d.set("PatternType", Object::Integer(2));
        d.set("Matrix", arr(matrix));
        d.set("Shading", sh);
        d
    }
    fn broken() -> Vec<Object> {
        vec![
            Object::Integer(i64::MAX),
            Object::Integer(i64::MIN),
            Object::Integer(i64::MIN),
            Object::Integer(i64::MIN),
            r(3201746.8),
            r(32555642.0),
        ]
    }
    fn ok_matrix() -> Vec<Object> {
        vec![r(1.33), r(-1.64), r(-3.13), r(-2.55), r(292.13), r(213.0)]
    }
    fn nums(d: &Dictionary, key: &[u8]) -> Vec<f64> {
        match d.get(key).unwrap() {
            Object::Array(a) => a.iter().map(|o| num(o).unwrap()).collect(),
            o => panic!("not an array: {o:?}"),
        }
    }
    fn dict<'a>(doc: &'a Document, id: ObjectId) -> &'a Dictionary {
        match doc.objects.get(&id).unwrap() {
            Object::Dictionary(d) => d,
            o => panic!("not a dictionary: {o:?}"),
        }
    }
    fn add(doc: &mut Document, d: Dictionary) -> ObjectId {
        doc.add_object(Object::Dictionary(d))
    }

    #[test]
    fn concentric_radial_with_broken_matrix_becomes_end_color() {
        // Canva の影: 白→灰色、半径 2.83、行列が桁あふれ
        let mut doc = Document::with_version("1.5");
        let sh = shading(
            3,
            vec![110.18, 120.27, 0.0, 110.18, 120.27, 2.83],
            [true, true],
            exp([1.0, 1.0, 1.0], [0.8, 0.8, 0.8]),
        );
        let id = add(&mut doc, pattern(broken(), sh));
        assert_eq!(fix_degenerate_pattern_matrices(&mut doc), 1);
        let p = dict(&doc, id);
        assert_eq!(nums(p, b"Matrix"), vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let Object::Dictionary(s) = p.get(b"Shading").unwrap() else {
            panic!()
        };
        let Object::Dictionary(f) = s.get(b"Function").unwrap() else {
            panic!()
        };
        for key in [&b"C0"[..], b"C1"] {
            for v in nums(f, key) {
                assert!((v - 0.8).abs() < 1e-6, "{v}");
            }
        }
        // 直した後は、もう直すものが無い
        assert_eq!(fix_degenerate_pattern_matrices(&mut doc), 0);
    }

    #[test]
    fn normal_matrix_is_left_alone() {
        let mut doc = Document::with_version("1.5");
        let sh = shading(
            3,
            vec![110.0, 120.0, 0.0, 110.0, 120.0, 2.83],
            [true, true],
            exp([1.0, 1.0, 1.0], [0.8, 0.8, 0.8]),
        );
        let id = add(&mut doc, pattern(ok_matrix(), sh));
        let before = dict(&doc, id).clone();
        assert_eq!(fix_degenerate_pattern_matrices(&mut doc), 0);
        assert_eq!(dict(&doc, id), &before);
    }

    #[test]
    fn origin_inside_gradient_is_not_touched() {
        // 原点が円の中なら、色は一色にならない (直さない)
        let mut doc = Document::with_version("1.5");
        let sh = shading(
            3,
            vec![0.0, 0.0, 0.0, 0.0, 0.0, 50.0],
            [true, true],
            exp([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]),
        );
        let id = add(&mut doc, pattern(broken(), sh));
        let before = dict(&doc, id).clone();
        assert_eq!(fix_degenerate_pattern_matrices(&mut doc), 0);
        assert_eq!(dict(&doc, id), &before);
    }

    #[test]
    fn non_extended_end_is_not_touched() {
        let mut doc = Document::with_version("1.5");
        let sh = shading(
            3,
            vec![110.0, 120.0, 0.0, 110.0, 120.0, 2.83],
            [true, false],
            exp([1.0, 1.0, 1.0], [0.8, 0.8, 0.8]),
        );
        let id = add(&mut doc, pattern(broken(), sh));
        assert_eq!(fix_degenerate_pattern_matrices(&mut doc), 0);
        assert_eq!(nums(dict(&doc, id), b"Matrix")[0], i64::MAX as f64);
    }

    #[test]
    fn axial_stitching_uses_last_function_end() {
        // 軸のグラデーション (形式 3: 2 区間)。原点は終端の先 (s = 5) なので、最後の区間の終端色
        let mut stitch = Dictionary::new();
        stitch.set("FunctionType", Object::Integer(3));
        stitch.set("Domain", arr(vec![r(0.0), r(1.0)]));
        stitch.set(
            "Functions",
            arr(vec![
                exp([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
                exp([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            ]),
        );
        stitch.set("Bounds", arr(vec![r(0.5)]));
        stitch.set("Encode", arr(vec![r(0.0), r(1.0), r(0.0), r(1.0)]));
        let mut doc = Document::with_version("1.5");
        let sh = shading(
            2,
            vec![-5.0, 0.0, -4.0, 0.0],
            [true, true],
            Object::Dictionary(stitch),
        );
        let id = add(&mut doc, pattern(broken(), sh));
        assert_eq!(fix_degenerate_pattern_matrices(&mut doc), 1);
        let Object::Dictionary(s) = dict(&doc, id).get(b"Shading").unwrap() else {
            panic!()
        };
        let Object::Dictionary(f) = s.get(b"Function").unwrap() else {
            panic!()
        };
        assert_eq!(nums(f, b"C1"), vec![0.0, 0.0, 1.0]);
    }

    #[test]
    fn shading_given_by_reference_is_resolved() {
        let mut doc = Document::with_version("1.5");
        let sh = shading(
            3,
            vec![10.0, 10.0, 0.0, 10.0, 10.0, 1.0],
            [true, true],
            exp([1.0, 1.0, 1.0], [0.8, 0.8, 0.8]),
        );
        let sh_id = doc.add_object(sh);
        let id = add(&mut doc, pattern(broken(), Object::Reference(sh_id)));
        assert_eq!(fix_degenerate_pattern_matrices(&mut doc), 1);
        // 共有されていた元のシェーディングは、書き換えない
        let Object::Dictionary(orig) = doc.objects.get(&sh_id).unwrap() else {
            panic!()
        };
        let Object::Dictionary(f) = orig.get(b"Function").unwrap() else {
            panic!()
        };
        assert_eq!(nums(f, b"C0"), vec![1.0, 1.0, 1.0]);
        assert!(matches!(
            dict(&doc, id).get(b"Shading").unwrap(),
            Object::Dictionary(_)
        ));
    }
}
