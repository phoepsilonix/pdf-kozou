// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// pdf-kozou-core/src/image_recompress.rs
//
// 埋め込み画像を「ページ上での実表示サイズ」から逆算した必要ピクセル数まで
// ダウンサンプルし、指定 JPEG 品質で再圧縮する。
//
// 手順:
//   1. lopdf でコンテンツストリームを解析し、cm/q/Q で CTM を追跡しながら
//      Do (Form 再帰含む) で描画される Image XObject ごとに、ページ座標上での
//      表示サイズ（pt）の最大値を集計する。
//   2. 表示サイズ(pt) と目標 DPI から必要ピクセル数を求め、画像のネイティブ
//      ピクセル数がそれを一定以上上回る場合のみ、image crate でデコード→
//      リサイズ→指定品質で JPEG 再エンコードし、同じ xref のストリームを
//      その場で置き換える（参照側の Resources 辞書は一切変更不要）。
//
// 制限事項:
//   - 対象は次の3種類の画像のみ:
//       (a) Filter が単一の /DCTDecode (JPEG)
//       (b) Filter が単一の /FlateDecode (または無フィルタ) の生ビットマップで、
//           BitsPerComponent=8、ColorSpace が DeviceGray/DeviceRGB/DeviceCMYK
//           (または ICCBased の N=1/3/4 相当) のもの。
//           このケースは「表示サイズを超えているか」に関わらず、常に JPEG へ
//           変換する（Flate生ビットマップは元々ほぼ無圧縮に近く、JPEG化する
//           だけで大幅に縮小できるため）。
//       (c) Filter が [/FlateDecode /DCTDecode] の2要素配列 (JPEG バイト列を
//           さらに Flate で包んだもの。Canva 等一部の生成ツールが出力する)。
//           Flate を展開した結果を JPEG として (a) と同じ経路で扱う。
//     Indexed / 1bit・16bit / CCITTFaxDecode / JBIG2Decode / JPXDecode や、
//     上記以外の複合フィルタはデコード経路が複雑なため安全側でスキップする
//     （元のまま保持）。
//   - インライン画像 (BI...EI) は対象外。
//   - /SMask (アルファ) は本体とは独立に扱う。マスクは JPEG にせず、
//     必要なら表示サイズから決めた寸法へロスレス (Flate) のまま縮小する。
//     他の画像のマスクとして使われている画像は、本体側の JPEG 変換の
//     対象から外す。

use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::{HashMap, HashSet};

/// 画像を最適化 (ダウンサンプル・クロップ) の対象にしなかった理由。
/// 通知するかどうかは理由ごとに決める (`notify`)。
///
/// 対応する画像形式を増やす (例: パレット PNG = Indexed) と、`UnsupportedFormat` に当たる
/// 画像が減るだけで、通知の仕組みは変えなくてよい。新しい理由を足すときは `ALL` / `notify` /
/// `describe` にも足す。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// 内容ストリームを解析できず、画像の描かれ方 (表示サイズ・見えている範囲) を確定できない。
    /// 本来は処理できるはずの画像なので、利用者へ通知する。
    UnparsableContent,
    /// 対応していない画像形式 (JBIG2 / JPX / CCITT / Indexed など)。設計上の対象外なので通知しない。
    UnsupportedFormat,
}

impl SkipReason {
    pub const ALL: [SkipReason; 2] = [SkipReason::UnparsableContent, SkipReason::UnsupportedFormat];

    /// 利用者へ通知するか ("処理できるはずなのにできなかった" 理由だけ true)。
    pub fn notify(self) -> bool {
        matches!(self, SkipReason::UnparsableContent)
    }

    /// 通知の理由文 (他の通知の理由と同じく英語)。
    fn describe(self) -> &'static str {
        match self {
            SkipReason::UnparsableContent => "content stream could not be parsed",
            SkipReason::UnsupportedFormat => "unsupported image format",
        }
    }
}

#[derive(Debug, Default)]
pub struct ImageRecompressStats {
    pub images_scanned: usize,
    pub images_recompressed: usize,
    /// 最適化の対象にしなかった画像の数 (理由別)。
    pub skipped: HashMap<SkipReason, usize>,
    pub images_cropped: usize,
    pub images_stubbed: usize,
    /// 使われていない /XObject リソース参照を外した数 (切り詰めオプション時)。
    pub xobjects_pruned: usize,
}

#[derive(Clone, Copy, Debug)]
struct Matrix {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Matrix {
    const IDENTITY: Matrix = Matrix {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// PDF 仕様 8.3.4 の行列連結: self を先に適用し、続けて other を適用する
    /// (= 新しい CTM は「self × other」)
    fn concat(&self, other: &Matrix) -> Matrix {
        Matrix {
            a: self.a * other.a + self.b * other.c,
            b: self.a * other.b + self.b * other.d,
            c: self.c * other.a + self.d * other.c,
            d: self.c * other.b + self.d * other.d,
            e: self.e * other.a + self.f * other.c + other.e,
            f: self.e * other.b + self.f * other.d + other.f,
        }
    }

    /// 単位正方形の辺 (1,0), (0,1) を変換した際の長さ = ページ上の表示サイズ(pt)
    fn displayed_size(&self) -> (f64, f64) {
        let wx = self.a;
        let wy = self.b;
        let hx = self.c;
        let hy = self.d;
        let w = (wx * wx + wy * wy).sqrt();
        let h = (hx * hx + hy * hy).sqrt();
        (w, h)
    }
}

fn obj_to_f64(o: &Object) -> f64 {
    match o {
        Object::Integer(i) => *i as f64,
        Object::Real(r) => *r as f64,
        _ => 0.0,
    }
}

/// obj が Dictionary そのもの、または Dictionary への参照であれば解決して返す
fn resolve_dict(doc: &Document, obj: &Object) -> Option<Dictionary> {
    let (_, resolved) = doc.dereference(obj).ok()?;
    resolved.as_dict().ok().cloned()
}

/// Object::as_dict() は Object::Dictionary にしかマッチせず、
/// Image/Form XObject のように実体が Object::Stream (かつ辞書を
/// stream.dict に持つ) ケースは Err になってしまう。
/// 画像・Form XObject はどちらも常に Stream なので、Do 呼び出し先の
/// XObject を扱う箇所では必ずこちらを使う。
fn as_dict_any(obj: &Object) -> Option<&Dictionary> {
    match obj {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// ページ (または Form) の /Resources を辞書として解決する。
/// ページ自身に無ければ /Parent を辿って継承分を探す（PDF の仕様どおり）。
fn resolve_resources(doc: &Document, obj_id: ObjectId) -> Option<Dictionary> {
    let mut current = obj_id;
    loop {
        let dict = doc.get_object(current).ok()?.as_dict().ok()?;
        if let Ok(res) = dict.get(b"Resources")
            && let Some(res_dict) = resolve_dict(doc, res)
        {
            return Some(res_dict);
        }
        match dict.get(b"Parent") {
            Ok(Object::Reference(p)) => current = *p,
            _ => return None,
        }
    }
}

/// 内容ストリーム (配列なら連結) の中身。
/// 伸長できないストリームがあれば `complete` を false にする (その内容は結果に入らない)。
fn get_content_bytes(doc: &Document, obj: &Object, complete: &mut bool) -> Vec<u8> {
    let mut out = Vec::new();
    match obj {
        Object::Reference(id) => {
            if let Ok(resolved) = doc.get_object(*id) {
                out.extend(get_content_bytes(doc, resolved, complete));
            }
        }
        Object::Array(arr) => {
            for item in arr {
                out.extend(get_content_bytes(doc, item, complete));
                if !out.ends_with(b"\n") {
                    out.push(b'\n');
                }
            }
        }
        Object::Stream(s) => match content_stream_bytes(s) {
            Ok(data) => out.extend(data),
            Err(_) => *complete = false,
        },
        _ => {}
    }
    out
}

/// 1 つの XObject 辞書 (/Image or /Form) を CTM 付きで走査し、
impl ImageRecompressStats {
    /// `reason` で対象にしなかった画像の数
    pub fn skipped(&self, reason: SkipReason) -> usize {
        self.skipped.get(&reason).copied().unwrap_or(0)
    }

    fn set_skipped(&mut self, reason: SkipReason, n: usize) {
        if n > 0 {
            self.skipped.insert(reason, n);
        }
    }

    fn add_skipped(&mut self, reason: SkipReason) {
        *self.skipped.entry(reason).or_insert(0) += 1;
    }

    /// 利用者へ通知すべきスキップの説明 (例: "3 image(s) left as is: content stream could not
    /// be parsed")。通知すべきものが無ければ None。
    pub fn notice_reason(&self) -> Option<String> {
        let parts: Vec<String> = SkipReason::ALL
            .iter()
            .filter(|r| r.notify())
            .filter_map(|&r| {
                let n = self.skipped(r);
                (n > 0).then(|| format!("{n} image(s) left as is: {}", r.describe()))
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// Image XObject か
pub(crate) fn is_image_xobject(doc: &Document, id: ObjectId) -> bool {
    matches!(
        doc.get_object(id),
        Ok(Object::Stream(s))
            if s.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(b"Image")
    )
}

/// `resources` の /XObject が指すオブジェクトを、Form XObject の /Resources をたどって
/// すべて集める。内容ストリームを解析できなかったとき、そこから描かれうる画像を
/// 「判定不能」として扱う (表示サイズやクロップを確定しない) のに使う。
pub(crate) fn collect_resource_xobjects(
    doc: &Document,
    resources: &Dictionary,
) -> HashSet<ObjectId> {
    let mut out = HashSet::new();
    collect_xobjects_into(doc, resources, &mut out, 0);
    out
}

fn collect_xobjects_into(
    doc: &Document,
    resources: &Dictionary,
    out: &mut HashSet<ObjectId>,
    depth: u32,
) {
    if depth > 12 {
        return;
    }
    let Some(xobjects) = resources
        .get(b"XObject")
        .ok()
        .and_then(|o| resolve_dict(doc, o))
    else {
        return;
    };
    for (_, v) in xobjects.iter() {
        let Object::Reference(id) = v else {
            continue;
        };
        if !out.insert(*id) {
            continue;
        }
        if let Ok(Object::Stream(s)) = doc.get_object(*id)
            && let Some(res) = s
                .dict
                .get(b"Resources")
                .ok()
                .and_then(|o| resolve_dict(doc, o))
        {
            collect_xobjects_into(doc, &res, out, depth + 1);
        }
    }
}

/// 画像の表示サイズ最大値を `needed` に集計する。
/// 内容ストリームを解析しきれなかったときは、そこから描かれうる画像を `unparsable` に集める
/// (decode は解析できない箇所から先を黙って捨てるので、decode_content で確かめる)。
#[allow(clippy::too_many_arguments)]
fn walk_content(
    doc: &Document,
    content_bytes: &[u8],
    resources: &Dictionary,
    ctm: Matrix,
    depth: u32,
    visiting: &mut HashSet<ObjectId>,
    needed: &mut HashMap<ObjectId, (f64, f64)>,
    unparsable: &mut HashSet<ObjectId>,
) {
    if depth > 12 {
        return;
    }
    let content = match crate::content_filter::decode_content(content_bytes) {
        Ok(c) => c,
        Err(_) => {
            unparsable.extend(collect_resource_xobjects(doc, resources));
            return;
        }
    };

    let mut stack: Vec<Matrix> = Vec::new();
    let mut cur = ctm;

    let xobject_dict: Option<Dictionary> = resources
        .get(b"XObject")
        .ok()
        .and_then(|o| resolve_dict(doc, o));

    for op in &content.operations {
        match op.operator.as_str() {
            "q" => stack.push(cur),
            "Q" => {
                if let Some(m) = stack.pop() {
                    cur = m;
                }
            }
            "cm" if op.operands.len() == 6 => {
                let m = Matrix {
                    a: obj_to_f64(&op.operands[0]),
                    b: obj_to_f64(&op.operands[1]),
                    c: obj_to_f64(&op.operands[2]),
                    d: obj_to_f64(&op.operands[3]),
                    e: obj_to_f64(&op.operands[4]),
                    f: obj_to_f64(&op.operands[5]),
                };
                cur = m.concat(&cur);
            }
            "Do" if op.operands.len() == 1 => {
                let name = match &op.operands[0] {
                    Object::Name(n) => n.clone(),
                    _ => continue,
                };
                let Some(xobj_dict) = &xobject_dict else {
                    continue;
                };
                let Ok(entry) = xobj_dict.get(&name) else {
                    continue;
                };
                let Object::Reference(xref) = entry else {
                    continue;
                };
                let Ok(xobj) = doc.get_object(*xref) else {
                    continue;
                };
                let Some(xobj_dict_inner) = as_dict_any(xobj) else {
                    continue;
                };
                let subtype = xobj_dict_inner
                    .get(b"Subtype")
                    .ok()
                    .and_then(|o| o.as_name().ok())
                    .map(|s| s.to_vec());

                match subtype.as_deref() {
                    Some(b"Image") => {
                        let (w, h) = cur.displayed_size();
                        let e = needed.entry(*xref).or_insert((0.0, 0.0));
                        if w > e.0 {
                            e.0 = w;
                        }
                        if h > e.1 {
                            e.1 = h;
                        }
                    }
                    Some(b"Form") => {
                        if visiting.contains(xref) {
                            continue; // 循環参照防止
                        }
                        let form_matrix = xobj_dict_inner
                            .get(b"Matrix")
                            .ok()
                            .and_then(|o| o.as_array().ok())
                            .filter(|a| a.len() == 6)
                            .map(|a| Matrix {
                                a: obj_to_f64(&a[0]),
                                b: obj_to_f64(&a[1]),
                                c: obj_to_f64(&a[2]),
                                d: obj_to_f64(&a[3]),
                                e: obj_to_f64(&a[4]),
                                f: obj_to_f64(&a[5]),
                            })
                            .unwrap_or(Matrix::IDENTITY);
                        let form_ctm = form_matrix.concat(&cur);
                        let form_resources = xobj_dict_inner
                            .get(b"Resources")
                            .ok()
                            .and_then(|o| resolve_dict(doc, o))
                            .unwrap_or_else(|| resources.clone());
                        let form_bytes = if let Object::Stream(s) = xobj {
                            content_stream_bytes(s).unwrap_or_else(|_| {
                                // 伸長できない Form。中で描かれうる画像は、表示サイズを確定できない
                                unparsable.extend(collect_resource_xobjects(doc, &form_resources));
                                Vec::new()
                            })
                        } else {
                            Vec::new()
                        };
                        visiting.insert(*xref);
                        walk_content(
                            doc,
                            &form_bytes,
                            &form_resources,
                            form_ctm,
                            depth + 1,
                            visiting,
                            needed,
                            unparsable,
                        );
                        visiting.remove(xref);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// 対応している画像ソースの種類。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SourceKind {
    /// Filter=/DCTDecode (JPEG)。表示サイズを超える場合のみ対象にする。
    Dct,
    /// Filter=[/FlateDecode /DCTDecode]。Flate を展開すれば JPEG バイト列に
    /// なる複合フィルタ。扱いは Dct と同じ (表示サイズを超える場合のみ対象)。
    DctFlateWrapped,
    /// Filter=/FlateDecode (または無フィルタ) の生ビットマップ。
    /// 常に JPEG へ変換する（元々ほぼ無圧縮なので DPI 未設定でも縮小効果が大きい）。
    RawGray8,
    RawRgb8,
    RawCmyk8,
}

impl SourceKind {
    fn is_raw(self) -> bool {
        !matches!(self, SourceKind::Dct | SourceKind::DctFlateWrapped)
    }
}

/// ColorSpace オブジェクトから (成分数, グレースケールか) を判定する。
/// 対応: DeviceGray/CalGray(1), DeviceRGB/CalRGB(3), DeviceCMYK(4),
///       ICCBased ([/ICCBased ref] で参照先ストリームの /N を見る)。
/// Indexed 等、上記以外は None (未対応)。
pub(crate) fn colorspace_components(doc: &Document, cs: &Object) -> Option<u8> {
    let (_, resolved) = doc.dereference(cs).ok()?;
    match resolved {
        Object::Name(n) => match n.as_slice() {
            b"DeviceGray" | b"CalGray" => Some(1),
            b"DeviceRGB" | b"CalRGB" => Some(3),
            b"DeviceCMYK" => Some(4),
            _ => None,
        },
        Object::Array(arr) => {
            let head = arr.first()?.as_name().ok()?;
            match head {
                b"ICCBased" => {
                    let stream_obj = arr.get(1)?;
                    let (_, resolved_stream) = doc.dereference(stream_obj).ok()?;
                    let stream = resolved_stream.as_stream().ok()?;
                    stream.dict.get(b"N").ok()?.as_i64().ok().map(|n| n as u8)
                }
                b"CalGray" => Some(1),
                b"CalRGB" => Some(3),
                _ => None, // Indexed / DeviceN / Separation / Lab 等は未対応
            }
        }
        _ => None,
    }
}

/// 画像辞書から SourceKind を判定する。未対応の場合は None。
/// `lopdf::Stream::decompressed_content()` は Filter キーが一つも無い
/// ストリーム(PDF仕様上は「フィルタ無しの生データ」として正当)に対して
/// `filters()` の実装上 `Err` を返してしまう(`self.dict.get(b"Filter")?`
/// が素通しで失敗するため)。本来は生バイト列をそのまま返すのが正しい
/// 挙動なので、その分だけこちらで肩代わりする。
/// (`set_plain_content()` は Filter キーを削除するため、切り出し・
/// クロップ後の書き戻しストリームでは特に必須。)
pub(crate) fn stream_bytes(stream: &lopdf::Stream) -> Result<Vec<u8>, lopdf::Error> {
    if stream.dict.get(b"Filter").is_err() {
        Ok(stream.content.clone())
    } else {
        stream.decompressed_content()
    }
}

/// zlib (Flate) ストリームの状態
enum FlateState {
    /// 最後まで伸長でき、チェックサムも合う
    Complete,
    /// チェックサム (adler32) の欠落・不一致以外は壊れていない。
    /// 値は、チェックサムを正しく付け直したストリーム
    ChecksumDamaged(Vec<u8>),
    /// 壊れている、または途中で切れている
    Broken,
}

/// adler32 (zlib のチェックサム)
fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// 2 バイトの zlib ヘッダを飛ばして生の deflate として最後まで伸長できるなら、
/// 伸長した内容に合う adler32 を付け直した zlib ストリームを返す。
/// (末尾のチェックサムの後ろに余分なバイトがあっても、deflate の終わりまでで切る。)
fn with_fixed_zlib_checksum(input: &[u8]) -> Option<Vec<u8>> {
    use flate2::bufread::DeflateDecoder;
    use std::io::Read;
    if input.len() <= 2 {
        return None;
    }
    let mut rest = &input[2..];
    let mut out = Vec::new();
    DeflateDecoder::new(&mut rest).read_to_end(&mut out).ok()?;
    let used = input.len() - rest.len();
    let mut fixed = input[..used].to_vec();
    fixed.extend_from_slice(&adler32(&out).to_be_bytes());
    Some(fixed)
}

/// Flate として最後まで伸長できるかを調べる。
///
/// lopdf の伸長は、壊れた・途中で切れた Flate でも Err にせず、空か途中までの内容を Ok で返す。
/// 内容ストリームの一部が欠けても、そのままでは気づけないので、別に確かめる。
/// zlib のチェックサム (adler32) の欠落・不一致だけなら、2 バイトの zlib ヘッダを飛ばして
/// 生の deflate として読み直し、最後まで伸長できれば、チェックサムだけが壊れているとみなす。
/// (壊れたデータがたまたま有効な deflate になり、チェックサムだけが合わない場合は、
/// チェックサムの不一致と区別できない。lopdf やビューアと同じ許容範囲として受け入れる。)
fn flate_state(input: &[u8]) -> FlateState {
    use flate2::read::ZlibDecoder;
    if input.is_empty() || std::io::copy(&mut ZlibDecoder::new(input), &mut std::io::sink()).is_ok()
    {
        return FlateState::Complete;
    }
    match with_fixed_zlib_checksum(input) {
        Some(fixed) => FlateState::ChecksumDamaged(fixed),
        None => FlateState::Broken,
    }
}

/// Flate として最後まで伸長できるか (チェックサムだけの破損は伸長できるものとする)。
#[cfg(test)]
pub(crate) fn flate_is_complete(input: &[u8]) -> bool {
    !matches!(flate_state(input), FlateState::Broken)
}

/// 内容ストリーム (ページの内容・Form XObject) の中身。`stream_bytes` と違い、Flate が壊れて
/// いたり途中で切れていたりして内容が欠けるときも Err にする。
/// 画像データには使わない (内容ストリームより大きく、二重に伸長するのは無駄なため)。
pub(crate) fn content_stream_bytes(stream: &lopdf::Stream) -> Result<Vec<u8>, String> {
    let stream = readable_flate(stream)?;
    stream_bytes(&stream).map_err(|e| e.to_string())
}

/// `content_stream_bytes` の、伸長後の大きさに上限 (`limit` バイト) を設ける版。
/// 超えるとき、壊れた・途中で切れた Flate のとき、伸長できないときは Err。
pub(crate) fn content_stream_bytes_with_limit(
    stream: &lopdf::Stream,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let stream = readable_flate(stream)?;
    stream
        .decompressed_content_with_limit(limit)
        .map_err(|e| e.to_string())
}

/// 内容ストリームを、lopdf で最後まで伸長できる形にして返す。
///
/// Flate だけで符号化されたストリームが最後まで伸長できなければ Err。
/// チェックサムだけが壊れているときは、チェックサムを付け直したコピーを返す。
/// (flate2 のバックエンドが zlib-rs のとき、チェックサムの不一致があると、lopdf は
/// それまでに伸長した分の一部を捨て、途中までの内容を Ok で返してしまう。)
fn readable_flate(stream: &lopdf::Stream) -> Result<std::borrow::Cow<'_, lopdf::Stream>, String> {
    use std::borrow::Cow;
    let flate_only = stream
        .filters()
        .map(|f| f.len() == 1 && f[0] == b"FlateDecode")
        .unwrap_or(false);
    if !flate_only {
        return Ok(Cow::Borrowed(stream));
    }
    match flate_state(&stream.content) {
        FlateState::Complete => Ok(Cow::Borrowed(stream)),
        FlateState::ChecksumDamaged(fixed) => {
            let mut repaired = stream.clone();
            repaired.content = fixed;
            Ok(Cow::Owned(repaired))
        }
        FlateState::Broken => Err("corrupt or truncated Flate stream".into()),
    }
}

/// テスト用: 伸長できない、または内容が欠ける内容ストリームの例 (種類名, ストリーム)。
/// lopdf の伸長は壊れた Flate を Err にしないので、`content_stream_bytes` が検出する。
#[cfg(test)]
pub(crate) fn broken_content_streams() -> Vec<(&'static str, lopdf::Stream)> {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&b"q 1 0 0 1 0 0 cm 0 0 5 5 re f Q ".repeat(50))
        .unwrap();
    let z = enc.finish().unwrap();
    let mk = |filter: &str, data: Vec<u8>| {
        lopdf::Stream::new(lopdf::dictionary! { "Filter" => filter }, data)
    };
    vec![
        (
            "garbage",
            mk("FlateDecode", b"this is not zlib data".to_vec()),
        ),
        ("truncated", mk("FlateDecode", z[..z.len() / 2].to_vec())),
        (
            "unimplemented filter",
            mk("CCITTFaxDecode", b"\x02abc\x80".to_vec()),
        ),
        (
            "unimplemented filter 2",
            mk("JPXDecode", b"\x02abc\x80".to_vec()),
        ),
        (
            "unimplemented filter 3",
            mk("JBIG2Decode", b"\x02abc\x80".to_vec()),
        ),
    ]
}

/// /Decode が無い、または各成分が恒等 ([0 1 0 1 ...]) かどうか。
/// 再エンコード時に /Decode を落とすため、反転指定があると色が変わる。
pub(crate) fn decode_is_default(dict: &Dictionary) -> bool {
    match dict.get(b"Decode") {
        Err(_) => true,
        Ok(o) => match o.as_array() {
            Ok(arr) => {
                arr.len() % 2 == 0
                    && arr
                        .chunks(2)
                        .all(|p| obj_to_f64(&p[0]) == 0.0 && obj_to_f64(&p[1]) == 1.0)
            }
            Err(_) => false,
        },
    }
}

/// DCT (JPEG) 画像を image クレートで RGB/Gray として再エンコードしても
/// 色が変わらないか。ColorSpace が Gray/RGB 相当 (成分数 1 か 3) で、
/// /Decode が恒等の場合のみ true。CMYK/YCCK JPEG は RGB 化すると色が
/// 変わる (ColorSpace を書き換えない実装のため) ので対象外にする。
fn dct_is_safely_reencodable(doc: &Document, dict: &Dictionary) -> bool {
    let comps = dict
        .get(b"ColorSpace")
        .ok()
        .and_then(|cs| colorspace_components(doc, cs));
    matches!(comps, Some(1) | Some(3)) && decode_is_default(dict)
}

pub(crate) fn classify_source(doc: &Document, dict: &Dictionary) -> Option<SourceKind> {
    let filter_name: Option<&[u8]> = match dict.get(b"Filter") {
        Ok(Object::Name(n)) => Some(n.as_slice()),
        Err(_) => None, // Filter 無し = 無圧縮の生データ
        Ok(Object::Array(arr)) => {
            // [/FlateDecode /DCTDecode] のみ対応 (Flate展開後がJPEGバイト列になる形)。
            // それ以外の配列 (ASCII85+LZW 等) は非対応。
            let names: Option<Vec<&[u8]>> = arr.iter().map(|o| o.as_name().ok()).collect();
            return match names.as_deref() {
                Some([b"FlateDecode", b"DCTDecode"]) => {
                    dct_is_safely_reencodable(doc, dict).then_some(SourceKind::DctFlateWrapped)
                }
                _ => None,
            };
        }
        _ => return None,
    };
    match filter_name {
        Some(b"DCTDecode") => {
            return dct_is_safely_reencodable(doc, dict).then_some(SourceKind::Dct);
        }
        Some(b"FlateDecode") | None => {} // 下で成分数を見て判定
        _ => return None,                 // CCITTFaxDecode / JBIG2Decode / JPXDecode 等は非対応
    }

    let bpc = dict.get(b"BitsPerComponent").ok()?.as_i64().ok()?;
    if bpc != 8 {
        return None; // 1bit線画 / 16bit 等は非対応
    }
    let cs = dict.get(b"ColorSpace").ok()?;
    match colorspace_components(doc, cs)? {
        1 => Some(SourceKind::RawGray8),
        3 => Some(SourceKind::RawRgb8),
        4 => Some(SourceKind::RawCmyk8),
        _ => None,
    }
}

pub(crate) fn image_native_size(dict: &Dictionary) -> Option<(i64, i64)> {
    let w = dict.get(b"Width").ok()?.as_i64().ok()?;
    let h = dict.get(b"Height").ok()?.as_i64().ok()?;
    Some((w, h))
}

/// 1 枚の画像ストリームを target_w x target_h にダウンサンプルし、
/// 指定 JPEG 品質で再エンコードして in-place で置き換える。
fn recompress_one(
    doc: &mut Document,
    xref: ObjectId,
    target_w: u32,
    target_h: u32,
    quality: u8,
) -> Result<(), String> {
    use image::codecs::jpeg::JpegEncoder;
    use image::{ColorType, DynamicImage, GrayImage, ImageEncoder, RgbImage};

    let (kind, raw_bytes, native_w, native_h, decode_inverted, orig_cs) = {
        let obj = doc
            .get_object(xref)
            .map_err(|e| format!("get image {xref:?}: {e}"))?;
        let stream = obj
            .as_stream()
            .map_err(|e| format!("image {xref:?} as_stream: {e}"))?;
        let dict = &stream.dict;
        let kind = classify_source(doc, dict)
            .ok_or_else(|| format!("image {xref:?}: unsupported filter/colorspace"))?;
        let (native_w, native_h) = image_native_size(dict)
            .ok_or_else(|| format!("image {xref:?}: missing Width/Height"))?;
        // CMYK で /Decode が [1 0 1 0 1 0 1 0] のように反転指定されている場合を検出
        let decode_inverted = matches!(
            dict.get(b"Decode").ok().and_then(|o| o.as_array().ok()),
            Some(arr) if arr.len() >= 2 && obj_to_f64(&arr[0]) > obj_to_f64(&arr[1])
        );
        let raw_bytes = match kind {
            SourceKind::Dct => stream.content.clone(),
            SourceKind::DctFlateWrapped => {
                use std::io::Read;
                let mut inflated = Vec::new();
                flate2::read::ZlibDecoder::new(stream.content.as_slice())
                    .read_to_end(&mut inflated)
                    .map_err(|e| format!("image {xref:?} inflate (Flate+DCT): {e}"))?;
                inflated
            }
            _ => stream_bytes(stream).map_err(|e| format!("image {xref:?} decompress: {e}"))?,
        };
        // 元の /ColorSpace (ICCBased / CalRGB / CalGray を含む) とその成分数。
        // 再エンコード後も成分数が同じなら、色を変えないよう元の指定を保つ。
        let orig_cs = dict
            .get(b"ColorSpace")
            .ok()
            .and_then(|cs| colorspace_components(doc, cs).map(|n| (cs.clone(), n)));
        (
            kind,
            raw_bytes,
            native_w,
            native_h,
            decode_inverted,
            orig_cs,
        )
    };

    let (decoded, grayscale) = match kind {
        SourceKind::Dct | SourceKind::DctFlateWrapped => {
            let img = image::load_from_memory_with_format(&raw_bytes, image::ImageFormat::Jpeg)
                .map_err(|e| format!("jpeg decode {xref:?}: {e}"))?;
            let gray = matches!(img.color(), image::ColorType::L8 | image::ColorType::L16);
            (img, gray)
        }
        SourceKind::RawGray8 => {
            let expected = (native_w * native_h) as usize;
            if raw_bytes.len() < expected {
                return Err(format!(
                    "image {xref:?}: raw gray buffer too short ({} < {expected})",
                    raw_bytes.len()
                ));
            }
            let buf = GrayImage::from_raw(
                native_w as u32,
                native_h as u32,
                raw_bytes[..expected].to_vec(),
            )
            .ok_or_else(|| format!("image {xref:?}: GrayImage::from_raw failed"))?;
            (DynamicImage::ImageLuma8(buf), true)
        }
        SourceKind::RawRgb8 => {
            let expected = (native_w * native_h * 3) as usize;
            if raw_bytes.len() < expected {
                return Err(format!(
                    "image {xref:?}: raw rgb buffer too short ({} < {expected})",
                    raw_bytes.len()
                ));
            }
            let buf = RgbImage::from_raw(
                native_w as u32,
                native_h as u32,
                raw_bytes[..expected].to_vec(),
            )
            .ok_or_else(|| format!("image {xref:?}: RgbImage::from_raw failed"))?;
            (DynamicImage::ImageRgb8(buf), false)
        }
        SourceKind::RawCmyk8 => {
            let expected = (native_w * native_h * 4) as usize;
            if raw_bytes.len() < expected {
                return Err(format!(
                    "image {xref:?}: raw cmyk buffer too short ({} < {expected})",
                    raw_bytes.len()
                ));
            }
            let mut rgb = Vec::with_capacity((native_w * native_h * 3) as usize);
            for px in raw_bytes[..expected].as_chunks::<4>().0 {
                let (c, m, y, k) = if decode_inverted {
                    (255 - px[0], 255 - px[1], 255 - px[2], 255 - px[3])
                } else {
                    (px[0], px[1], px[2], px[3])
                };
                let kf = k as f64 / 255.0;
                let r = 255.0 * (1.0 - c as f64 / 255.0) * (1.0 - kf);
                let g = 255.0 * (1.0 - m as f64 / 255.0) * (1.0 - kf);
                let b = 255.0 * (1.0 - y as f64 / 255.0) * (1.0 - kf);
                rgb.push(r.round().clamp(0.0, 255.0) as u8);
                rgb.push(g.round().clamp(0.0, 255.0) as u8);
                rgb.push(b.round().clamp(0.0, 255.0) as u8);
            }
            let buf = RgbImage::from_raw(native_w as u32, native_h as u32, rgb)
                .ok_or_else(|| format!("image {xref:?}: RgbImage::from_raw (cmyk) failed"))?;
            (DynamicImage::ImageRgb8(buf), false)
        }
    };

    let resized = decoded.resize_exact(
        target_w.max(1),
        target_h.max(1),
        image::imageops::FilterType::Lanczos3,
    );

    let mut out_buf: Vec<u8> = Vec::new();
    let (w, h) = (resized.width(), resized.height());
    {
        let encoder = JpegEncoder::new_with_quality(&mut out_buf, quality);
        if grayscale {
            let luma = resized.to_luma8();
            encoder
                .write_image(luma.as_raw(), w, h, ColorType::L8.into())
                .map_err(|e| format!("jpeg encode {xref:?}: {e}"))?;
        } else {
            let rgb = resized.to_rgb8();
            encoder
                .write_image(rgb.as_raw(), w, h, ColorType::Rgb8.into())
                .map_err(|e| format!("jpeg encode {xref:?}: {e}"))?;
        }
    }

    let obj = doc
        .get_object_mut(xref)
        .map_err(|e| format!("get_mut image {xref:?}: {e}"))?;
    let stream = obj
        .as_stream_mut()
        .map_err(|e| format!("image {xref:?} as_stream_mut: {e}"))?;
    // set_plain_content() は Filter/DecodeParms を消し Length を再設定する
    // ため、必ず先に呼ぶ。後から Filter=DCTDecode 等を設定しないと、
    // JPEGバイト列なのに Filter 無し(=無圧縮の生データ)として解釈され、
    // ビューアで壊れた画像 (黒塗り/truncated 警告) になってしまう。
    stream.set_plain_content(out_buf);
    stream.dict.set("Width", Object::Integer(w as i64));
    stream.dict.set("Height", Object::Integer(h as i64));
    stream.dict.set("BitsPerComponent", Object::Integer(8));
    stream
        .dict
        .set("Filter", Object::Name(b"DCTDecode".to_vec()));
    stream.dict.remove(b"Decode");
    // ColorSpace は、元が Gray/RGB 系 (ICCBased・CalGray・CalRGB を含む) で、
    // 出力の成分数と一致する場合は元の指定をそのまま残す。Device* に書き換える
    // と ICC プロファイルが失われ、色味が変わる。CMYK から RGB に変換した場合や、
    // 成分数が食い違う (JPEG の実際の成分数と辞書が不一致) 場合だけ Device* にする。
    let out_components: u8 = if grayscale { 1 } else { 3 };
    let keep_cs = match (kind, orig_cs) {
        (SourceKind::RawCmyk8, _) => None,
        (_, Some((cs, n))) if n == out_components => Some(cs),
        _ => None,
    };
    match keep_cs {
        Some(cs) => stream.dict.set("ColorSpace", cs),
        None if grayscale => stream
            .dict
            .set("ColorSpace", Object::Name(b"DeviceGray".to_vec())),
        None => stream
            .dict
            .set("ColorSpace", Object::Name(b"DeviceRGB".to_vec())),
    }

    Ok(())
}

/// ストリーム本体を Flate 圧縮して書き戻す。lopdf::Stream::compress() は
/// 「圧縮した方が小さい場合のみ」圧縮して Filter を設定する挙動のため、
/// 逆に伸びる場合は Filter キーが最後まで付かないままになり、後続の
/// stream_bytes()/decompressed_content() 呼び出し経路によっては扱いが
/// 分かれてしまう。ここでは常に Filter=FlateDecode を設定して統一する。
pub(crate) fn set_flate_content(stream: &mut lopdf::Stream, bytes: Vec<u8>) {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    let compressed = match encoder.write_all(&bytes).and_then(|_| encoder.finish()) {
        Ok(c) => c,
        Err(_) => {
            // 圧縮に失敗したら無圧縮のまま (stream_bytes() が Filter 無しを
            // 正しく生データとして扱うので安全)。
            stream.set_plain_content(bytes);
            return;
        }
    };
    stream.set_plain_content(compressed);
    stream
        .dict
        .set("Filter", Object::Name(b"FlateDecode".to_vec()));
}

/// 文書内で他の画像のマスク (/SMask, /Mask のストリーム) として使われている
/// 画像オブジェクトの集合。マスクは透過の輪郭そのものなので、JPEG のような
/// 非可逆圧縮にかけてはならない (輪郭に滲み・リンギングが出る)。
pub(crate) fn collect_mask_ids(doc: &Document) -> HashSet<ObjectId> {
    let mut out = HashSet::new();
    for obj in doc.objects.values() {
        let Object::Stream(s) = obj else { continue };
        if !matches!(
            s.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()),
            Some(b"Image")
        ) {
            continue;
        }
        for key in [&b"SMask"[..], b"Mask"] {
            if let Ok(Object::Reference(id)) = s.dict.get(key) {
                out.insert(*id);
            }
        }
    }
    out
}

/// 8bit グレースケールのマスクを、ロスレス (Flate) のまま書き直す。
/// `target` を渡すとその寸法へ縮小する (拡大はしない)。透過の輪郭を
/// なまらせないよう、縮小は平均化系のフィルタで行い、JPEG には変換しない。
fn rewrite_mask_lossless(
    doc: &mut Document,
    id: ObjectId,
    target: Option<(u32, u32)>,
) -> Result<(), String> {
    use image::GrayImage;
    let (gray, w, h) = {
        let obj = doc
            .get_object(id)
            .map_err(|e| format!("get mask {id:?}: {e}"))?;
        let s = obj
            .as_stream()
            .map_err(|e| format!("mask {id:?} as_stream: {e}"))?;
        if s.dict.has(b"Matte") {
            return Err(format!("mask {id:?}: has /Matte, left as is"));
        }
        let kind = classify_source(doc, &s.dict)
            .ok_or_else(|| format!("mask {id:?}: unsupported filter/colorspace"))?;
        let (w, h) =
            image_native_size(&s.dict).ok_or_else(|| format!("mask {id:?}: missing size"))?;
        let (w, h) = (w as u32, h as u32);
        let bytes = match kind {
            SourceKind::RawGray8 => {
                let b = stream_bytes(s).map_err(|e| format!("mask {id:?} decompress: {e}"))?;
                let expected = w as usize * h as usize;
                if b.len() < expected {
                    return Err(format!("mask {id:?}: buffer too short"));
                }
                b[..expected].to_vec()
            }
            SourceKind::Dct | SourceKind::DctFlateWrapped => {
                let raw = if matches!(kind, SourceKind::Dct) {
                    s.content.clone()
                } else {
                    use std::io::Read;
                    let mut v = Vec::new();
                    flate2::read::ZlibDecoder::new(s.content.as_slice())
                        .read_to_end(&mut v)
                        .map_err(|e| format!("mask {id:?} inflate: {e}"))?;
                    v
                };
                let l = image::load_from_memory_with_format(&raw, image::ImageFormat::Jpeg)
                    .map_err(|e| format!("mask {id:?} jpeg decode: {e}"))?
                    .to_luma8();
                if l.width() != w || l.height() != h {
                    return Err(format!("mask {id:?}: JPEG size differs from dictionary"));
                }
                l.into_raw()
            }
            _ => return Err(format!("mask {id:?}: not 8bit gray")),
        };
        let g =
            GrayImage::from_raw(w, h, bytes).ok_or_else(|| format!("mask {id:?}: bad buffer"))?;
        (g, w, h)
    };
    let (out, ow, oh) = match target {
        Some((tw, th)) if tw < w || th < h => {
            let (tw, th) = (tw.clamp(1, w), th.clamp(1, h));
            let r = image::imageops::resize(&gray, tw, th, image::imageops::FilterType::Triangle);
            (r.into_raw(), tw, th)
        }
        _ => (gray.into_raw(), w, h),
    };
    let obj = doc
        .get_object_mut(id)
        .map_err(|e| format!("get_mut mask {id:?}: {e}"))?;
    let s = obj
        .as_stream_mut()
        .map_err(|e| format!("mask {id:?} as_stream_mut: {e}"))?;
    s.dict.set("Width", Object::Integer(ow as i64));
    s.dict.set("Height", Object::Integer(oh as i64));
    s.dict.set("BitsPerComponent", Object::Integer(8));
    s.dict
        .set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
    set_flate_content(s, out);
    Ok(())
}

/// 全ページの埋め込み画像を、実表示サイズから逆算した目標 DPI・JPEG 品質で
/// ダウンサンプル再圧縮する。対象は DCTDecode(JPEG) と、8bpc の
/// Gray/RGB/CMYK 生ビットマップ (FlateDecode/無フィルタ) のみ。
pub fn recompress_images(
    input: &str,
    output: &str,
    target_dpi: f32,
    jpeg_quality: u8,
    crop_to_visible: bool,
) -> Result<ImageRecompressStats, String> {
    // 公開 API は f32 のまま。内部の幾何計算は f64 で行う (単位換算での誤差を抑える)。
    let target_dpi = target_dpi as f64;
    let mut stats = ImageRecompressStats::default();
    if target_dpi <= 0.0 && !crop_to_visible {
        if input != output {
            std::fs::copy(input, output).map_err(|e| format!("copy: {e}"))?;
        }
        return Ok(stats);
    }

    let mut doc = Document::load(input).map_err(|e| format!("lopdf load: {e}"))?;

    // 0. (オプション) 実際に見えている範囲だけへの画像クロップ。
    //    表示サイズ(pt) 集計より前に行うことで、この後の DPI 判定が
    //    正しく縮小された表示サイズを基準にできるようにする。
    // 内容ストリームを解析できず、対象にできなかった画像 (クロップ側・縮小側の和集合)
    let mut unparsable_images: HashSet<ObjectId> = HashSet::new();
    if crop_to_visible {
        let crop_stats = crate::visible_crop::crop_to_visible_area(&mut doc, jpeg_quality);
        stats.images_cropped = crop_stats.images_cropped;
        stats.images_stubbed = crop_stats.images_stubbed;
        stats.xobjects_pruned = crop_stats.xobjects_pruned;
        unparsable_images.extend(crop_stats.unparsable_images);
    }
    stats.set_skipped(SkipReason::UnparsableContent, unparsable_images.len());

    if target_dpi <= 0.0 {
        doc.save(output).map_err(|e| format!("lopdf save: {e}"))?;
        return Ok(stats);
    }

    // 1. 表示サイズ集計
    let mut needed: HashMap<ObjectId, (f64, f64)> = HashMap::new();
    let mut unparsable: HashSet<ObjectId> = HashSet::new();
    for page_id in doc.page_iter() {
        let Some(resources) = resolve_resources(&doc, page_id) else {
            continue;
        };
        let Ok(page_dict) = doc.get_object(page_id).and_then(|o| o.as_dict().cloned()) else {
            continue;
        };
        let Ok(contents) = page_dict.get(b"Contents") else {
            continue;
        };
        let mut complete = true;
        let content_bytes = get_content_bytes(&doc, contents, &mut complete);
        if !complete {
            // 伸長できない内容ストリームがある。そこから描かれうる画像は、表示サイズを
            // 確定できない (空の内容として黙って飛ばさない)
            unparsable.extend(collect_resource_xobjects(&doc, &resources));
        }
        if content_bytes.is_empty() {
            continue;
        }
        let mut visiting = HashSet::new();
        walk_content(
            &doc,
            &content_bytes,
            &resources,
            Matrix::IDENTITY,
            0,
            &mut visiting,
            &mut needed,
            &mut unparsable,
        );
    }
    if !unparsable.is_empty() {
        // 内容を解析できなかったストリームから描かれうる画像は、表示サイズを確定できない。
        // 小さく見積もって縮小しすぎないよう、対象から外す
        needed.retain(|xref, _| !unparsable.contains(xref));
        unparsable_images.extend(
            unparsable
                .iter()
                .copied()
                .filter(|id| is_image_xobject(&doc, *id)),
        );
        stats.set_skipped(SkipReason::UnparsableContent, unparsable_images.len());
    }

    if needed.is_empty() {
        doc.save(output).map_err(|e| format!("lopdf save: {e}"))?;
        return Ok(stats);
    }

    // 2. 判定 + ダウンサンプル対象を確定
    let mask_ids = collect_mask_ids(&doc);
    // (xref, target_w, target_h)
    let mut targets: Vec<(ObjectId, u32, u32)> = Vec::new();
    for (xref, (disp_w_pt, disp_h_pt)) in &needed {
        stats.images_scanned += 1;
        if mask_ids.contains(xref) {
            continue; // マスクは下で別扱い (非可逆圧縮にしない)
        }
        let Ok(obj) = doc.get_object(*xref) else {
            continue;
        };
        let Ok(dict) = obj.as_stream().map(|s| &s.dict) else {
            continue;
        };
        let Some(kind) = classify_source(&doc, dict) else {
            stats.add_skipped(SkipReason::UnsupportedFormat);
            continue;
        };
        let Some((native_w, native_h)) = image_native_size(dict) else {
            continue;
        };
        if *disp_w_pt <= 0.0 || *disp_h_pt <= 0.0 {
            continue;
        }
        let needed_w = ((disp_w_pt / 72.0) * target_dpi).ceil().max(1.0) as i64;
        let needed_h = ((disp_h_pt / 72.0) * target_dpi).ceil().max(1.0) as i64;
        // 下限 8px を狙うが、ネイティブ解像度がそれより小さい場合は
        // native_w/h 自体を下限にする (visible_crop の 1x1 プレースホルダ等、
        // native が 8px 未満のケースで clamp(8, native) が min>max になり
        // panic するのを防ぐ)。
        let floor_w = 8i64.min(native_w.max(1));
        let floor_h = 8i64.min(native_h.max(1));
        let tw = needed_w.clamp(floor_w, native_w.max(1)) as u32;
        let th = needed_h.clamp(floor_h, native_h.max(1)) as u32;

        if kind.is_raw() {
            // Flate等の生ビットマップは元々ほぼ無圧縮なので、ダウンサンプルが
            // 不要でも常に JPEG へ変換する（それだけで大幅に縮小できるため）。
            targets.push((*xref, tw, th));
        } else {
            // DCTDecode (既に JPEG) は、ネイティブ解像度が必要解像度を
            // 15% 以上上回る場合のみ縮小対象とする
            // (僅かな差ではリスクに見合わないため据え置く)
            if native_w > (needed_w * 115 / 100) && native_h > (needed_h * 115 / 100) {
                targets.push((*xref, tw, th));
            }
        }
    }

    // マスク (/SMask) は本体とは独立に扱う。マスクは単位正方形に対して
    // 解像度に依存せず貼られるので、本体と同じ寸法にそろえる必要はなく、
    // 必要画素数は「そのマスクを使う画像の表示サイズ」から決める
    // (複数の画像が共有していれば最大値)。縮小するときも、生のグレー
    // マスクを JPEG にせず、ロスレス (Flate) のまま書き直す。
    let mut mask_needed: HashMap<ObjectId, (i64, i64)> = HashMap::new();
    for (xref, (disp_w_pt, disp_h_pt)) in &needed {
        let Ok(obj) = doc.get_object(*xref) else {
            continue;
        };
        let Some(Object::Reference(mid)) =
            obj.as_stream().ok().and_then(|s| s.dict.get(b"SMask").ok())
        else {
            continue;
        };
        let nw = ((disp_w_pt / 72.0) * target_dpi).ceil().max(1.0) as i64;
        let nh = ((disp_h_pt / 72.0) * target_dpi).ceil().max(1.0) as i64;
        let e = mask_needed.entry(*mid).or_insert((nw, nh));
        e.0 = e.0.max(nw);
        e.1 = e.1.max(nh);
    }
    let mut mask_targets: Vec<(ObjectId, Option<(u32, u32)>)> = Vec::new();
    for (mid, (nw, nh)) in &mask_needed {
        let Ok(obj) = doc.get_object(*mid) else {
            continue;
        };
        let Ok(dict) = obj.as_stream().map(|s| &s.dict) else {
            continue;
        };
        let Some((mw, mh)) = image_native_size(dict) else {
            continue;
        };
        let shrink = mw > nw * 115 / 100 && mh > nh * 115 / 100;
        let uncompressed = dict.get(b"Filter").is_err();
        if !shrink && !uncompressed {
            continue;
        }
        let target = shrink.then(|| {
            (
                (*nw).clamp(8.min(mw.max(1)), mw.max(1)) as u32,
                (*nh).clamp(8.min(mh.max(1)), mh.max(1)) as u32,
            )
        });
        mask_targets.push((*mid, target));
    }

    if targets.is_empty() && mask_targets.is_empty() {
        doc.save(output).map_err(|e| format!("lopdf save: {e}"))?;
        return Ok(stats);
    }

    // 3. 実際の再圧縮
    for (xref, tw, th) in &targets {
        match recompress_one(&mut doc, *xref, *tw, *th, jpeg_quality) {
            Ok(()) => stats.images_recompressed += 1,
            Err(e) => {
                eprintln!("[image_recompress] xref={xref:?}: {e} (skipped, kept original)");
            }
        }
    }
    for (mid, target) in &mask_targets {
        if let Err(e) = rewrite_mask_lossless(&mut doc, *mid, *target) {
            eprintln!("[image_recompress] smask xref={mid:?}: {e} (skipped, kept original)");
        }
    }

    doc.save(output).map_err(|e| format!("lopdf save: {e}"))?;
    Ok(stats)
}

/// `redact_outside_crop` (MuPDF の pixel 方式 redaction) 等が生成した
/// 「生ピクセル画像 (Flate/無フィルタの未圧縮ビットマップ)」だけを対象に、
/// ダウンサンプルはせずネイティブ解像度のまま JPEG へ再圧縮する軽量パス。
///
/// `recompress_images()` と違い、ページ上の表示サイズ集計 (content stream
/// 解析) を行わない — 文書内の全 Image XObject を直接スキャンし、生
/// ビットマップだけを対象にする。DCTDecode (既に JPEG) の画像には触れない。
pub fn recompress_raw_images_native(
    input: &str,
    output: &str,
    jpeg_quality: u8,
) -> Result<ImageRecompressStats, String> {
    let mut stats = ImageRecompressStats::default();
    let mut doc = Document::load(input).map_err(|e| format!("lopdf load: {e}"))?;

    let mut targets: Vec<(ObjectId, u32, u32)> = Vec::new();
    let mask_ids = collect_mask_ids(&doc);
    let mut mask_rewrites: Vec<ObjectId> = Vec::new();
    let object_ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for xref in object_ids {
        let Ok(obj) = doc.get_object(xref) else {
            continue;
        };
        let Ok(stream) = obj.as_stream() else {
            continue;
        };
        let dict = &stream.dict;
        let is_image = matches!(
            dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()),
            Some(b"Image")
        );
        if !is_image {
            continue;
        }
        let Some(kind) = classify_source(&doc, dict) else {
            continue;
        };
        if !kind.is_raw() {
            continue; // 既に JPEG (DCTDecode) の画像はそのまま
        }
        let Some((native_w, native_h)) = image_native_size(dict) else {
            continue;
        };
        stats.images_scanned += 1;
        if mask_ids.contains(&xref) {
            // マスクは JPEG にしない。無圧縮のものだけロスレスに圧縮し直す。
            if dict.get(b"Filter").is_err() {
                mask_rewrites.push(xref);
            }
            continue;
        }
        targets.push((xref, native_w.max(1) as u32, native_h.max(1) as u32));
    }

    if targets.is_empty() && mask_rewrites.is_empty() {
        if input != output {
            std::fs::copy(input, output).map_err(|e| format!("copy: {e}"))?;
        }
        return Ok(stats);
    }

    for (xref, tw, th) in &targets {
        match recompress_one(&mut doc, *xref, *tw, *th, jpeg_quality) {
            Ok(()) => stats.images_recompressed += 1,
            Err(e) => {
                eprintln!(
                    "[image_recompress] raw-native xref={xref:?}: {e} (skipped, kept original)"
                );
            }
        }
    }
    for mid in &mask_rewrites {
        if let Err(e) = rewrite_mask_lossless(&mut doc, *mid, None) {
            eprintln!("[image_recompress] raw-native smask xref={mid:?}: {e} (skipped)");
        }
    }

    doc.save(output).map_err(|e| format!("lopdf save: {e}"))?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Stream, dictionary};

    /// 100x100pt に表示される 400x400 の生 RGB 画像と、それに付く 400x400 の
    /// 無圧縮グレーマスクを持つ 1 ページの文書を保存する。
    /// `second` を true にすると、同じマスクを共有する 200x200pt 表示の
    /// 画像をもう 1 枚置く。
    fn write_doc(path: &std::path::Path, second: bool) -> (ObjectId, ObjectId) {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mask = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 400, "Height" => 400,
                "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
            },
            (0..400 * 400).map(|i| ((i / 400) % 256) as u8).collect(),
        ));
        let mk = |doc: &mut Document| {
            doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image", "Width" => 400, "Height" => 400,
                    "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
                    "SMask" => Object::Reference(mask),
                },
                (0..400 * 400 * 3).map(|i| (i % 251) as u8).collect(),
            ))
        };
        let im0 = mk(&mut doc);
        let im1 = mk(&mut doc);
        let mut content = String::from("q 100 0 0 100 10 10 cm /Im0 Do Q\n");
        let mut xo = dictionary! { "Im0" => im0 };
        if second {
            content.push_str("q 200 0 0 200 10 300 cm /Im1 Do Q\n");
            xo.set("Im1", Object::Reference(im1));
        }
        let cid = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
            "Contents" => cid,
            "Resources" => dictionary! { "XObject" => xo },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
            }),
        );
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", Object::Reference(cat));
        doc.save(path).unwrap();
        (im0, mask)
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("kozou_recompress_{}_{name}", std::process::id()))
    }

    fn dict_of(doc: &Document, id: ObjectId) -> Dictionary {
        doc.get_object(id)
            .unwrap()
            .as_stream()
            .unwrap()
            .dict
            .clone()
    }

    /// マスクは JPEG にならず、ロスレス (Flate) のまま表示サイズへ縮小される。
    #[test]
    fn smask_stays_lossless_and_is_sized_from_display() {
        let (i, o) = (tmp("a.pdf"), tmp("a_out.pdf"));
        let (_, mask) = write_doc(&i, false);
        recompress_images(i.to_str().unwrap(), o.to_str().unwrap(), 72.0, 80, false).unwrap();
        let doc = Document::load(&o).unwrap();
        let d = dict_of(&doc, mask);
        assert_eq!(d.get(b"Filter").unwrap().as_name().unwrap(), b"FlateDecode");
        assert_eq!(
            d.get(b"ColorSpace").unwrap().as_name().unwrap(),
            b"DeviceGray"
        );
        // 100pt を 72dpi で表示 → 100 画素
        assert_eq!(d.get(b"Width").unwrap().as_i64().unwrap(), 100);
        assert_eq!(d.get(b"Height").unwrap().as_i64().unwrap(), 100);
        let s = doc.get_object(mask).unwrap().as_stream().unwrap();
        assert_eq!(stream_bytes(s).unwrap().len(), 100 * 100);
        let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
    }

    /// 内容ストリームに解析できない箇所があるとき、decode は先を黙って捨て、手前の表示サイズだけで
    /// 縮小してしまっていた。ページでは 100pt で描かれる画像が、解析できない Form の中では
    /// 400pt で描かれる、という場合に、100 画素まで縮めてはいけない。
    #[test]
    fn unparsable_form_keeps_its_images_full_size() {
        let (i, o) = (tmp("d.pdf"), tmp("d_out.pdf"));
        let (im0, mask) = write_doc(&i, false);
        let mut doc = Document::load(&i).unwrap();
        let form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im0 } },
            },
            b"@@@ q 400 0 0 400 0 0 cm /Im0 Do Q".to_vec(),
        ));
        let page = *doc.get_pages().get(&1).unwrap();
        let cid = doc.get_page_contents(page)[0];
        if let Some(Object::Stream(s)) = doc.objects.get_mut(&cid) {
            s.set_plain_content(b"q 100 0 0 100 10 10 cm /Im0 Do Q\n/Fm Do\n".to_vec());
        }
        if let Ok(Object::Dictionary(p)) = doc.get_object_mut(page)
            && let Ok(Object::Dictionary(res)) = p.get_mut(b"Resources")
            && let Ok(Object::Dictionary(xo)) = res.get_mut(b"XObject")
        {
            xo.set("Fm", Object::Reference(form));
        }
        doc.save(&i).unwrap();
        // クロップも有効にしても、同じ画像を二重に数えない (クロップ側・縮小側の和集合)
        for crop in [false, true] {
            let stats = recompress_images(i.to_str().unwrap(), o.to_str().unwrap(), 72.0, 80, crop)
                .unwrap();
            assert_eq!(
                stats.skipped(SkipReason::UnparsableContent),
                1,
                "crop={crop}"
            );
            assert_eq!(
                stats.notice_reason().as_deref(),
                Some("1 image(s) left as is: content stream could not be parsed")
            );
            let doc = Document::load(&o).unwrap();
            for id in [im0, mask] {
                assert_eq!(
                    dict_of(&doc, id).get(b"Width").unwrap().as_i64().unwrap(),
                    400
                );
            }
        }
        let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
    }

    /// 対応していない画像形式は数えるが、通知はしない (設計上の対象外)。
    /// 対応形式が増えれば、この数が減るだけになる。
    #[test]
    fn unsupported_format_is_counted_but_not_notified() {
        let (i, o) = (tmp("g.pdf"), tmp("g_out.pdf"));
        let (im0, _) = write_doc(&i, false);
        let mut doc = Document::load(&i).unwrap();
        if let Some(Object::Stream(s)) = doc.objects.get_mut(&im0) {
            s.dict.set("Filter", "JBIG2Decode");
        }
        doc.save(&i).unwrap();
        let stats =
            recompress_images(i.to_str().unwrap(), o.to_str().unwrap(), 72.0, 80, false).unwrap();
        assert_eq!(stats.skipped(SkipReason::UnsupportedFormat), 1);
        assert_eq!(stats.skipped(SkipReason::UnparsableContent), 0);
        assert_eq!(stats.notice_reason(), None);
        assert!(SkipReason::UnparsableContent.notify() && !SkipReason::UnsupportedFormat.notify());
        let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
    }

    /// 伸長できない (Flate が壊れている・途中で切れている・未対応のフィルタ) Form の中の画像は、
    /// 空の内容として黙って飛ばさず、縮小しない。
    #[test]
    fn undecompressable_form_keeps_its_images_full_size() {
        for (kind, mut form) in broken_content_streams() {
            let (i, o) = (tmp("h.pdf"), tmp("h_out.pdf"));
            let (im0, mask) = write_doc(&i, false);
            let mut doc = Document::load(&i).unwrap();
            form.dict.set("Type", "XObject");
            form.dict.set("Subtype", "Form");
            form.dict
                .set("BBox", vec![0.into(), 0.into(), 600.into(), 800.into()]);
            form.dict.set(
                "Resources",
                dictionary! { "XObject" => dictionary! { "Im0" => im0 } },
            );
            let form = doc.add_object(form);
            let page = *doc.get_pages().get(&1).unwrap();
            let cid = doc.get_page_contents(page)[0];
            if let Some(Object::Stream(s)) = doc.objects.get_mut(&cid) {
                s.set_plain_content(b"q 100 0 0 100 10 10 cm /Im0 Do Q\n/Fm Do\n".to_vec());
            }
            if let Ok(Object::Dictionary(p)) = doc.get_object_mut(page)
                && let Ok(Object::Dictionary(res)) = p.get_mut(b"Resources")
                && let Ok(Object::Dictionary(xo)) = res.get_mut(b"XObject")
            {
                xo.set("Fm", Object::Reference(form));
            }
            doc.save(&i).unwrap();
            for crop in [false, true] {
                let stats =
                    recompress_images(i.to_str().unwrap(), o.to_str().unwrap(), 72.0, 80, crop)
                        .unwrap();
                assert_eq!(
                    stats.skipped(SkipReason::UnparsableContent),
                    1,
                    "{kind} crop={crop}"
                );
                let doc = Document::load(&o).unwrap();
                for id in [im0, mask] {
                    assert_eq!(
                        dict_of(&doc, id).get(b"Width").unwrap().as_i64().unwrap(),
                        400,
                        "{kind} crop={crop}"
                    );
                }
            }
            let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
        }
    }

    /// 伸長できないページの内容ストリームも同じ。空の内容として黙って飛ばさない。
    #[test]
    fn undecompressable_page_content_keeps_images_full_size() {
        for (kind, broken) in broken_content_streams() {
            let (i, o) = (tmp("i.pdf"), tmp("i_out.pdf"));
            let (im0, mask) = write_doc(&i, false);
            let mut doc = Document::load(&i).unwrap();
            let page = *doc.get_pages().get(&1).unwrap();
            let cid = doc.get_page_contents(page)[0];
            doc.objects.insert(cid, Object::Stream(broken));
            doc.save(&i).unwrap();
            let stats =
                recompress_images(i.to_str().unwrap(), o.to_str().unwrap(), 72.0, 80, false)
                    .unwrap();
            assert_eq!(stats.skipped(SkipReason::UnparsableContent), 1, "{kind}");
            let doc = Document::load(&o).unwrap();
            for id in [im0, mask] {
                assert_eq!(
                    dict_of(&doc, id).get(b"Width").unwrap().as_i64().unwrap(),
                    400,
                    "{kind}"
                );
            }
            let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
        }
    }

    #[test]
    fn flate_completeness_check() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;
        let data: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&data).unwrap();
        let z = enc.finish().unwrap();
        assert!(flate_is_complete(&z));
        assert!(flate_is_complete(b""));
        // adler32 が無い・合わないだけで、伸長はできる
        assert!(flate_is_complete(&z[..z.len() - 4]));
        let mut bad_sum = z.clone();
        *bad_sum.last_mut().unwrap() ^= 0xff;
        assert!(flate_is_complete(&bad_sum));
        // 途中で切れた・壊れた
        assert!(!flate_is_complete(&z[..z.len() / 2]));
        assert!(!flate_is_complete(b"this is not zlib data"));
        // 先頭のブロックの種類が不正 (BTYPE=3 は予約) なら、どの実装でも伸長できない。
        // (途中の数バイトを壊しただけでは、実装 (flate2 のバックエンド) によっては、たまたま
        // 有効な deflate として読めてしまい、チェックサムだけの破損と区別できない。)
        let mut bad_block = z.clone();
        bad_block[2] = 0xff;
        assert!(!flate_is_complete(&bad_block));
    }

    /// zlib のチェックサムだけが無い・合わない Flate は、内容を欠かさずに読める。
    /// (flate2 のバックエンドが zlib-rs のとき、lopdf だけでは途中までの内容を Ok で返してしまう。)
    #[test]
    fn content_stream_bytes_reads_flate_with_a_bad_checksum_completely() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;
        for reps in [1usize, 30, 200, 2000] {
            let src = b"q 0 0 5 5 re f Q ".repeat(reps);
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&src).unwrap();
            let z = enc.finish().unwrap();
            let mut flipped = z.clone();
            *flipped.last_mut().unwrap() ^= 0xff;
            let mut flipped_eol = flipped.clone();
            flipped_eol.extend_from_slice(b"\r\n");
            for (kind, content) in [
                ("valid", z.clone()),
                ("checksum flipped", flipped),
                ("checksum missing", z[..z.len() - 4].to_vec()),
                ("checksum cut", z[..z.len() - 1].to_vec()),
                ("checksum flipped and trailing EOL", flipped_eol),
            ] {
                let s =
                    lopdf::Stream::new(lopdf::dictionary! { "Filter" => "FlateDecode" }, content);
                assert_eq!(content_stream_bytes(&s).unwrap(), src, "{kind} reps={reps}");
                assert_eq!(
                    content_stream_bytes_with_limit(&s, 1 << 20).unwrap(),
                    src,
                    "{kind} reps={reps} (limit)"
                );
            }
        }
    }

    /// 末尾に NUL や改ページが付いただけの内容ストリームは、解析できないものとして
    /// 扱わず、通常どおり縮小する。
    #[test]
    fn trailing_nul_does_not_block_downsampling() {
        let (i, o) = (tmp("f.pdf"), tmp("f_out.pdf"));
        let (_, mask) = write_doc(&i, false);
        let mut doc = Document::load(&i).unwrap();
        let page = *doc.get_pages().get(&1).unwrap();
        let cid = doc.get_page_contents(page)[0];
        if let Some(Object::Stream(s)) = doc.objects.get_mut(&cid) {
            s.set_plain_content(b"q 100 0 0 100 10 10 cm /Im0 Do Q\n\0\x0c".to_vec());
        }
        doc.save(&i).unwrap();
        recompress_images(i.to_str().unwrap(), o.to_str().unwrap(), 72.0, 80, false).unwrap();
        let doc = Document::load(&o).unwrap();
        assert_eq!(
            dict_of(&doc, mask).get(b"Width").unwrap().as_i64().unwrap(),
            100
        );
        let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
    }

    /// 同じマスクを共有する画像が複数あれば、表示サイズが最大の画像に合わせる。
    #[test]
    fn shared_smask_uses_largest_display_size() {
        let (i, o) = (tmp("b.pdf"), tmp("b_out.pdf"));
        let (_, mask) = write_doc(&i, true);
        recompress_images(i.to_str().unwrap(), o.to_str().unwrap(), 72.0, 80, false).unwrap();
        let doc = Document::load(&o).unwrap();
        let d = dict_of(&doc, mask);
        assert_eq!(d.get(b"Width").unwrap().as_i64().unwrap(), 200);
        assert_eq!(d.get(b"Height").unwrap().as_i64().unwrap(), 200);
        let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
    }

    /// 生ビットマップだけを JPEG 化する軽量パスでも、マスクは JPEG にしない。
    #[test]
    fn raw_native_pass_does_not_jpeg_the_mask() {
        let (i, o) = (tmp("c.pdf"), tmp("c_out.pdf"));
        let (im0, mask) = write_doc(&i, false);
        recompress_raw_images_native(i.to_str().unwrap(), o.to_str().unwrap(), 80).unwrap();
        let doc = Document::load(&o).unwrap();
        let md = dict_of(&doc, mask);
        assert_eq!(
            md.get(b"Filter").unwrap().as_name().unwrap(),
            b"FlateDecode"
        );
        assert_eq!(md.get(b"Width").unwrap().as_i64().unwrap(), 400);
        let bd = dict_of(&doc, im0);
        assert_eq!(bd.get(b"Filter").unwrap().as_name().unwrap(), b"DCTDecode");
        let _ = (std::fs::remove_file(i), std::fs::remove_file(o));
    }

    /// CMYK JPEG や /Decode が反転した JPEG は、色が変わるため対象にしない。
    #[test]
    fn unsafe_dct_is_not_classified() {
        let doc = Document::with_version("1.5");
        let cmyk = dictionary! {
            "Filter" => "DCTDecode", "ColorSpace" => "DeviceCMYK", "BitsPerComponent" => 8,
        };
        assert!(classify_source(&doc, &cmyk).is_none());
        let inverted = dictionary! {
            "Filter" => "DCTDecode", "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
            "Decode" => vec![1.into(), 0.into(), 1.into(), 0.into(), 1.into(), 0.into()],
        };
        assert!(classify_source(&doc, &inverted).is_none());
        let ok = dictionary! {
            "Filter" => "DCTDecode", "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
        };
        assert!(matches!(classify_source(&doc, &ok), Some(SourceKind::Dct)));
    }

    /// 指定の /ColorSpace を持つ `w`x`h` の生ビットマップ画像を文書に追加する。
    fn add_raw_image(doc: &mut Document, cs: Object, comps: usize, (w, h): (i64, i64)) -> ObjectId {
        doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => w, "Height" => h,
                "ColorSpace" => cs, "BitsPerComponent" => 8,
            },
            (0..(w * h) as usize * comps)
                .map(|i| (i % 251) as u8)
                .collect(),
        ))
    }

    /// ICCBased の画像は、再エンコード後も ICC プロファイルの指定を保つ
    /// (DeviceRGB / DeviceGray に書き換えると色味が変わる)。
    #[test]
    fn icc_colorspace_is_kept_when_components_match() {
        let mut doc = Document::with_version("1.5");
        let profile_rgb = doc.add_object(Stream::new(
            dictionary! { "N" => 3, "Alternate" => "DeviceRGB" },
            vec![0u8; 16],
        ));
        let profile_gray = doc.add_object(Stream::new(
            dictionary! { "N" => 1, "Alternate" => "DeviceGray" },
            vec![0u8; 16],
        ));
        let cs_rgb = Object::Array(vec![
            Object::Name(b"ICCBased".to_vec()),
            Object::Reference(profile_rgb),
        ]);
        let cs_gray = Object::Array(vec![
            Object::Name(b"ICCBased".to_vec()),
            Object::Reference(profile_gray),
        ]);
        let rgb = add_raw_image(&mut doc, cs_rgb.clone(), 3, (64, 64));
        let gray = add_raw_image(&mut doc, cs_gray.clone(), 1, (64, 64));
        recompress_one(&mut doc, rgb, 32, 32, 80).unwrap();
        recompress_one(&mut doc, gray, 32, 32, 80).unwrap();
        let d = dict_of(&doc, rgb);
        assert_eq!(d.get(b"Filter").unwrap().as_name().unwrap(), b"DCTDecode");
        assert_eq!(d.get(b"ColorSpace").unwrap(), &cs_rgb);
        let d = dict_of(&doc, gray);
        assert_eq!(d.get(b"ColorSpace").unwrap(), &cs_gray);
    }

    /// CalRGB などの校正済み色空間も、成分数が同じなら保つ。
    #[test]
    fn calibrated_colorspace_is_kept() {
        let mut doc = Document::with_version("1.5");
        let cs = Object::Array(vec![
            Object::Name(b"CalRGB".to_vec()),
            Object::Dictionary(dictionary! {
                "WhitePoint" => vec![Object::Real(0.9505), Object::Real(1.0), Object::Real(1.089)],
            }),
        ]);
        let id = add_raw_image(&mut doc, cs.clone(), 3, (64, 64));
        recompress_one(&mut doc, id, 32, 32, 80).unwrap();
        assert_eq!(dict_of(&doc, id).get(b"ColorSpace").unwrap(), &cs);
    }

    /// CMYK を RGB に変換して出力する場合は、DeviceRGB にする
    /// (元の DeviceCMYK のままでは成分数が合わない)。
    #[test]
    fn cmyk_source_becomes_device_rgb() {
        let mut doc = Document::with_version("1.5");
        let id = add_raw_image(&mut doc, Object::Name(b"DeviceCMYK".to_vec()), 4, (64, 64));
        recompress_one(&mut doc, id, 32, 32, 80).unwrap();
        assert_eq!(
            dict_of(&doc, id)
                .get(b"ColorSpace")
                .unwrap()
                .as_name()
                .unwrap(),
            b"DeviceRGB"
        );
    }
}
