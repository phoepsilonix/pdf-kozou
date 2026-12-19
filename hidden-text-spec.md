# PDF小僧 — 隠しテキスト検出・無害化 仕様書

> ⚠ **試験的機能**  
> 全ての隠しテキスト手法を網羅できる保証はありません。  
> 特殊なプロパティ・要素・フォントに潜ませたテキストは検出・置換できない場合があります。  
> 本機能の使用による損害について開発者は責任を負いません。

> **実装について**
> 検出と無害化は、lopdf でページの内容ストリーム (と、`Do` で呼ばれる Form XObject の中) を
> 描画順に直接走査して行う (`hidden_scan_lopdf.rs` / `hidden_text_lopdf.rs`)。
> MuPDF には依存しない。実装上の制約と、暗号化・壊れたファイルの扱いは「9. 実装の仕様と制約」を参照。

---

## 1. 検出コマンド一覧

### 1-1. `detect_transparent` — 透明テキスト検出

塗りの不透明度 (ExtGState の `ca`) が閾値以下、または Rendering Mode が不可視（Tr=3/7）のテキストを検出する。

**入力パラメータ**

| パラメータ        | 型          | デフォルト | 説明                                                                               |
| ----------------- | ----------- | ---------- | ---------------------------------------------------------------------------------- |
| `path`            | string      | 必須       | 対象PDFファイルパス                                                                |
| `page`            | int         | 必須       | 0始まりのページ番号                                                                |
| `alpha_threshold` | int (0-255) | `0`        | この値以下の alpha を検出 (0 = 完全に透明なものだけ。25 なら alpha 10% 未満も検出) |

**CLIテスト例**

```bash
echo '{"cmd":"detect_transparent","path":"file.pdf","page":0}' | ./pdf-kozou-core json
echo '{"cmd":"detect_transparent","path":"file.pdf","page":0,"alpha_threshold":26}' | ./pdf-kozou-core json
```

**出力フィールド（hits 配列の各要素）**

| フィールド        | 型          | 説明                                                                                     |
| ----------------- | ----------- | ---------------------------------------------------------------------------------------- |
| `char`            | string      | Unicode文字                                                                              |
| `alpha`           | int (0-255) | fill alpha 値                                                                            |
| `color_rgb`       | [R,G,B]     | 文字色 (各 0-255)                                                                        |
| `flags`           | int         | 描画フラグ (塗り=16、線=32、Tr 4〜7 は +64。Tr=3 は 0)                                   |
| `reason`          | string      | 検出理由（後述）                                                                         |
| `origin`          | [x, y]      | 文字原点座標 pt                                                                          |
| `quad`            | [8 floats]  | 四隅座標 pt                                                                              |
| `size`            | float       | フォントサイズ pt                                                                        |
| `is_type3`        | bool        | Type3フォント（無害化困難な場合あり）                                                    |
| `xobj_xref`       | int         | 所属XObjectのxref番号（0=ページトップレベル）                                            |
| `xobj_tj_seq`     | int         | `xobj_xref` の内容ストリーム内での Tj / TJ の通し番号 (0 始まり。無害化で文字を特定する) |
| `internal_origin` | [x, y]      | 互換用。`origin` と同じ値。無害化は `xobj_xref` + `xobj_tj_seq` で文字を特定する         |

**reason 値**

| reason            | 条件                                                  |
| ----------------- | ----------------------------------------------------- |
| `invisible_mode`  | Tr=3 (完全不可視。`alpha` は 0 として報告する)        |
| `clip_only_mode`  | Tr=7 (クリップのみ。`alpha` は 0 として報告する)      |
| `transparent`     | ExtGState の塗り alpha (`ca`) が閾値以下              |
| `whitespace_only` | U+00A0, U+3000 等の空白系コードポイント（U+0020以外） |

---

### 1-2. `detect_low_contrast` — 低コントラストテキスト検出

WCAG コントラスト比が閾値以下のテキストを検出する（文字色と背景色がほぼ同色）。

背景色は、**その文字より前に描かれた不透明な矩形の塗りの色**とする（無ければ白）。
画像・曲線・半透明の塗りの上にある文字は、背景が分からないので検出しない。

**入力パラメータ**

| パラメータ           | 型               | デフォルト | 説明                             |
| -------------------- | ---------------- | ---------- | -------------------------------- |
| `path`               | string           | 必須       | 対象PDFファイルパス              |
| `page`               | int              | 必須       | 0始まりのページ番号              |
| `contrast_threshold` | float (1.0-21.0) | `1.5`      | この値以下のコントラスト比を検出 |

**CLIテスト例**

```bash
echo '{"cmd":"detect_low_contrast","path":"file.pdf","page":0}' | ./pdf-kozou-core json
echo '{"cmd":"detect_low_contrast","path":"file.pdf","page":0,"contrast_threshold":2.0}' | ./pdf-kozou-core json
```

**出力フィールド（hits の各要素）**

| フィールド        | 型         | 説明                                                                                     |
| ----------------- | ---------- | ---------------------------------------------------------------------------------------- |
| `char`            | string     | Unicode文字                                                                              |
| `color_rgb`       | [R,G,B]    | 文字色                                                                                   |
| `bg_color_rgb`    | [R,G,B]    | 背景色                                                                                   |
| `contrast`        | float      | WCAGコントラスト比 (1.0=同色, 21.0=白黒)                                                 |
| `reason`          | string     | 検出理由                                                                                 |
| `origin`          | [x, y]     | 文字原点座標 pt                                                                          |
| `quad`            | [8 floats] | 四隅座標 pt                                                                              |
| `size`            | float      | フォントサイズ pt                                                                        |
| `is_type3`        | bool       | Type3フォント（無害化困難な場合あり）                                                    |
| `xobj_xref`       | int        | 所属XObjectのxref番号（0=ページトップレベル）                                            |
| `xobj_tj_seq`     | int        | `xobj_xref` の内容ストリーム内での Tj / TJ の通し番号 (0 始まり。無害化で文字を特定する) |
| `internal_origin` | [x, y]     | 互換用。`origin` と同じ値。無害化は `xobj_xref` + `xobj_tj_seq` で文字を特定する         |

**reason 値**

| reason            | 条件                     |
| ----------------- | ------------------------ |
| `low_contrast`    | コントラスト比が閾値以下 |
| `whitespace_only` | 空白系コードポイント     |

---

### 1-3. `detect_tiny` — 極小フォント検出

フォントサイズが閾値以下のテキストを検出する。

**入力パラメータ**

| パラメータ       | 型         | デフォルト | 説明                             |
| ---------------- | ---------- | ---------- | -------------------------------- |
| `path`           | string     | 必須       | 対象PDFファイルパス              |
| `page`           | int        | 必須       | 0始まりのページ番号              |
| `size_threshold` | float (pt) | `2.0`      | この値以下のフォントサイズを検出 |

**CLIテスト例**

```bash
echo '{"cmd":"detect_tiny","path":"file.pdf","page":0}' | ./pdf-kozou-core json
echo '{"cmd":"detect_tiny","path":"file.pdf","page":0,"size_threshold":1.0}' | ./pdf-kozou-core json
```

**出力フィールド（hits の各要素）**

| フィールド        | 型         | 説明                                                                                     |
| ----------------- | ---------- | ---------------------------------------------------------------------------------------- |
| `char`            | string     | Unicode文字                                                                              |
| `size`            | float      | フォントサイズ pt                                                                        |
| `color_rgb`       | [R,G,B]    | 文字色                                                                                   |
| `reason`          | string     | 検出理由                                                                                 |
| `origin`          | [x, y]     | 文字原点座標 pt                                                                          |
| `quad`            | [8 floats] | 四隅座標 pt                                                                              |
| `is_type3`        | bool       | Type3フォント（無害化困難な場合あり）                                                    |
| `xobj_xref`       | int        | 所属XObjectのxref番号（0=ページトップレベル）                                            |
| `xobj_tj_seq`     | int        | `xobj_xref` の内容ストリーム内での Tj / TJ の通し番号 (0 始まり。無害化で文字を特定する) |
| `internal_origin` | [x, y]     | 互換用。`origin` と同じ値。無害化は `xobj_xref` + `xobj_tj_seq` で文字を特定する         |

**reason 値**

| reason            | 条件                     |
| ----------------- | ------------------------ |
| `tiny_font`       | フォントサイズが閾値以下 |
| `whitespace_only` | 空白系コードポイント     |

---

### 1-4. `detect_buried` — オブジェクト裏隠蔽テキスト検出

テキスト描画後に不透明な図形や画像で覆われているテキストを検出する（描画順による隠蔽）。

**入力パラメータ**

| パラメータ    | 型              | デフォルト | 説明                                         |
| ------------- | --------------- | ---------- | -------------------------------------------- |
| `path`        | string          | 必須       | 対象PDFファイルパス                          |
| `page`        | int             | 必須       | 0始まりのページ番号                          |
| `cover_ratio` | float (0.0-1.0) | `0.8`      | 文字bboxの何割以上が覆われていれば検出するか |

**CLIテスト例**

```bash
echo '{"cmd":"detect_buried","path":"file.pdf","page":0}' | ./pdf-kozou-core json
echo '{"cmd":"detect_buried","path":"file.pdf","page":0,"cover_ratio":0.5}' | ./pdf-kozou-core json
```

**出力フィールド（hits の各要素）**

| フィールド        | 型         | 説明                                                                                     |
| ----------------- | ---------- | ---------------------------------------------------------------------------------------- |
| `char`            | string     | Unicode文字                                                                              |
| `color_rgb`       | [R,G,B]    | 文字色                                                                                   |
| `size`            | float      | フォントサイズ pt                                                                        |
| `reason`          | string     | 検出理由                                                                                 |
| `origin`          | [x, y]     | 文字原点座標 pt                                                                          |
| `quad`            | [8 floats] | 四隅座標 pt                                                                              |
| `is_type3`        | bool       | Type3フォント（無害化困難な場合あり）                                                    |
| `xobj_xref`       | int        | 所属XObjectのxref番号（0=ページトップレベル）                                            |
| `xobj_tj_seq`     | int        | `xobj_xref` の内容ストリーム内での Tj / TJ の通し番号 (0 始まり。無害化で文字を特定する) |
| `internal_origin` | [x, y]     | 互換用。`origin` と同じ値。無害化は `xobj_xref` + `xobj_tj_seq` で文字を特定する         |

**reason 値**

| reason            | 条件                                     |
| ----------------- | ---------------------------------------- |
| `buried`          | 後から描画された図形・画像に覆われている |
| `whitespace_only` | 空白系コードポイント                     |

**検出アルゴリズム**

1. 内容ストリーム (ページと、`Do` で呼ばれる Form XObject の中) を描画順にたどり、
   文字ごとの外接矩形 (フォントの幅と Ascent/Descent から) と、
   塗り・画像の外接矩形 (覆い) を記録する
2. ある文字より**後に描かれた「不透明な覆い」**が文字の外接矩形を `cover_ratio` 以上覆っていれば `buried` と判定する

覆いと認めるのは、次をすべて満たすもの。

- 単一の軸平行な矩形の塗り (`re`、または閉じた矩形の `m l l l h`)、または SMask / Mask の無い画像
- 塗りの不透明度 (`ca`) が 1、ブレンドモードが Normal、ソフトマスクが無く、パターンでない
- クリップが軸平行な矩形だけ。角丸の矩形のような曲線を含む凸な 1 つのパスのクリップは、
  クリップの内側に確実に収まる部分 (四隅を除いた 2 つの帯) と塗りの共通部分だけを覆いと認める
- 不透明度を指定した透明グループの中でない

曲線を含むパス、線 (`S`)、シェーディング、半透明のものは覆いと認めない (残す側に倒す)。
後から描かれた**文字**による覆いも数えない (同じ文字を重ねて太く見せる表現を壊さないため)。
検出する文字は、描画モードが塗り/線 (Tr 0〜2) で、不透明度が半分以上のものだけ。
Tr=3 の文字は、OCR のテキスト層として残すべきものなので対象にしない。

---

### 1-5. `detect_control_chars` — 特殊制御文字検出

AIへの悪意ある注入や表示偽装に使われる特殊なUnicode制御文字を検出する。

**入力パラメータ**

| パラメータ | 型     | デフォルト | 説明                |
| ---------- | ------ | ---------- | ------------------- |
| `path`     | string | 必須       | 対象PDFファイルパス |
| `page`     | int    | 必須       | 0始まりのページ番号 |

**CLIテスト例**

```bash
echo '{"cmd":"detect_control_chars","path":"file.pdf","page":0}' | ./pdf-kozou-core json
```

**出力フィールド（hits の各要素）**

| フィールド  | 型         | 説明                                 |
| ----------- | ---------- | ------------------------------------ |
| `char`      | string     | コードポイント表記（例: `"U+200B"`） |
| `codepoint` | int        | コードポイント十進数                 |
| `category`  | string     | 分類（後述）                         |
| `reason`    | string     | `"control_char"` 固定                |
| `origin`    | [x, y]     | 文字原点座標 pt                      |
| `quad`      | [8 floats] | 四隅座標 pt                          |
| `size`      | float      | フォントサイズ pt                    |

**検出対象コードポイントと category**

| category         | コードポイント   | 名称                                  |
| ---------------- | ---------------- | ------------------------------------- |
| `zero_width`     | U+200B〜U+200F   | ゼロ幅スペース・LRM・RLM 等           |
| `bidi_control`   | U+202A〜U+202E   | 双方向制御文字（LRE/RLE/LRO/RLO/PDF） |
| `line_separator` | U+2028, U+2029   | 行区切り・段落区切り                  |
| `bom_zwnbsp`     | U+FEFF           | BOM / ゼロ幅ノーブレークスペース      |
| `tag_char`       | U+E0000〜U+E007F | Unicode タグ文字                      |

**除外コードポイント**（正常用途が多いため検出しない）

- U+000A (LF 改行)
- U+000D (CR 復帰)
- U+0009 (TAB タブ)

---

## 2. 無害化コマンド

### `sanitize_hidden` — 隠しテキストの無害化

> ⚠ **試験的機能** — 本機能の使用による損害について開発者は責任を負いません。

検出した隠しテキストの文字を、内容ストリームの `Tj` / `TJ` の文字列から**取り除く**。
取り除いた文字の送り幅は `TJ` の位置調整で同じだけ進めるので、**後続の文字の位置は変わらない**。
フォント・他の文字・他の演算子は変更しない。

**入力パラメータ**

| パラメータ  | 型       | デフォルト | 説明                                                   |
| ----------- | -------- | ---------- | ------------------------------------------------------ |
| `input`     | string   | 必須       | 入力PDFファイルパス                                    |
| `output`    | string   | 必須       | 出力PDFファイルパス (対象が見つからなくても出力は作る) |
| `targets`   | [object] | 必須       | 無害化する文字。検出結果の `hits` から作る (下表)      |
| `tolerance` | float    | `1.0`      | 座標照合の許容距離 pt                                  |

`targets` の各要素 (検出結果の同名のフィールドをそのまま渡す):

| フィールド                  | 説明                                                                                                                    |
| --------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `page`                      | 0始まりのページ番号 (-1 = 全ページを走査)                                                                               |
| `xobj_xref` / `xobj_tj_seq` | 文字を含むストリームと、その中の Tj/TJ の通し番号。**確定していれば (≥ 0)、この 2 つが一致する Tj/TJ だけが対象になる** |
| `ox` / `oy`                 | 文字の原点 (デバイス座標。検出結果の `origin`)                                                                          |
| `codepoint` / `size`        | 文字のコードポイントとサイズ。文字の取り違えを防ぐ照合に使う (-1 / 0 = 不明)                                            |
| `x` / `y` / `internal_*`    | 互換用。照合には使わない                                                                                                |

`xobj_tj_seq` が不明 (-1) の対象は、ページ内の位置・文字・サイズだけで照合する。
検出と無害化は**同じ実装で揃える**こと (通し番号は走査のたびに同じ順序で数えられる)。

**CLIテスト例（detect → sanitize の一連フロー）**

```bash
# Step1: 検出
RESULT=$(echo '{"cmd":"detect_transparent","path":"file.pdf","page":0}' | ./pdf-kozou-core json)

# Step2: targets を抽出して sanitize
echo "$RESULT" | python3 -c "
import json, sys
d = json.load(sys.stdin)
targets = [{
    'page': d['page'],
    'ox': h['origin'][0], 'oy': h['origin'][1],
    'xobj_xref': h['xobj_xref'], 'xobj_tj_seq': h['xobj_tj_seq'],
    'codepoint': ord(h['char'][0]), 'size': h['size'],
} for h in d['hits']]
print(json.dumps({'cmd': 'sanitize_hidden', 'input': 'file.pdf',
                  'output': 'file_sanitized.pdf', 'targets': targets}))
" | ./pdf-kozou-core json

# Step3: 再検出（0件確認）
echo '{"cmd":"detect_transparent","path":"file_sanitized.pdf","page":0}' | ./pdf-kozou-core json
```

**出力フィールド**

| フィールド | 型     | 説明                                                             |
| ---------- | ------ | ---------------------------------------------------------------- |
| `ok`       | bool   | 成功フラグ                                                       |
| `replaced` | int    | 取り除いた文字数 (0 のときは対象が見つからなかった)              |
| `warning`  | string | 試験的機能の免責文。見つからなかった対象があれば、その件数も付く |

**幅の補正**

取り除く文字の幅は、フォントの幅情報から求める。

- 単純フォント: `/Widths`。`/Widths` の無い標準 14 フォント (Helvetica / Times / Courier / Symbol /
  ZapfDingbats と、Arial・TimesNewRoman・CourierNew などの別名) は、組み込みの AFM の幅表 (`std14_widths.rs`)
- CIDフォント (Type0): **`Identity-H` (2 バイト 1 文字) のみ**。`/DescendantFonts` の `/W` と `/DW` から幅を求める
- Type3: `/Widths` に `FontMatrix` の x 倍率を掛けて、1/1000 テキスト空間に直す

幅が分からない文字 (上記以外で `/Widths` が無いフォント、縦書き、`Identity-H` 以外の CMap) は、
検出・無害化の対象にしない。

---

## 3. 再検出されない理由

無害化した文字は内容ストリームから無くなるので、再検出されない。

通常の空白 (U+0020) は、隠された情報を運ばないので、どの検出にも含めない。
以前の版で無害化した PDF (文字を Helvetica の U+0020 に置き換えたもの) も、U+0020 は検出しないので、
再検出されない。

---

## 4. reason 値の完全一覧

| reason            | 検出関数      | 意味                     | 無害化対象                    |
| ----------------- | ------------- | ------------------------ | ----------------------------- |
| `invisible_mode`  | transparent   | Tr=3（完全不可視）       | ◎                             |
| `clip_only_mode`  | transparent   | Tr=7（クリップのみ）     | ◎                             |
| `transparent`     | transparent   | ExtGState fill alpha=0   | ◎                             |
| `low_contrast`    | low_contrast  | 背景色とほぼ同色         | ◎                             |
| `tiny_font`       | tiny          | 極小フォント             | ◎                             |
| `buried`          | buried        | オブジェクト裏に隠蔽     | △（デザイン意図の可能性あり） |
| `control_char`    | control_chars | 特殊Unicode制御文字      | ◎                             |
| `whitespace_only` | 全検出関数    | 空白系文字（無害化推奨） | △（要確認）                   |

---

## 5. whitespace_only の扱い

`whitespace_only` は以下のコードポイントに対して付与される（U+0020は除く）：

| コードポイント | 名称                 |
| -------------- | -------------------- |
| U+00A0         | ノーブレークスペース |
| U+3000         | 全角スペース         |
| U+2000〜U+200A | 各種幅スペース       |
| U+0009         | タブ                 |
| U+000D         | CR                   |

`whitespace_only` の文字は **hits に含まれるが**、GUI 上では無害化の自動選択対象外となる。  
ユーザーが明示的に選択した場合のみ無害化できる。

---

## 6. 検出されない可能性がある隠しテキスト手法

以下の手法は現時点で検出対象外または検出精度が低い可能性がある：

- ~~PDF の XObject（フォームや画像オブジェクト）内に埋め込まれたテキスト~~ → **対応済み**（`xobj_xref` + `xobj_tj_seq` により検出・無害化可能。入れ子の Form も走査する）
- Optional Content（PDF レイヤー）で非表示にされたテキスト
- **Type3フォントを使った隠しテキスト**：検出は可能だが、グリフを独自の描画命令で定義するため、無害化できない場合や、意図しない見た目の変化が出る場合がある（`is_type3: true` で識別可能）。GUIの「Type3フォントはそのまま残す」チェックボックスで除外推奨。Type3 のテキストブロックごと削除する別の機能 (`sanitize_type3`) もある。
- JavaScript や AcroForm フィールドに格納されたテキスト
- メタデータ（XMP, DocInfo）に埋め込まれたテキスト
- 特殊な CMap エンコーディングで意図的に誤マップされたテキスト。文字の Unicode は ToUnicode と単純フォントの Encoding だけから求めるので、これらが無い CID フォントの文字は U+FFFD になる
- 幅が分からないフォント（`/Widths` の無い非標準14フォント、縦書き、`Identity-H` 以外の CMap のCIDフォント）の文字
- ページコンテンツ外の構造（PDF ツリー、注釈、添付ファイル等）

---

## 7. テスト用サンプルPDF

| ファイル名                   | 内容                                           | 検出コマンド           |
| ---------------------------- | ---------------------------------------------- | ---------------------- |
| `test_transparent2.pdf`      | alpha=0 / alpha=5% の透明テキスト              | `detect_transparent`   |
| `test_tr3.pdf`               | Tr=3（invisible_mode）/ Tr=7（clip_only_mode） | `detect_transparent`   |
| `test_color.pdf`             | 白地白字・黒地黒字・赤地赤字・近似青           | `detect_low_contrast`  |
| `test_tiny.pdf`              | 2pt以下の極小フォント                          | `detect_tiny`          |
| `test_buried.pdf`            | 白・灰色矩形で覆われた水平テキスト             | `detect_buried`        |
| `test_buried_v.pdf`          | 下半分・ほぼ全体を覆った縦横混合               | `detect_buried`        |
| `test_control_malicious.pdf` | ZWSP(U+200B)・LRM(U+200E)・RLO(U+202E)         | `detect_control_chars` |

---

## 8. Tauri コマンド（フロントエンド）

```typescript
import {
  detectTransparentText, // (path, page, alphaThreshold?, options?) => DetectTransparentResponse
  detectLowContrastText, // (path, page, contrastThreshold?, options?) => DetectLowContrastResponse
  detectTinyText, // (path, page, sizeThreshold?, options?) => DetectTinyResponse
  detectBuriedText, // (path, page, coverRatio?, options?) => DetectBuriedResponse
  detectControlChars, // (path, page, options?) => DetectControlCharsResponse
  sanitizeHiddenText, // (req: SanitizeRequest) => SanitizeResponse
} from "../lib/tauri";

// 使用例
const detected = await detectTransparentText("file.pdf", 0, 13); // alpha 5% 以下も対象
const targets = detected.hits
  .filter((h) => h.reason !== "whitespace_only")
  .filter((h) => !h.is_type3) // Type3は無害化困難なので除外推奨
  .map((h) => ({
    page: 0,
    x: h.origin[0],
    y: h.origin[1],
    ox: h.origin[0],
    oy: h.origin[1],
    xobj_xref: h.xobj_xref, // 文字を含むストリーム
    xobj_tj_seq: h.xobj_tj_seq, // そのストリーム内の Tj/TJ の通し番号
    codepoint: h.char.codePointAt(0) ?? -1,
    size: h.size,
  }));

const result = await sanitizeHiddenText({
  input: "file.pdf",
  output: "file_sanitized.pdf",
  targets,
  tolerance: 1.0,
});
```

---

## 9. 実装の仕様と制約

検出 5 種 (`detect_transparent` / `detect_low_contrast` / `detect_tiny` / `detect_buried` /
`detect_control_chars`) と `sanitize_hidden_text` は、lopdf による実装 (`hidden_scan_lopdf.rs`、
走査は `hidden_text_lopdf.rs`) で、MuPDF には依存しない。

| 項目           | 仕様                                                                                               |
| -------------- | -------------------------------------------------------------------------------------------------- |
| 文字の特定     | `xobj_xref` + `xobj_tj_seq` (必ず確定) + 文字コード + 座標。座標が近いだけの別の文字を巻き込まない |
| 無害化         | 文字を取り除き、送り幅を TJ の位置調整で保つ (後続の文字の位置は変わらない)                        |
| 低コントラスト | 文字より前に描かれた不透明な矩形の塗りの色を背景とする (無ければ白)                                |
| 文字の Unicode | ToUnicode と単純フォントの Encoding のみ。分からない文字は U+FFFD                                  |
| 座標           | デバイス座標 (CropBox の左上が原点、y 下向き、`/Rotate` 適用後)                                    |

- `xobj_tj_seq` は、`xobj_xref` が指すストリーム (0 = ページの内容) の中での、Tj / TJ / ' / " の通し番号。
  検出と無害化は同じ実装で揃える。
- 検出する文字は、フォントの幅が分かるものだけ。`/Widths` の無い非埋め込みの標準 14 フォントは、組み込みの AFM の幅表
  (`std14_widths.rs`) で位置を求める。`/Encoding` が無いときは、Type1 は StandardEncoding、TrueType は
  WinAnsiEncoding として扱い、`/Differences` も反映する。Symbol / ZapfDingbats の文字は Unicode にしない (U+FFFD)。
- 低コントラストの背景は、画像・曲線・半透明の塗りの上では分からないため、検出しない。
- 通常の空白 (U+0020) は、どの検出にも含めない。

### 暗号化された PDF

- **パスワードなしで開ける** PDF (ユーザーパスワードが空で、印刷・編集などの権限だけを制限したもの) は、
  通常どおり処理する。ただし**出力では暗号化と権限の制限が外れる**。処理の開始時に GUI のトーストと
  標準エラー出力 (`[decrypt] ...`) で通知する。
- **開くのにパスワードが必要な** PDF は処理できない (エラー)。

### 壊れたファイル

lopdf は、`/Length` が実際と合わないストリームやパースできないオブジェクトを、エラーにせず落とすことがある。
そのまま保存すると内容が欠けるので、元のバイト列と突き合わせて落ちたものを見つけたら、処理せずエラーにする
(`safe_load.rs`)。MuPDF による回復読み込みは行わない。

### 覆い (buried) の判定

- 「後から描かれた不透明な覆い」は、塗りが軸平行な矩形 (または画像) で、クリップが矩形、または
  曲線を含む凸な 1 つのパス (角丸の矩形など) のときに認める。角丸のクリップの下では、四隅を除いた
  上下いっぱい・左右いっぱいの 2 つの帯と塗りの共通部分だけが覆いになる (四隅の丸みの部分にある文字は覆われない)。
- 解析できないページ (インライン画像・読めない内容ストリーム・深すぎる入れ子など) は、書き換えない。
- Form XObject は、呼び出しごとに判定して集計し、「全ての呼び出しで埋もれている」文字だけを取り除く。
  Form を指す参照が文書内に 1 つだけでないとき (注釈・パターンなど、走査していない所から呼ばれている可能性がある)
  は、Form の中の文字は取り除かない。
