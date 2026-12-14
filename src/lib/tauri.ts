// src/lib/tauri.ts
// Tauri バックエンドコマンドの TypeScript ラッパー

import { invoke } from "@tauri-apps/api/core";
import { BUSY_DELAY_CONVERT_MS, BUSY_DELAY_LOAD_MS, withBusy } from "../store/useBusyStore";
import { invokeDialog } from "./fileDialogGuard";

// ── パスユーティリティ ────────────────────────────────────────────────────────

/**
 * OS非依存のパス結合。
 * Windows の \ と / の混在を避けるため、ディレクトリセパレータを
 * 既存の dir の区切り文字に合わせる。
 * Rust 側の Path::new() でも正規化されるが TS 側でも統一しておく。
 */
export function joinPath(dir: string, ...parts: string[]): string {
  // dir の区切り文字を検出: \ が含まれていれば Windows スタイル
  const sep = dir.includes("\\") ? "\\" : "/";
  const base = dir.replace(/[\\/]+$/, ""); // 末尾の区切り文字を除去
  return [base, ...parts].join(sep);
}

// ── 共通型 ────────────────────────────────────────────────────────────────────

export interface PageBounds {
  x: number; // ポイント (1pt = 1/72 inch)
  y: number;
  w: number;
  h: number;
  rotate: number; // PDF Rotate値 (0/90/180/270)。w,h はRotate考慮済み
}

export interface PdfMetadata {
  title?: string;
  author?: string;
  subject?: string;
  keywords?: string;
  creator?: string;
  producer?: string;
  creation_date?: string;
  mod_date?: string;
}

export interface PdfInfo {
  page_count: number;
  pdf_version: string;
  encrypted: boolean;
  linearized: boolean;
  pages: PageBounds[];
  metadata: PdfMetadata;
  file_size?: number;
}

// ── stext (構造化テキスト) 型 ──────────────────────────────────────────────────

export interface BBox {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

export interface STextChar {
  c: string;
  quad: [number, number, number, number, number, number, number, number]; // ul,ur,ll,lr
  size: number;
  origin: [number, number];
}

export interface STextLine {
  bbox: BBox;
  wmode: number; // 0=横, 1=縦
  chars: STextChar[];
}

export interface STextBlock {
  type: "text" | "image";
  bbox: BBox;
  lines: STextLine[];
}

export interface PageTextResponse {
  ok: boolean;
  page: number;
  width_pt: number;
  height_pt: number;
  blocks: STextBlock[];
}

export interface SearchHit {
  page: number;
  quad: [number, number, number, number, number, number, number, number];
}

export interface SearchResponse {
  ok: boolean;
  hits: SearchHit[];
}

export interface PageLink {
  bbox: BBox;
  uri: string;
  dest_page?: number;
}

export interface PageLinksResponse {
  ok: boolean;
  links: PageLink[];
}

// ── 隠しテキスト検出 ────────────────────────────────────────────────────────────

/** 透明テキスト検出の1文字分の結果 */
export interface TransparentChar {
  /** Unicode 文字 */
  char: string;
  /** アルファ値 0-255（0=完全透明） */
  alpha: number;
  /** RGB 色 [R, G, B] 各 0-255 */
  color_rgb: [number, number, number];
  /**
   * fz_stext_char.flags
   * FZ_STEXT_FILLED=16, FZ_STEXT_STROKED=32
   * flags=0  → Tr=3/7 由来の invisible（描画モードなし）
   * flags=16 → 通常描画だが alpha=0（ExtGState ca=0 による透明）
   */
  flags: number;
  /**
   * 検出理由
   * "invisible_mode" → Tr=3: 完全不可視（描画なし）
   * "clip_only_mode" → Tr=7: クリップパスのみ（塗りなし）
   * "transparent"    → ExtGState の fill alpha=0 による透明
   */
  reason: "invisible_mode" | "clip_only_mode" | "transparent" | "sanitized" | "whitespace_only";
  /** 文字の原点座標 [x, y] pt 単位 */
  origin: [number, number];
  /** 文字の四隅座標 [ul.x,ul.y, ur.x,ur.y, ll.x,ll.y, lr.x,lr.y] */
  quad: [number, number, number, number, number, number, number, number];
  /** フォントサイズ pt */
  size: number;
}

export interface DetectTransparentResponse {
  ok: boolean;
  page: number;
  hits: TransparentChar[];
}

/**
 * ページ内の透明テキストを検出する。
 * @param alphaThreshold この値以下の alpha を透明と見なす（0-255）。
 *   0 = 完全透明のみ（デフォルト）
 *  25 = alpha < 10% も検出
 */
export async function detectTransparentText(
  path: string,
  page: number,
  alphaThreshold?: number,
  options?: ConvertOptions,
): Promise<DetectTransparentResponse> {
  return invoke<DetectTransparentResponse>("detect_transparent_text", {
    path,
    page,
    alphaThreshold: alphaThreshold ?? null,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
  });
}

// ── 隠しテキスト置き換え（試験的） ────────────────────────────────────────────

/**
 * ⚠ 試験的機能
 * 全ての隠しテキスト手法を網羅できる保証はありません。
 * 本機能の使用による損害について開発者は責任を負いません。
 * 特殊なプロパティ・要素・フォントに潜ませたテキストは検出・置換できない場合があります。
 */
export interface SanitizeOrigin {
  x: number;
  y: number;
  page?: number; // 0-indexed page number for per-page filtering
  xobj_xref?: number; // 0 or absent = トップレベル
  internal_x?: number; // XObject 内部座標
  internal_y?: number;
  ox?: number; // デバイス座標 (MuPDF Y下向き)
  oy?: number;
  is_buried?: number; // 1=buried検出、XObject書き換えが必要
  // 描画モード(取り違え防止): 1=不可視(Tr=3/7)として検出, 0=可視として検出,
  // 省略/-1=不明(座標のみで照合)。同一座標に重なる別グリフの誤無害化を防ぐ。
  render_invisible?: number;
  // 文字 identity(取り違え防止の本命): 検出グリフの Unicode コードポイント。
  // 省略/-1=不明。無害化時、対象 Tj が実際に描く文字を stext で照合し、
  // 座標が近いだけの隣接/重なりグリフを巻き込まないために使う。
  codepoint?: number;
  size?: number; // 検出グリフのサイズ pt (identity 照合の補助)
  // detect_transparent_text の reason=="transparent"(ExtGState ca=0)由来かどうか。
  // 1の場合、無害化の書き換え時に「いま処理している出現の実際の ca」も
  // alpha_threshold 以下であることを確認してからでないとマッチさせない。
  // 同一位置に影/透明/本体のように複数レイヤーで重ねて描画される場合に、
  // 検出された透明レイヤー以外の可視レイヤーを巻き添えで消さないための対策。
  // 省略/0 = low_contrast/tiny/buried 等、ca を見てはいけない対象(既定)。
  alpha_gate?: number;
  // 検出時のフォント種別(Type3かどうか)。1=Type3, 0=Type3以外、
  // 省略/-1=フォント種別では絞り込まない。Canva書き出しPDF等で
  // 「装飾用Type3輪郭フォント」と「実際の本文フォント」が同一座標に
  // 重ねて描画されるケースで、検出がType3側のみを拾った場合でも
  // 本文フォント側を巻き添えで消さないための対策。
  font_class?: number;
  // 所属 XObject 自身の content stream 内での、このターゲットに対応する
  // Tj/TJ コマンドの通し番号(0起点)。省略/-1=未確定(座標+identityのみ
  // での従来照合にフォールバック)。detect_buried_text の hits が返す
  // xobj_tj_seq をそのまま渡すことを想定。値が確定している場合、無害化
  // 時は座標・サイズがどれだけ近い別候補があっても、この番号が完全一致
  // するTj/TJコマンドだけを対象にし、座標の近さに依存した取り違えを
  // 構造的に防ぐ(同一XObject内の袋文字の他レイヤー、編集残骸の可視
  // コピー等)。
  xobj_tj_seq?: number;
}

export interface SanitizeResponse {
  ok: boolean;
  /** 置き換えを試みた文字数 */
  replaced: number;
  warning?: string;
}

export interface SanitizeRequest {
  input: string;
  output: string;
  /** detect_* の hits から収集した origin 座標リスト */
  targets: SanitizeOrigin[];
  /** 座標照合の許容距離 pt (デフォルト 1.0) */
  tolerance?: number;
  layoutW?: number;
  layoutH?: number;
  layoutEm?: number;
  /** 0-255: ca 照合のしきい値。detect_transparent_text に渡した alphaThreshold と
   * 同じ値を指定すること。省略時 13 (detect側の既定値と合わせる)。 */
  alphaThreshold?: number;
}

/**
 * 隠しテキストの文字コードをスペースに置き換える（試験的）。
 *
 * detect_* 関数が返した hits の origin をそのまま targets に渡すことで、
 * 検出タイプごとに選択的に置き換えができる。
 * グリフ幅は TJ カーニングで補正するのでレイアウトは維持される。
 *
 * ⚠ 試験的機能。使用による損害について開発者は責任を負いません。
 */
export async function sanitizeHiddenText(req: SanitizeRequest): Promise<SanitizeResponse> {
  await guardOutput("pdf", req.input);
  return invoke<SanitizeResponse>("sanitize_hidden_text", {
    request: {
      input: req.input,
      output: req.output,
      targets: req.targets,
      tolerance: req.tolerance ?? null,
      layout_w: req.layoutW ?? null,
      layout_h: req.layoutH ?? null,
      layout_em: req.layoutEm ?? null,
      alpha_threshold: req.alphaThreshold ?? null,
    },
  });
}

/** 埋没テキスト検出の1文字分の結果 */
export interface BuriedChar {
  char: string;
  color_rgb: [number, number, number];
  size: number;
  /** "buried" | "clipped" | "sanitized" | "whitespace_only" */
  reason: string;
  origin: [number, number];
  quad: [number, number, number, number, number, number, number, number];
}

export interface DetectBuriedResponse {
  ok: boolean;
  page: number;
  hits: BuriedChar[];
}

/**
 * 後から描画された不透明オブジェクト（矩形・画像）に
 * 覆われたテキストを検出する。
 * @param coverRatio 覆われ率の閾値 0.0〜1.0 (デフォルト 0.8)
 *   文字bboxの80%以上が後続オブジェクトに覆われていれば隠蔽と判定。
 * @param imageAlphaThreshold SMask/Mask付き画像カバーの平均アルファしきい値
 *   0.0〜1.0 (デフォルト 0.5)。bbox上は覆われていても、グリフと重なる
 *   領域の平均アルファがこの値未満なら「実質透明」とみなし覆いから除外する。
 */
export async function detectBuriedText(
  path: string,
  page: number,
  coverRatio?: number,
  options?: ConvertOptions,
  imageAlphaThreshold?: number,
): Promise<DetectBuriedResponse> {
  return invoke<DetectBuriedResponse>("detect_buried_text", {
    path,
    page,
    coverRatio: coverRatio ?? null,
    imageAlphaThreshold: imageAlphaThreshold ?? null,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
  });
}

/** 極小フォント検出の1文字分の結果 */
export interface TinyChar {
  char: string;
  size: number;
  color_rgb: [number, number, number];
  /** "tiny_font" | "sanitized" | "whitespace_only" */
  reason: string;
  origin: [number, number];
  quad: [number, number, number, number, number, number, number, number];
}

export interface DetectTinyResponse {
  ok: boolean;
  page: number;
  hits: TinyChar[];
}

/**
 * 極小フォントの文字を検出する。
 * @param sizeThreshold フォントサイズの閾値 pt (デフォルト 2.0)
 *   この値以下のサイズを持つ文字を検出する。
 *   0.1 = ほぼ不可視なものだけ
 *   2.0 = 人間が読めないサイズ以下（デフォルト推奨）
 *   5.0 = 読みにくいサイズも含む
 */
export async function detectTinyText(
  path: string,
  page: number,
  sizeThreshold?: number,
  options?: ConvertOptions,
): Promise<DetectTinyResponse> {
  return invoke<DetectTinyResponse>("detect_tiny_text", {
    path,
    page,
    sizeThreshold: sizeThreshold ?? null,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
  });
}

/** 低コントラストテキスト検出の1文字分の結果 */
export interface LowContrastChar {
  char: string;
  color_rgb: [number, number, number];
  bg_color_rgb: [number, number, number];
  contrast: number;
  /** 知覚色差 ΔE76 (0=同色, 大きいほど見える)。確信度表示・第2レイヤー用 */
  delta_e?: number;
  /** "low_contrast" | "sanitized" | "whitespace_only" */
  reason: string;
  origin: [number, number];
  quad: [number, number, number, number, number, number, number, number];
  size: number;
}

export interface DetectLowContrastResponse {
  ok: boolean;
  page: number;
  hits: LowContrastChar[];
}

/**
 * 文字色と背景色のコントラスト比が低い文字を検出する。
 * @param contrastThreshold 1.0〜21.0 (デフォルト 1.5 = ほぼ同色のみ)
 *   白地白文字・黒地黒文字・任意の同色系を検出。
 *   3.0 にするとかなり見えにくいものも検出。
 */
export async function detectLowContrastText(
  path: string,
  page: number,
  contrastThreshold?: number,
  ratioThreshold?: number,
  options?: ConvertOptions,
): Promise<DetectLowContrastResponse> {
  return invoke<DetectLowContrastResponse>("detect_low_contrast_text", {
    path,
    page,
    contrastThreshold: contrastThreshold ?? null,
    ratioThreshold: ratioThreshold ?? null,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
  });
}

/** 特殊制御文字検出の1文字分の結果 */
export interface ControlChar {
  /** コードポイント表記 (例: "U+200B") */
  char: string;
  /** コードポイント十進数 */
  codepoint: number;
  /**
   * 分類
   * - "zero_width"     : U+200B〜200F ゼロ幅文字
   * - "bidi_control"   : U+202A〜202E 双方向制御文字
   * - "line_separator" : U+2028/2029 行/段落区切り
   * - "bom_zwnbsp"     : U+FEFF BOM/ゼロ幅ノーブレークスペース
   * - "tag_char"       : U+E0000〜E007F Unicode タグ文字
   */
  category: "zero_width" | "bidi_control" | "line_separator" | "bom_zwnbsp" | "tag_char";
  /** "control_char" | "sanitized" */
  reason: string;
  origin: [number, number];
  quad: [number, number, number, number, number, number, number, number];
  size: number;
}

export interface DetectControlCharsResponse {
  ok: boolean;
  page: number;
  hits: ControlChar[];
}

/**
 * 特殊制御文字を検出する。
 * AIへの悪意ある注入に使われるゼロ幅文字・双方向制御文字・タグ文字等を検出。
 * 改行(LF/CR)・タブ(TAB)は正常用途が多いため除外。
 */
export async function detectControlChars(
  path: string,
  page: number,
  options?: ConvertOptions,
): Promise<DetectControlCharsResponse> {
  return invoke<DetectControlCharsResponse>("detect_control_chars", {
    path,
    page,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
  });
}

// ── N-up / 製本 面付けレンダリング ────────────────────────────────────────────

export interface RenderImpositionRequest {
  path: string;
  /** cols × rows 個の配置ページ番号（1始まり、0=空白セル） */
  pageNums: number[];
  cols: number;
  rows: number;
  /** 出力DPI（1セル分の解像度基準） */
  dpi: number;
  /** "jpeg" | "png" */
  format?: string;
  /** JPEG品質 1-100 */
  quality?: number;
  /** セル間ギャップ px（出力解像度基準） */
  gapPx?: number;
  layoutW?: number;
  layoutH?: number;
  layoutEm?: number;
  /** 高品質アンチエイリアス(スーパーサンプリング)倍率。未指定/1以下は無効
   * (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化される。 */
  supersampleMax?: number;
}

export interface RenderImpositionResponse {
  ok: boolean;
  /** base64エンコードされた画像データ */
  image_b64: string;
  format: string;
}

/**
 * N-up / 製本 面付けレンダリング。
 * 複数ページを1枚のpixmapに直接レンダリングして返す。
 * JPEG/PNG圧縮は1回のみのため画質劣化が最小。
 *
 * @example 2-up（p1左・p2右）
 * renderImposition({ path, pageNums: [1, 2], cols: 2, rows: 1, dpi: 300 })
 *
 * @example 製本見開き（p4右・p1左）
 * renderImposition({ path, pageNums: [4, 1], cols: 2, rows: 1, dpi: 300 })
 */
export async function renderImposition(
  req: RenderImpositionRequest,
): Promise<RenderImpositionResponse> {
  return invoke<RenderImpositionResponse>("render_imposition", {
    request: {
      path: req.path,
      page_nums: req.pageNums,
      cols: req.cols,
      rows: req.rows,
      dpi: req.dpi,
      format: req.format ?? null,
      quality: req.quality ?? null,
      gap_px: req.gapPx ?? null,
      layout_w: req.layoutW ?? null,
      layout_h: req.layoutH ?? null,
      layout_em: req.layoutEm ?? null,
      supersample_max: req.supersampleMax ?? null,
    },
  });
}

// ── 面付け画像PDF出力 ────────────────────────────────────────────────────────

export interface RasterizeImpositionRequest {
  input: string;
  output: string;
  /** 全シートのページ番号を連結した配列（1始まり、0=空白）。長さ=nSheets*cols*rows */
  sheetPages: number[];
  nSheets: number;
  cols: number;
  rows: number;
  dpi: number;
  /** JPEG品質 1-100 */
  quality?: number;
  /** true=PNG埋め込み（可逆）, false/省略=JPEG埋め込み */
  usePng?: boolean;
  gapPx?: number;
  layoutW?: number;
  layoutH?: number;
  layoutEm?: number;
  /** renderImposition と同じ意味(未指定/1以下は無効・既定)。 */
  supersampleMax?: number;
}

export interface RasterizeImpositionResponse {
  ok: boolean;
  output_bytes: number;
}

/**
 * 面付け画像PDFを出力する。
 * 各シート（cols×rows ページ）を1枚に合成し、1つのPDFページとして埋め込む。
 *
 * @example A4×4ページを booklet 面付けして A3×2ページの見開き製本PDFを作る
 * rasterizeImposition({
 *   input, output, sheetPages: [4,1, 2,3], nSheets: 2, cols: 2, rows: 1, dpi: 200
 * })
 */
export async function rasterizeImposition(
  req: RasterizeImpositionRequest,
): Promise<RasterizeImpositionResponse> {
  await guardOutput("image", req.input);
  return invoke<RasterizeImpositionResponse>("rasterize_imposition", {
    request: {
      input: req.input,
      output: req.output,
      sheet_pages: req.sheetPages,
      n_sheets: req.nSheets,
      cols: req.cols,
      rows: req.rows,
      dpi: req.dpi,
      quality: req.quality ?? null,
      use_png: req.usePng ?? null,
      gap_px: req.gapPx ?? null,
      layout_w: req.layoutW ?? null,
      layout_h: req.layoutH ?? null,
      layout_em: req.layoutEm ?? null,
      supersample_max: req.supersampleMax ?? null,
    },
  });
}

// ── 面付け解除（split / de-imposition）────────────────────────────────────────

export interface SplitImpositionPdfRequest {
  input: string;
  output: string;
  /** 出力順に並んだセル指定。各要素は [page(1始まり), row(0始まり), col(0始まり)] */
  cells: [number, number, number][];
  cols: number;
  rows: number;
  dpi: number;
  quality?: number;
  usePng?: boolean;
  layoutW?: number;
  layoutH?: number;
  layoutEm?: number;
  /** 高品質アンチエイリアスの倍率(hayro のときだけ有効)。省略=無効 */
  supersampleMax?: number;
}

export interface SplitImpositionPdfResponse {
  ok: boolean;
  output_bytes: number;
}

export interface ComposeImpositionPdfRequest {
  input: string;
  output: string;
  /** 出力シートサイズ(pt) */
  targetW: number;
  targetH: number;
  cols: number;
  rows: number;
  /** 出力順のセル配列。n_sheets*(cols*rows) 個（1始まりページ番号, 0=空白セル） */
  sheetPages: number[];
  nSheets: number;
  gutter?: number;
  margin?: number;
  /** 向き自動: セルごとに収まりの良い向きへ +90° 回転を許可する */
  autoOrient?: boolean;
  layoutW?: number;
  layoutH?: number;
  layoutEm?: number;
}

export interface ComposeImpositionPdfResponse {
  ok: boolean;
  output_bytes: number;
}

/**
 * ベクター保持の面付け結合（n-up / 見開き製本 / ページサイズ変更）→ 通常PDF。
 * ラスタ化せず元ページを出力ページ上に再生するためテキスト/ベクターを保持する。
 * @example A4×4 → A3×2(見開き製本)
 */
export async function composeImpositionPdf(
  req: ComposeImpositionPdfRequest,
): Promise<ComposeImpositionPdfResponse> {
  await guardOutput("pdf", req.input);
  return invoke<ComposeImpositionPdfResponse>("compose_imposition_pdf", {
    request: {
      input: req.input,
      output: req.output,
      target_w: req.targetW,
      target_h: req.targetH,
      cols: req.cols,
      rows: req.rows,
      sheet_pages: req.sheetPages,
      n_sheets: req.nSheets,
      gutter: req.gutter ?? null,
      margin: req.margin ?? null,
      auto_orient: req.autoOrient ?? null,
      layout_w: req.layoutW ?? null,
      layout_h: req.layoutH ?? null,
      layout_em: req.layoutEm ?? null,
    },
  });
}

export interface ComposeImpositionPdfKeepTextRequest {
  input: string;
  output: string;
  /** 背景ラスタの解像度dpi。省略時150 */
  dpi?: number;
  /** JPEG品質1-100。省略時85。usePng時は無視 */
  quality?: number;
  usePng?: boolean;
  /** 出力シートサイズ(pt) */
  targetW: number;
  targetH: number;
  cols: number;
  rows: number;
  /** 出力順のセル配列。n_sheets*(cols*rows) 個（1始まりページ番号, 0=空白セル） */
  sheetPages: number[];
  nSheets: number;
  gutter?: number;
  margin?: number;
  /** 向き自動: セルごとに収まりの良い向きへ +90° 回転を許可する */
  autoOrient?: boolean;
  /** 高品質アンチエイリアス(スーパーサンプリング)倍率。未指定/1以下は無効
   * (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化される。 */
  supersampleMax?: number;
}

export interface ComposeImpositionPdfKeepTextResponse {
  ok: boolean;
  output_bytes: number;
}

/**
 * compose_imposition_pdf のキープテキスト版。
 * 非テキスト要素はシート単位で1枚の背景ラスタに焼き込み、テキストは保持したまま重ねる。
 */
export async function composeImpositionPdfKeepText(
  req: ComposeImpositionPdfKeepTextRequest,
): Promise<ComposeImpositionPdfKeepTextResponse> {
  await guardOutput("pdf", req.input);
  return invoke<ComposeImpositionPdfKeepTextResponse>("compose_imposition_pdf_keep_text", {
    request: {
      input: req.input,
      output: req.output,
      dpi: req.dpi ?? null,
      quality: req.quality ?? null,
      use_png: req.usePng ?? null,
      target_w: req.targetW,
      target_h: req.targetH,
      cols: req.cols,
      rows: req.rows,
      sheet_pages: req.sheetPages,
      n_sheets: req.nSheets,
      gutter: req.gutter ?? null,
      margin: req.margin ?? null,
      auto_orient: req.autoOrient ?? null,
      supersample_max: req.supersampleMax ?? null,
    },
  });
}

/**
 * 面付け解除して画像PDFを出力する。
 * A3見開きなどを分割し、cells で指定した順に並べた画像PDFを作る。
 *
 * @example A3×2(booklet) → A4×4(読み順)
 *   calcSplitCells で cells を計算して渡す
 */
export async function splitImpositionPdf(
  req: SplitImpositionPdfRequest,
): Promise<SplitImpositionPdfResponse> {
  await guardOutput("pdf", req.input);
  return invoke<SplitImpositionPdfResponse>("split_imposition_pdf", {
    request: {
      input: req.input,
      output: req.output,
      cells: req.cells,
      cols: req.cols,
      rows: req.rows,
      dpi: req.dpi,
      quality: req.quality ?? null,
      use_png: req.usePng ?? null,
      layout_w: req.layoutW ?? null,
      layout_h: req.layoutH ?? null,
      layout_em: req.layoutEm ?? null,
      supersample_max: req.supersampleMax ?? null,
    },
  });
}

export interface SplitCellRenderRequest {
  input: string;
  page: number; // 1始まり
  cols: number;
  rows: number;
  cellRow: number;
  cellCol: number;
  dpi: number;
  /** "jpeg" | "png" | "svg" */
  format?: string;
  quality?: number;
  layoutW?: number;
  layoutH?: number;
  layoutEm?: number;
  /** 高品質アンチエイリアスの倍率(hayro のときだけ有効)。省略=無効 */
  supersampleMax?: number;
}

export interface SplitCellRenderResponse {
  ok: boolean;
  /** base64エンコードされた画像データ（JPEG/PNG）または SVGテキストのbase64 */
  data_b64: string;
  format: string;
}

/**
 * 面付け解除した1セルを画像（JPEG/PNG/SVG）としてレンダリングし base64 で返す。
 * 個別画像ファイル出力用。呼び出し側が出力順にループして保存する。
 */
export async function splitCellRender(
  req: SplitCellRenderRequest,
): Promise<SplitCellRenderResponse> {
  return invoke<SplitCellRenderResponse>("split_cell_render", {
    request: {
      input: req.input,
      page: req.page,
      cols: req.cols,
      rows: req.rows,
      cell_row: req.cellRow,
      cell_col: req.cellCol,
      dpi: req.dpi,
      format: req.format ?? null,
      quality: req.quality ?? null,
      layout_w: req.layoutW ?? null,
      layout_h: req.layoutH ?? null,
      layout_em: req.layoutEm ?? null,
      supersample_max: req.supersampleMax ?? null,
    },
  });
}

// ── stext コマンド ────────────────────────────────────────────────────────────

/** ページの構造化テキストを取得（テキスト選択オーバーレイ用） */
export async function getPageText(
  path: string,
  page: number,
  scale: number,
): Promise<PageTextResponse> {
  return invoke<PageTextResponse>("get_page_text", { path, page, scale });
}

/** ページ内テキスト検索 */
export async function searchPage(
  path: string,
  page: number,
  needle: string,
  scale: number,
): Promise<SearchResponse> {
  return invoke<SearchResponse>("search_page", { path, page, needle, scale });
}

/** ページのリンク一覧を取得 */
export async function getPageLinks(
  path: string,
  page: number,
  scale: number,
): Promise<PageLinksResponse> {
  return invoke<PageLinksResponse>("get_page_links", { path, page, scale });
}

// ── トリミング型 ──────────────────────────────────────────────────────────────

/** PDF ポイント単位のトリミングマージン */
export interface TrimMargins {
  left: number; //
  right: number; //
  bottom: number; //
  top: number; //
}

export type PageSelection =
  | { type: "All" }
  | { type: "Even" }
  | { type: "Odd" }
  | { type: "Range"; pages: number[] };

// ── 形式変換 ──────────────────────────────────────────────────────────────────

export interface ConvertResponse {
  ok: boolean;
  page_count: number;
  input_bytes: number;
  output_bytes: number;
}

/** リフロー可能文書（DOCX/EPUB/HTML）のレイアウト設定 */
export interface ConvertOptions {
  /** レイアウト幅 (pt)。省略時は 450pt（mutool デフォルト） */
  layoutW?: number;
  /** レイアウト高さ (pt)。省略時は 600pt */
  layoutH?: number;
  /** ベースフォントサイズ (pt)。省略時は 12pt */
  layoutEm?: number;
  /**
   * 画像 (JPEG/PNG/SVG 等) を収めるページサイズ (pt)。幅・高さの両方があるとき、画像はこの寸法に
   * 縦横比を保って中央に収める。省略時は画像の自然サイズ (1 画素 = 1pt)。PDF には適用されない。
   */
  pageWPt?: number;
  pageHPt?: number;
  /** true: 画像の縦横に合わせてページの縦横を入れ替える (pageWPt/pageHPt があるときのみ) */
  autoOrient?: boolean;
}

/**
 * 読み込み・変換に時間がかかったときのスピナー (BusyOverlay) 用の表示文言 (i18n のキーと変数)。
 * SVG は変換に時間がかかりやすいので、専用の文言にする。
 */
function busyDelay(path: string): number {
  // PDF はそのまま開くだけなので、通常の読み込みでは出さない。変換 (SVG・画像・EPUB など) は、早めに出す
  return /\.pdf$/i.test(path) ? BUSY_DELAY_LOAD_MS : BUSY_DELAY_CONVERT_MS;
}

function busyLabel(path: string): [string, Record<string, string>] {
  const name = path.split(/[/\\]/).pop() ?? path;
  return [/\.svg$/i.test(path) ? "busy.converting_svg" : "busy.loading_file", { name }];
}

/** 非 PDF ファイル（EPUB, XPS, HTML, CBZ, DOCX, 画像等）を PDF に変換する */
export async function convertToPdf(
  input: string,
  output: string,
  options?: ConvertOptions,
): Promise<ConvertResponse> {
  // 変換は、変換元が PDF でも、遅延を変換用 (短め) にする
  return withBusy(
    ...busyLabel(input),
    () =>
      invoke<ConvertResponse>("convert_to_pdf", {
        input,
        output,
        layoutW: options?.layoutW ?? null,
        layoutH: options?.layoutH ?? null,
        layoutEm: options?.layoutEm ?? null,
      }),
    BUSY_DELAY_CONVERT_MS,
  );
}

/** MuPDF がそのファイルを開けるか確認する */
export async function isMupdfSupported(path: string): Promise<boolean> {
  return invoke<boolean>("is_mupdf_supported", { path });
}

/** ファイルが PDF かどうかを確認する */
export async function isPdfFile(path: string): Promise<boolean> {
  return invoke<boolean>("is_pdf_file", { path });
}

// ── ファイルダイアログ ────────────────────────────────────────────────────────

export async function pickOpenFile(): Promise<string | null> {
  return invokeDialog<string | null>("pick_open_file");
}

let _isMobileCache: boolean | null = null;

/**
 * 実行環境が Android/iOS かどうか。
 * モバイルではフォルダ選択ダイアログが無いため、pickOutputDir() を使った
 * 「フォルダへの一括書き出し」フローではなく、pickSaveFile() +
 * commitSavedFile() によるファイル単位の保存フローに分岐させるために使う。
 */
export async function isMobile(): Promise<boolean> {
  if (_isMobileCache === null) {
    _isMobileCache = await invoke<boolean>("is_mobile");
  }
  return _isMobileCache;
}

/**
 * 取り込んだファイル(モバイルでは一時コピー)の元の URI (content:// / file://)。
 * デスクトップや、記録のないパスでは null。
 */
export async function getOriginalUri(path: string): Promise<string | null> {
  try {
    return (await invoke<string | null>("get_original_uri", { path })) ?? null;
  } catch {
    return null;
  }
}

/** ファイル内容のハッシュ値（16進文字列）。重複判定の「中身も同じか」の確認用。 */
export async function fileContentHash(path: string): Promise<string> {
  return invoke<string>("file_content_hash", { path });
}

/** 指定パスにファイル/フォルダが既に存在するか(デスクトップのバッチ出力の上書き確認用)。 */
export async function pathExists(path: string): Promise<boolean> {
  return await invoke<boolean>("path_exists", { path });
}

let _isAndroidCache: boolean | null = null;

/**
 * 実行環境が Android かどうか。単一ファイル保存のフォルダ選択方式
 * (ACTION_OPEN_DOCUMENT_TREE, pickSaveFolder()/beginFolderSave() 等)は
 * 現状 Android にのみ実装されているため、iOS/デスクトップとの分岐に使う。
 */
export async function isAndroid(): Promise<boolean> {
  if (_isAndroidCache === null) {
    _isAndroidCache = await invoke<boolean>("is_android");
  }
  return _isAndroidCache;
}

let _hasFolderPickerCache: boolean | null = null;

/**
 * 保存先フォルダを選んでバッチ出力を書き込む方式(pickSaveFolder() 系)が使える
 * 環境かどうか。Android(SAF)と iOS(UIDocumentPicker のフォルダ選択)が対象。
 * 単一ファイル保存の B 方式(beginFolderSave 等)は Android のみなので、
 * そちらは引き続き isAndroid() で判定すること。
 */
export async function hasFolderPicker(): Promise<boolean> {
  if (_hasFolderPickerCache === null) {
    _hasFolderPickerCache = (await isAndroid()) || (await isIOS());
  }
  return _hasFolderPickerCache;
}

let _isIOSCache: boolean | null = null;

/**
 * 実行環境が iOS かどうか。iOS にはアプリが直接書き込める共有の「ダウンロード」
 * フォルダが無く、バッチ出力はアプリの Documents 配下へ保存して「ファイル」アプリ
 * から参照する方式になるため、保存先の案内表示の切り替えに使う。
 */
export async function isIOS(): Promise<boolean> {
  if (_isIOSCache === null) {
    _isIOSCache = await invoke<boolean>("is_ios");
  }
  return _isIOSCache;
}

export async function pickSaveFile(defaultName: string): Promise<string | null> {
  return invokeDialog<string | null>("pick_save_file", { defaultName });
}

/**
 * pickSaveFile() が返したパスへの書き込みが終わった後に必ず呼ぶこと。
 *
 * モバイルでは pickSaveFile() はユーザーが選んだ実際の保存先(SAFのcontent:// URI等)
 * ではなく、アプリ専用の一時パスを返す。この関数を呼ぶことで、一時ファイルの中身が
 * 実際にユーザーが選んだ保存先へコピーされる。デスクトップでは何もしない(no-op)。
 *
 * 呼び忘れると、モバイルでは処理結果がアプリ専用領域に残ったままになり、
 * ユーザーから見えるファイルとして保存されない。
 */
export async function commitSavedFile(path: string): Promise<void> {
  await invoke("commit_saved_file", { path });
}

/**
 * 結果画面を離れる際などに呼ぶ。commitSavedFile() が維持していた
 * 一時ファイルと保存先の紐付けを破棄する(モバイルのみ意味を持つ。
 * デスクトップでは no-op)。
 *
 * 呼んだ後に同じ path で commitSavedFile() を呼んでも何も起きなくなる。
 * 結果画面でメタデータ編集→再保存を繰り返す間は呼ばず、画面を離れる/
 * 新しい操作を始めるタイミングで一度だけ呼ぶこと。
 */
export async function discardPendingSave(path: string): Promise<void> {
  await invoke("discard_pending_save", { path });
}

/**
 * 単一ファイル保存(モバイルのみ)向け: `ACTION_OPEN_DOCUMENT_TREE` で
 * 保存先フォルダを選ばせる。ユーザーがキャンセルした場合は null。
 */
export interface PickedFolder {
  treeUri: string;
  folderName: string;
}
/**
 * `initialTreeUri` を渡すと、Android のピッカーをそのフォルダから開く
 * (iOS では無視される)。
 */
export async function pickSaveFolder(initialTreeUri?: string | null): Promise<PickedFolder | null> {
  return await invokeDialog<PickedFolder | null>("pick_save_folder", {
    initialTreeUri: initialTreeUri ?? null,
  });
}

/** 既に永続的な権限を持っているフォルダ(Android のみ。それ以外は空配列)。 */
export interface GrantedFolder extends PickedFolder {
  /** 同名フォルダの見分け用の表示パス(例: "primary:Documents/PDF")。 */
  folderPath?: string | null;
}
export async function listGrantedFolders(): Promise<GrantedFolder[]> {
  return await invoke<GrantedFolder[]>("list_granted_folders");
}

/** 指定フォルダ内に同名ファイルが既に存在するかどうか(モバイルのみ)。 */
export async function checkSaveNameExists(treeUri: string, fileName: string): Promise<boolean> {
  return await invoke<boolean>("check_save_name_exists", { treeUri, fileName });
}

/**
 * 選択済みフォルダ内へ保存を開始し、core が書き込むための一時パスを返す
 * (モバイルのみ)。この後は通常通り commitSave() を呼べばよい。
 */
export async function beginFolderSave(
  treeUri: string,
  fileName: string,
  mimeType: string | null,
  overwrite: boolean,
): Promise<string> {
  return await invoke<string>("begin_folder_save", { treeUri, fileName, mimeType, overwrite });
}

export async function pickOutputDir(): Promise<string | null> {
  return invokeDialog<string | null>("pick_output_dir");
}

/**
 * 選択済みフォルダ直下のファイル名一覧(モバイルのみ)。バッチ出力の
 * 事前衝突判定に使う。出力ファイル数だけ checkSaveNameExists() を
 * 呼ぶと件数 × フォルダ内ファイル数のコストがかかるため、一度だけ
 * 列挙してフロント側でまとめて突き合わせること。
 */
export async function listFolderNames(treeUri: string): Promise<string[]> {
  return await invoke<string[]>("list_folder_names", { treeUri });
}

/**
 * デスクトップ版のバッチ画像出力(入力PDFごとのサブフォルダ)を
 * SAF側でも再現するための、子ディレクトリの取得(無ければ作成)。
 * 戻り値の treeUri は listFolderNames/commitBatchToFolder にそのまま渡せる。
 */
export async function getOrCreateSubfolder(treeUri: string, name: string): Promise<string> {
  return await invoke<string>("get_or_create_subfolder", { treeUri, name });
}

/** commitBatchToFolder() に渡す1ファイル分の書き込み指示。 */
export interface BatchFolderEntry {
  sourcePath: string;
  /** 選択フォルダ内での最終的なファイル名(事前の衝突解決済みであること) */
  targetName: string;
  overwrite: boolean;
  mimeType?: string | null;
}

export interface BatchSavedFileInfo {
  uri: string;
  displayName: string;
  relativePath: string;
  sourceRelative: string;
}

/**
 * ユーザーが pickSaveFolder() で選んだフォルダへ、複数ファイルをまとめて
 * 書き込む(モバイルのみ。画像ファイル出力・バッチ画像PDF出力向け)。
 * 呼び出し前に listFolderNames() 等で衝突解決を済ませ、entries の
 * targetName/overwrite を確定させておくこと。
 */
export async function commitBatchToFolder(
  treeUri: string,
  entries: BatchFolderEntry[],
): Promise<BatchSavedFileInfo[]> {
  return await invoke<BatchSavedFileInfo[]>("commit_batch_to_folder", { treeUri, entries });
}

// ── PDF 情報取得 ──────────────────────────────────────────────────────────────

export async function getPdfInfo(path: string, options?: ConvertOptions): Promise<PdfInfo> {
  // 非 PDF の変換 (SVG など) や大きなファイルでは時間がかかる。0.4 秒を超えたらスピナーを出す
  // (BusyOverlay)。画面ごとに読み込み中の状態を持たなくても、ここで一括して記録する。
  const info = await withBusy(
    ...busyLabel(path),
    () =>
      invoke<PdfInfo>("get_pdf_info", {
        path,
        layoutW: options?.layoutW ?? null,
        layoutH: options?.layoutH ?? null,
        layoutEm: options?.layoutEm ?? null,
        pageWPt: options?.pageWPt ?? null,
        pageHPt: options?.pageHPt ?? null,
        autoOrient: options?.autoOrient ?? null,
      }),
    busyDelay(path),
  );
  infoHook?.(path);
  return info;
}

// ── ページレンダリング ────────────────────────────────────────────────────────
// core.rs: render_page(path: String, page: i32, dpi: u32, format, quality) -> Value
// レスポンス (RenderResponse): { ok, image_b64, format, width_px, height_px, ... }

export async function renderPage(
  path: string,
  page: number, // 0-indexed
  dpi: number,
  options?: ConvertOptions,
): Promise<string> {
  // base64 JPEG
  const resp = await invoke<{ image_b64: string }>("render_page", {
    path,
    page,
    dpi,
    format: "jpeg",
    quality: 85,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
    pageWPt: options?.pageWPt ?? null,
    pageHPt: options?.pageHPt ?? null,
    autoOrient: options?.autoOrient ?? null,
  });
  return resp.image_b64;
}

// ── トリミング ────────────────────────────────────────────────────────────────
// core.rs: trim_pdf(request: Value) -> call_core_json("trim", request)
// TrimRequest: { input, output, margins: { left, right, bottom, top }, unit, pages }
// ★ margins は pt 単位で渡し、unit: "pt" を指定する

export async function trimPdf(
  inputPath: string,
  outputPath: string,
  margins: TrimMargins,
  pages?: string,
  exclude?: string,
  extract?: string,
  layoutW?: number,
  layoutH?: number,
  layoutEm?: number,
  cropCleanup?: boolean,
  pageWPt?: number,
  pageHPt?: number,
  autoOrient?: boolean,
): Promise<void> {
  await guardOutput("pdf", inputPath);
  await invoke("trim_pdf", {
    request: {
      input: inputPath,
      output: outputPath,
      margins: {
        left: margins.left,
        right: margins.right,
        bottom: margins.bottom,
        top: margins.top,
      },
      unit: "pt",
      pages,
      exclude,
      extract,
      crop_cleanup: cropCleanup ?? false,
      layout_w: layoutW ?? null,
      layout_h: layoutH ?? null,
      layout_em: layoutEm ?? null,
      page_w_pt: pageWPt ?? null,
      page_h_pt: pageHPt ?? null,
      auto_orient: autoOrient ?? null,
    },
  });
}

/**
 * トリミング済み PDF のページサイズを CropBox（トリミング後の範囲）に合わせる。
 * CropBox が MediaBox と異なるページ＝トリミングされたページだけが対象。
 * 枠外の内容は消えない（見えなくなるだけ）ため、物理削除したい場合は先に
 * 圧縮(redact_outside_crop)を通すこと。redact は CropBox ≠ MediaBox を前提に
 * 動くので、この処理の後では効かない。
 */
export async function cropToPage(inputPath: string, outputPath: string): Promise<void> {
  await guardOutput("pdf", inputPath);
  await invoke("crop_to_page_pdf", {
    request: { input: inputPath, output: outputPath },
  });
}

// ── パスの同一性チェック ──────────────────────────────────────────────────────

export async function checkPathConflict(params: {
  inputPath: string;
  outDir: string;
  pdfName?: string;
  isBatch: boolean;
  batchFiles?: Array<[string, string]> | null;
}): Promise<string[]> {
  return await invoke("check_path_conflict", params);
}

// ── スクリーン情報 ────────────────────────────────────────────────────────────

export interface ScreenInfo {
  display_server: string;
  width: number;
  height: number;
  scale_factor: number;
}

export async function getScreenInfo(): Promise<ScreenInfo> {
  return invoke<ScreenInfo>("get_screen_info");
}

// ── 回転 ──────────────────────────────────────────────────────────────────────
// core.rs: rotate_pdf(request: Value) -> call_core_json("rotate", request)
// RotateRequest: { input, output, rotations: [{ page, angle }] }

export interface PageRotation {
  page: number; // 1始まり
  angle: number; // 0 | 90 | 180 | 270
}

export async function rotatePdf(
  inputPath: string,
  outputPath: string,
  rotations: PageRotation[],
  layoutW?: number,
  layoutH?: number,
  layoutEm?: number,
  pageWPt?: number,
  pageHPt?: number,
  autoOrient?: boolean,
): Promise<void> {
  await guardOutput("pdf", inputPath);
  await invoke("rotate_pdf", {
    request: {
      input: inputPath,
      output: outputPath,
      rotations,
      layout_w: layoutW ?? null,
      layout_h: layoutH ?? null,
      layout_em: layoutEm ?? null,
      page_w_pt: pageWPt ?? null,
      page_h_pt: pageHPt ?? null,
      auto_orient: autoOrient ?? null,
    },
  });
}

// ── ページ並べ替え ────────────────────────────────────────────────────────────
// core.rs: reorder_pdf(request: Value) -> call_core_json("reorder", request)
// ReorderRequest: { input, output, order }
// order は「出力順に並べた元ページ番号 (1始まり)」。全ページをちょうど1回ずつ含むこと。

export interface ReorderResponse {
  ok: boolean;
  page_count: number;
  output_bytes: number;
}

export async function reorderPdf(
  inputPath: string,
  outputPath: string,
  order: number[],
  layoutW?: number,
  layoutH?: number,
  layoutEm?: number,
  pageWPt?: number,
  pageHPt?: number,
  autoOrient?: boolean,
): Promise<ReorderResponse> {
  await guardOutput("pdf", inputPath);
  return invoke<ReorderResponse>("reorder_pdf", {
    request: {
      input: inputPath,
      output: outputPath,
      order,
      layout_w: layoutW ?? null,
      layout_h: layoutH ?? null,
      layout_em: layoutEm ?? null,
      page_w_pt: pageWPt ?? null,
      page_h_pt: pageHPt ?? null,
      auto_orient: autoOrient ?? null,
    },
  });
}

// ── 圧縮 ──────────────────────────────────────────────────────────────────────
// CompressRequest: { input, output, preset?, compress_images?, compress_fonts?,
//                   garbage_level?, clean?, sanitize? }
// CompressResponse: { ok, input_bytes, output_bytes, ratio, params_used, warning? }

export type CompressPreset = "light" | "standard" | "aggressive" | "maximum";

export interface CompressRequest {
  preset?: CompressPreset;
  compress_images?: boolean;
  compress_fonts?: boolean;
  garbage_level?: number;
  clean?: boolean;
  sanitize?: boolean;
  object_stream?: boolean;
  merge_fonts?: boolean;
  /** CropBox 外を apply_redactions で物理的に削除するか (default: true) */
  redact_outside_crop?: boolean;
  /** redact_outside_crop 有効時、CropBox 外側に持たせる余白 (pt、上下左右共通。デフォルト 100) */
  redact_margin_pt?: number;
  /** 上方向の余白 (pt) を個別指定する場合 (未指定時は redact_margin_pt を使用) */
  redact_margin_top?: number;
  /** 下方向の余白 (pt) を個別指定する場合 (未指定時は redact_margin_pt を使用) */
  redact_margin_bottom?: number;
  /** 左方向の余白 (pt) を個別指定する場合 (未指定時は redact_margin_pt を使用) */
  redact_margin_left?: number;
  /** 右方向の余白 (pt) を個別指定する場合 (未指定時は redact_margin_pt を使用) */
  redact_margin_right?: number;
  /** 埋め込み画像を指定 DPI にダウンサンプルして再圧縮する (compress_images 有効時のみ適用) */
  image_dpi?: number;
  /** image_dpi 指定時の JPEG 品質 (1-100、デフォルト 85) */
  image_jpeg_quality?: number;
  /** 埋め込み画像を実際に表示されている範囲だけに切り詰める (image_dpi と独立に単体でも動作する) */
  crop_to_visible_image_area?: boolean;
  /** 埋め込みの JPEG 画像を、無劣化でプログレッシブ化する (画素は変わらない) */
  jpeg_progressive?: boolean;
  /** リフロー文書変換レイアウト幅 (pt) */
  layout_w?: number;
  /** リフロー文書変換レイアウト高さ (pt) */
  layout_h?: number;
  /** リフロー文書変換フォントサイズ (pt) */
  layout_em?: number;
}

export interface CompressResponse {
  ok: boolean;
  input_bytes: number;
  output_bytes: number;
  ratio: number;
  params_used?: {
    compress_images: boolean;
    compress_fonts: boolean;
    garbage_level: number;
    clean: boolean;
    sanitize: boolean;
    object_stream: boolean;
    merge_fonts: boolean;
    redact_outside_crop: boolean;
    redact_margin_top: number;
    redact_margin_bottom: number;
    redact_margin_left: number;
    redact_margin_right: number;
    images_recompressed?: number;
    rewrite_fallback?: boolean;
  };
  warning?: string;
}

export async function compressPdf(
  inputPath: string,
  outputPath: string,
  opts: CompressRequest,
): Promise<CompressResponse> {
  await guardOutput("pdf", inputPath);
  console.log("compressPdf", inputPath, outputPath, opts);
  return invoke<CompressResponse>("compress_pdf", {
    request: {
      input: inputPath,
      output: outputPath,
      ...opts,
    },
  });
}

// ── ユーティリティ ────────────────────────────────────────────────────────────

export async function getDefaultSaveDir(): Promise<string> {
  return invoke<string>("get_default_save_dir");
}

export async function getTmpPath(filename: string): Promise<string> {
  return invoke<string>("get_tmp_path", { filename });
}

// ── 分割 ──────────────────────────────────────────────────────────────────────

export type SplitMode =
  | { type: "AllPages" }
  | { type: "EveryN"; n: number }
  | { type: "Ranges"; ranges: [number, number][] };

export interface SplitResponse {
  ok: boolean;
  files: string[];
}

/** 分割前に編集したメタデータ。key は PDF /Info キー名（"Title", "Author" 等）。*/
export interface OverrideMeta {
  key: string;
  value: string;
}

export async function splitPdf(
  inputPath: string,
  outDir: string,
  mode: SplitMode,
  prefix?: string,
  layoutW?: number,
  layoutH?: number,
  layoutEm?: number,
  overrideMetadata?: OverrideMeta[],
): Promise<SplitResponse> {
  await guardOutput("pdf", inputPath);
  return invoke<SplitResponse>("split_pdf", {
    request: {
      input: inputPath,
      out_dir: outDir,
      mode,
      prefix: prefix ?? null,
      layout_w: layoutW ?? null,
      layout_h: layoutH ?? null,
      layout_em: layoutEm ?? null,
      override_metadata: overrideMetadata ? overrideMetadata.map((m) => [m.key, m.value]) : null,
    },
  });
}

// ── 結合 ──────────────────────────────────────────────────────────────────────

export interface MergeResponse {
  ok: boolean;
  page_count: number;
  output_bytes: number;
}

export async function mergePdf(
  inputs: string[],
  outputPath: string,
  layoutW?: number,
  layoutH?: number,
  layoutEm?: number,
  pageWPt?: number,
  pageHPt?: number,
  autoOrient?: boolean,
  /** 取り込むページと順序。省略時は全ファイルの全ページを入力順に結合する。
   *  指定時は、挙げたページだけを挙げた順に並べる（挙げなかったページは除外）。
   *  input は inputs 内の位置 (0始まり)、page は 1始まり。 */
  pages?: { input: number; page: number }[],
): Promise<MergeResponse> {
  await guardOutput("pdf", ...inputs);
  return invoke<MergeResponse>("merge_pdf", {
    request: {
      inputs,
      output: outputPath,
      pages: pages ?? null,
      layout_w: layoutW ?? null,
      layout_h: layoutH ?? null,
      layout_em: layoutEm ?? null,
      page_w_pt: pageWPt ?? null,
      page_h_pt: pageHPt ?? null,
      auto_orient: autoOrient ?? null,
    },
  });
}

// ── 画像変換 ──────────────────────────────────────────────────────────────────

export type ImageFormat = "jpeg" | "png" | "svg";

export interface ExportImagesResponse {
  ok: boolean;
  files: string[];
}

export async function exportImages(
  path: string,
  outDir: string,
  format: ImageFormat,
  dpi: number,
  quality?: number,
  namePrefix?: string,
  pages?: string, // "1-3,5" etc. undefined=全ページ
  options?: ConvertOptions,
  // 高品質アンチエイリアス(スーパーサンプリング)倍率。未指定/1以下は無効
  // (既定・従来と同一挙動)。2〜6を指定するとdpi<300のときのみ有効化される。
  supersample?: number,
): Promise<ExportImagesResponse> {
  await guardOutput("image", path);
  console.log("ExportImages", path, outDir, format, dpi, quality, namePrefix, pages);
  try {
    const res = invoke<ExportImagesResponse>("export_images", {
      path,
      outDir,
      format,
      dpi,
      quality: quality ?? null,
      namePrefix: namePrefix ?? null,
      pages: pages ?? null,
      layoutW: options?.layoutW ?? null,
      layoutH: options?.layoutH ?? null,
      layoutEm: options?.layoutEm ?? null,
      supersample: supersample ?? null,
    });
    console.log("Res:ExportImages:", res);
    return res;
  } catch (e) {
    console.error("Err: ExportImages", path, outDir, format, dpi, quality, namePrefix, pages);
    throw e;
  }
}

// ── 回転 (tauri.ts 既存の rotatePdf は PageRotation[] 形式) ──────────────────
// rotate_pdf コマンドは invoke("rotate_pdf", { request: { input, output, angle?, rotations? } })

export interface ExportImagePdfResponse {
  ok: boolean;
  output_bytes: number;
  warning?: string;
}

/// 指定ページを DPI でラスタライズして 1 つの画像 PDF に書き出す。
/// pages: "1-3,5" 形式の 1 ベース指定。undefined で全ページ。
/// outPath: 出力先フルパス (.pdf)
export async function exportImagePdf(
  path: string,
  outPath: string,
  dpi: number,
  quality: number,
  usePng: boolean,
  pages?: string,
  options?: ConvertOptions,
  // 高品質アンチエイリアス(スーパーサンプリング)倍率。未指定/1以下は無効
  // (既定・従来と同一挙動)。2〜6を指定すると dpi<300 のときのみ有効化され、
  // 細い罫線/ヘアラインの消失・フェードを緩和する(生成時間はやや増える)。
  supersample?: number,
): Promise<ExportImagePdfResponse> {
  await guardOutput("image", path);
  return invoke<ExportImagePdfResponse>("export_image_pdf", {
    path,
    outPath,
    dpi,
    quality,
    usePng,
    pages: pages ?? null,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
    supersample: supersample ?? null,
  });
}

/// 画像PDF化(フォント保持版・実験的機能)。
///
/// exportImagePdf と異なり、非テキスト要素のみを1枚の背景画像に焼き込み、
/// 前面のテキスト(Type3含む)はベクターのまま保持する。
/// GUIには通常表示されないテスト用コマンド(export_image_pdf_keep_text)。
export async function exportImagePdfKeepText(
  path: string,
  outPath: string,
  dpi: number,
  quality: number,
  usePng: boolean,
  pages?: string,
  options?: ConvertOptions,
  // exportImagePdf と同じ意味(未指定/1以下は無効・既定)。
  supersample?: number,
): Promise<ExportImagePdfResponse> {
  await guardOutput("pdf", path);
  return invoke<ExportImagePdfResponse>("export_image_pdf_keep_text", {
    path,
    outPath,
    dpi,
    quality,
    usePng,
    pages: pages ?? null,
    layoutW: options?.layoutW ?? null,
    layoutH: options?.layoutH ?? null,
    layoutEm: options?.layoutEm ?? null,
    supersample: supersample ?? null,
  });
}

// ── ファイル操作ユーティリティ ──────────────────────────────────────────────

export async function moveFile(src: string, dst: string): Promise<void> {
  return invoke("move_file", { src, dst });
}

export async function copyFile(src: string, dst: string): Promise<void> {
  return invoke("copy_file", { src, dst });
}

export async function getTempPath(name: string): Promise<string> {
  return invoke<string>("get_temp_path", { name });
}

/**
 * UUIDを付与した衝突しない一時ファイルパスを返す (`{prefix}_{uuid}.{ext}`)。
 * 固定名だと複数ウィンドウ/バッチ処理間で書き込み中のファイルが衝突しうる
 * 箇所ではこちらを使う。
 */
export async function getUniqueTempPath(prefix: string, ext: string): Promise<string> {
  return invoke<string>("get_unique_temp_path", { prefix, ext });
}

export type GsLevel = "prepress" | "printer" | "ebook";

export async function checkGsInstalled(): Promise<boolean> {
  return await invoke<boolean>("check_ghostscript_installed");
}

export async function runGsOptimize(
  gs_path: string,
  input: string,
  output: string,
  level: GsLevel,
): Promise<void> {
  await invoke("run_gs_optimize", { gs_path, input, output, levelStr: level });
}

export async function runGsPreview(
  gs_path: string,
  input: string,
  output: string,
  level: GsLevel,
): Promise<void> {
  await invoke("run_gs_preview", { gs_path, input, output, levelStr: level });
}

// ── メタデータ編集 ────────────────────────────────────────────────────────────

export interface MetadataField {
  key: string;
  value: string;
}

/** PDF のメタデータを上書き保存する。value が空文字列のフィールドは削除。 */
export async function setPdfMetadata(path: string, metadata: MetadataField[]): Promise<void> {
  await invoke("set_pdf_metadata", { path, metadata });
}

// ── GS パス管理 ───────────────────────────────────────────────────────────────

/** 指定パスが有効な GS か検証し、バージョン文字列を返す */
export async function verifyGsPath(path: string): Promise<string> {
  return invoke<string>("verify_gs_path", { path });
}

/** ファイル選択ダイアログで GS 実行ファイルを選択する */
export async function pickGsExecutable(): Promise<string | null> {
  return invokeDialog<string | null>("pick_gs_executable");
}

/** カスタムパスを含めて GS を検索する */
export async function findGsExecutable(customGsPath?: string): Promise<string | null> {
  return invoke<string | null>("find_gs_executable", {
    // Tauri は camelCase → snake_case に変換: customGsPath → custom_gs_path
    customGsPath: customGsPath || null, // 空文字は null として扱う
  });
}

/** 指定フォルダ以下で GS を自動検索する */
export async function findGsInDir(dir: string): Promise<string | null> {
  return invoke<string | null>("find_gs_in_dir", { dir });
}

/** OS のデフォルトインストール先から GS 候補を返す */
export async function suggestGsCandidates(): Promise<string[]> {
  return invoke<string[]>("suggest_gs_candidates");
}

/// Type3 フォントを使う BT ブロックを削除して無害化する（lopdf）
export async function sanitizeType3Text(
  input: string,
  output: string,
): Promise<{
  ok: boolean;
  removed: number;
  warning?: string;
}> {
  return invoke("sanitize_type3_text", {
    request: { input, output },
  }) as Promise<{ ok: boolean; removed: number; warning?: string }>;
}

// ── 画像メタデータ ────────────────────────────────────────────────────────

/** 画像ファイル（JPEG/PNG/SVG）のメタデータを読み込む */
export async function getImageMetadata(path: string): Promise<MetadataField[]> {
  const res = await invoke<{ metadata: { key: string; value: string }[] }>("get_image_metadata", {
    path,
  });
  return res.metadata.map(({ key, value }) => ({ key, value }));
}

/** 画像ファイル（JPEG/PNG/SVG）のメタデータを上書き保存する */
export async function setImageMetadata(path: string, metadata: MetadataField[]): Promise<void> {
  await invoke("set_image_metadata", { path, metadata });
}

// ── 描画エンジン (MuPDF / hayro) ────────────────────────────────────────────

export interface RenderEngineInfo {
  /** このビルドで選べるエンジン。hayro feature 無しなら ["mupdf"] のみ */
  available: string[];
  /** コアが現在使う既定エンジン */
  current: string;
}

export async function getRenderEngineInfo(): Promise<RenderEngineInfo> {
  return invoke<RenderEngineInfo>("get_render_engine_info");
}

/** プロセス全体の既定の描画エンジンを設定する ("mupdf" | "auto" | "hayro") */
export async function setRenderEngineCore(engine: string): Promise<void> {
  await invoke<void>("set_render_engine", { engine });
}

// ── hayro の細線・文字の太らせ補正 ─────────────────────────────────────────

export interface HayroStrokeInfo {
  /** "on" (推奨値) | "off" (太らせない) | "custom" */
  mode: string;
  /** 現在有効な画素幅 (パス / テキスト) */
  path: number;
  text: number;
  /** 「オン」の画素幅 (パス / テキスト) */
  recommended_path: number;
  recommended_text: number;
}

export async function getHayroStrokeInfo(): Promise<HayroStrokeInfo> {
  return invoke<HayroStrokeInfo>("get_hayro_stroke_info");
}

/** hayro の太らせ補正を設定する ("on" | "off" | "<パス>,<テキスト>" (画素幅)) */
export async function setHayroStrokeCore(spec: string): Promise<void> {
  await invoke<void>("set_hayro_stroke", { spec });
}

// ── hayro 描画結果の JPEG エンコード設定 ───────────────────────────────────

export interface HayroJpegInfo {
  /** 色差サブサンプリング: 444 | 422 | 420 */
  subsampling: number;
  /** トレリス量子化 (ビューワーの描画では、この設定にかかわらず使わない) */
  trellis: boolean;
}

export async function getHayroJpegInfo(): Promise<HayroJpegInfo> {
  return invoke<HayroJpegInfo>("get_hayro_jpeg_info");
}

/** JPEG エンコード設定を変更する ("<サブサンプリング>[,trellis]"。例: "444" / "420,trellis") */
export async function setHayroJpegCore(spec: string): Promise<void> {
  await invoke<void>("set_hayro_jpeg", { spec });
}

// ── PDF 操作エンジン (lopdf / MuPDF) ────────────────────────────────────────

export interface BackendInfo {
  available: string[];
  current: string;
}

export async function getBackendInfo(): Promise<BackendInfo> {
  return invoke<BackendInfo>("get_backend_info");
}

/** PDF 操作の実装エンジンを設定する ("auto" | "mupdf" | "lopdf") */
export async function setPdfBackendCore(backend: string): Promise<void> {
  await invoke<void>("set_pdf_backend", { backend });
}

// ── 補正 (文字コードが GID の CID キー付き CFF フォントの charset と、行列が壊れたグラデーションを直す) ──

// ── MuPDF 実装のテキスト保持版の、覆い層の出力方式 ────────────────────────────

export interface KeepTextModeInfo {
  /** "classic" | "vector" */
  current: string;
}

export async function getKeepTextModeInfo(): Promise<KeepTextModeInfo> {
  return invoke<KeepTextModeInfo>("get_keeptext_mode_info");
}

/** テキスト保持版の覆い層の出力方式を設定する ("classic" | "vector") */
export async function setKeepTextModeCore(mode: string): Promise<void> {
  await invoke<void>("set_keeptext_mode", { mode });
}

/** 出力の種類: "pdf" = フォントを持ち込む PDF の出力、"image" = 画像 (画像 PDF を含む) の出力 */
export type OutputGuardKind = "pdf" | "image";

let outputGuard: ((kind: OutputGuardKind, paths: string[]) => Promise<void>) | null = null;
let infoHook: ((path: string) => void) | null = null;

/**
 * 出力を作る前に呼ばれる確認 (lib/gidFixGuard.ts が登録する)。補正がオフで、補正が必要なファイルを
 * 出力するときに、ユーザーに確認する。キャンセルされたら、例外を投げて出力を止める。
 */
export function setOutputGuard(
  fn: ((kind: OutputGuardKind, paths: string[]) => Promise<void>) | null,
): void {
  outputGuard = fn;
}

/** ファイル情報を読んだときに呼ばれる (補正がオフのとき、補正が必要なファイルを通知する) */
export function setInfoHook(fn: ((path: string) => void) | null): void {
  infoHook = fn;
}

async function guardOutput(kind: OutputGuardKind, ...paths: string[]): Promise<void> {
  if (outputGuard) await outputGuard(kind, paths);
}

/** 補正が必要なものの数 (GID のフォント + 壊れたグラデーション。補正のオン・オフにかかわらず数える)。PDF でない・読めないときは 0 */
export async function getGidFixNeed(path: string): Promise<number> {
  try {
    const r = await invoke<{ count?: number }>("get_gid_fix_need", { path });
    return r.count ?? 0;
  } catch {
    return 0;
  }
}

export interface GidFixInfo {
  /** "on" | "off" */
  current: string;
}

export async function getGidFixInfo(): Promise<GidFixInfo> {
  return invoke<GidFixInfo>("get_gid_fix_info");
}

/** GID 補正のオン・オフを設定する ("on" | "off") */
export async function setGidFixCore(mode: string): Promise<void> {
  await invoke<void>("set_gid_fix", { mode });
}
