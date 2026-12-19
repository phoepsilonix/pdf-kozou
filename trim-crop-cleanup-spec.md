# トリミング後 CropBox 外リソース削除 仕様書

## 背景・問題

MuPDF の `trim`（CropBox 設定）は表示領域を変えるだけでコンテンツを削除しない。
トリミング後も CropBox 外の描画命令・画像・フォントがストリーム内に残るため、
ファイルサイズが元ファイルとほぼ変わらない。

gs の再構築と異なり、本機能は**レイアウトを維持したまま**不要なリソースを除去する。

---

## 削除対象の判定基準

**「CropBox と矩形が全く重ならない XObject の Do 命令」のみ削除する。**

- 一部でも CropBox と重なる XObject は**残す**（レイアウト破壊を防ぐ）
- テキスト BT〜ET ブロックは**削除しない**（座標追跡が複雑で誤削除リスクが高い）
- 図形パス命令（`re` / `l` / `c`）は**削除しない**（同上）
- 完全に CropBox 外の Do 命令を削除 → 未参照になった XObject を GC で除去

### 判定フロー

```
for each ページ:
  crop = CropBox 座標 (PDF 座標系, Y上向き)
  CTM = 単位行列で開始

  コンテンツストリームをトークン解析:
    q  → CTM スタックに push
    Q  → CTM スタックから pop
    cm → CTM を更新
    /Name Do:
      xobj_bbox = XObject の /BBox (PDF 座標系)
      xobj_rect = CTM × xobj_bbox をページ座標に変換
      if NOT intersects(crop, xobj_rect):
        この Do 命令を削除（前の /Name も削除）

  doc.compress() で未参照 XObject を GC 削除
```

---

## 座標変換の詳細

PDF のコンテンツストリームでは CTM（Current Transformation Matrix）が累積される。

```
ページ座標 = CTM × XObject内部座標
```

`q` / `Q` でスタック管理、`a b c d e f cm` で行列を左乗算：

```
新CTM = [a b c d e f] × 現在のCTM
```

XObject の `/BBox [x0 y0 x1 y1]` を 4隅の点に変換して CTM を適用し、
その外接矩形と CropBox の交差を判定する。

### 交差判定

```
intersects(crop, rect):
  rect.x1 > crop.x0 AND rect.x0 < crop.x1
  AND rect.y1 > crop.y0 AND rect.y0 < crop.y1
```

厳密に「完全に外側」のときのみ削除する（部分重なりは保持）。

---

## 実装

### Rust モジュール

`pdf-kozou-core/src/crop_cleanup.rs`（新規）

```rust
pub fn remove_out_of_crop_resources(
    input: &str,
    output: &str,
) -> Result<CleanupStats, String>

pub struct CleanupStats {
    pub pages_processed: usize,
    pub do_ops_removed: usize,   // 削除した Do 命令数
    pub objects_gc: usize,       // GC で削除したオブジェクト数
}
```

### trim.rs との統合

`trim()` 関数の `copy_metadata_after_write` の直前に呼び出す：

```rust
// トリミング後に CropBox 外リソースを削除
let cleanup = crop_cleanup::remove_out_of_crop_resources(&tmp_path, output)?;
```

---

## エラーケース

| ケース                            | 対応                                               |
| --------------------------------- | -------------------------------------------------- |
| `/BBox` がない XObject            | 保持する（安全側に倒す）                           |
| CTM が特異行列（スケール=0）      | 保持する                                           |
| ネスト XObject（XObject 内の Do） | 現フェーズでは対応しない（ページトップレベルのみ） |
| 複数コンテンツストリーム          | すべて結合して処理                                 |

## B. CropBox 外の除去 (`redact_outside_crop`)

圧縮 (`compress`) の最初の段階で実行する (`redact_outside_crop`、既定は有効)。
`crop_redact_lopdf.rs` が、内容ストリームを解釈して、CropBox + 余白に**完全に外れている**ものを削除する。

### 対象ページ

CropBox を持ち、MediaBox と一致しない (実質トリム済みの) ページだけ。CropBox が無いページ、
MediaBox と同じ大きさのページ、不正な CropBox のページは処理しない。

### 余白

CropBox の外側に残す幅 (上・下・左・右を個別に指定可、**既定は 20pt**)。外接矩形がこの範囲に触れるものは残す。
余白を 0 にすると、境目の文字や画像が欠ける可能性がある。

### 削除するもの (いずれも、外接矩形が CropBox + 余白の外にあるときだけ)

- **パスの描画** (構築 + 塗り/線)。クリップ (`W` / `W*`) を伴うパスは残す
- **インライン画像** (`BI`)。単位正方形が CTM で写る範囲で判定する
- **XObject の `Do`** (画像と Form)。CropBox + 余白の境界をまたぐ Form は、中へ入って同じ処理をする
  (ページ全体を 1 つの Form に入れる PDF のため)。中を処理した Form は複製して新しいオブジェクトにし、
  親のリソースをそちらへ向ける (元の Form は他のページと共有されうるので書き換えない)
- **テキストの表示** (`Tj` / `TJ`)。幅が分かるフォントだけ。削除した文字列の送り幅は `TJ` の位置調整で再現し、
  後続のテキストの位置がずれないようにする

削除で参照されなくなった XObject は、そのページのリソースから外す (リソース辞書はページごとの複製にするので、
他のページと共有している辞書は書き換えない)。オブジェクトの実体は、保存前の prune で落ちる。

### 残す・触らないもの

- 内容ストリームが読めない・不完全・厳密に解釈できないページ (下の「失敗したときの挙動」)
- 幅が分からないフォント (標準 14 フォントの `/Widths` 無し、Type3、縦書き、`Identity` 以外の CMap)、
  描画モードがクリップを含むテキスト (Tr 4〜7)
- 注釈
- 中へ入れない Form (自前の `/Resources` が無い、同じ名前で複数回呼ばれている、内容が読めない、
  入れ子が深い)。境界をまたぐ場合は丸ごと残す
- 境界をまたぐパス・テキスト・画像 (切り取らない)

### 失敗したときの挙動

**ページごと**に処理する。lopdf で安全に扱えないページは、**書き換えずにそのまま残し**、ほかのページは処理する
(残したページ数を警告に出す)。扱えないのは、次のページ。

| ケース                                                      | 理由                                           |
| ----------------------------------------------------------- | ---------------------------------------------- |
| 内容ストリームが読めない・途中で切れている・展開できない    | 欠けた内容から書き直すと、残りの描画が失われる |
| 内容ストリームを厳密に解釈できない (不正な記述がある)       | 解釈できない部分を落として書き直してしまう     |
| 想定外の形のインライン画像 (`ID` / `EI` が単独で現れるなど) | 画像の範囲を決められない                       |
| 書き直した内容を、元の意味のままエンコードできない          | 内容が変わってしまう                           |

これらの中でも、`BI` ... `EI` の通常のインライン画像は扱える (位置で判定する)。

処理できるページが 1 つも無かったとき (CropBox のあるページがすべて上のどれかに当たるとき) だけ Err を返し、呼び出し側が MuPDF 実装へフォールバックする。

### 暗号化された PDF

- パスワードなしで開ける PDF は処理する (暗号化の扱いは master の現行の挙動に従う)
- 開くのにパスワードが必要な PDF は処理できず、MuPDF 実装へフォールバックする

### Rust API

```rust
pub fn redact_outside_cropbox(
    input: &str,
    output: &str,
    margins: Option<RedactMargins>,   // None = 上下左右 20pt
) -> Result<RedactStats, String>

pub struct RedactStats {
    pub pages_total: usize,
    pub pages_redacted: usize,   // 実際に内容を書き換えたページ数
    pub pages_unsupported: usize, // 安全に扱えず、書き換えずに残したページ数
}
```

---

## 期待効果

Canva 等で作成した PDF をトリミングした場合：

- ページ全体の XObject が多数ある（写真・装飾ブロックごとに独立）
- 上半分だけを残したとき、下半分の写真・装飾 XObject が丸ごと削除される
- 削除された XObject に固有のフォント・画像も GC で連鎖削除される

**期待削減率：トリミング割合に比例（例：50% トリミング → 約 40〜50% 削減）**
