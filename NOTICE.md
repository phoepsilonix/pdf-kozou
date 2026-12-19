# PDF小僧 ライセンス情報

## 本ソフトウェア（PDF小僧）

Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
Licensed under the GNU Affero General Public License v3.0 (AGPL-3.0)  
Full license: AGPL-3.0-or-later.txt

本アプリはlopdfとhayroを基盤とし、Tauriなどで構築されています。  
すべてのソースコードはGitHubで公開しています。

## 主なサードパーティライブラリ

- **lopdf**  
  License: MIT  
  https://github.com/J-F-Liu/lopdf

- **hayro**  
  Copyright (C) the hayro contributors  
  License: MIT or Apache-2.0 (dual)  
  https://github.com/LaurenzV/hayro  
  （描画・文字取得の改修を加えたフォークを使用しています）

- **Tauri**  
  Copyright (C) Tauri Contributors  
  License: MIT or Apache-2.0 (dual)  
  https://github.com/tauri-apps/tauri

- その他すべての依存クレート  
  （cargo tree -f "{p} {l}" で一覧取得し、以下に記載 or 別ファイルで全ライセンステキストをbundle）
  例: serde (MIT/Apache-2.0), tokio (MIT), etc.

詳細な全依存ライセンスは THIRD-PARTY.ymlを参照してください。

## ライブラリに含まれるデータ・コードのライセンス

依存クレートに、プログラム以外のデータ（フォント、CMap、ICC プロファイル）が組み込まれています。
これらのライセンス表示は、バイナリを配布するときに、次のとおり併せて示します。

### hayro-font — 標準 14 フォントの代替フォント (Foxit, PDFium 由来)

hayro-font に埋め込まれた `Foxit*.pfb` は、PDFium から取り出されたものです。

```
Copyright 2014 PDFium Authors. All rights reserved.
Original code copyright 2014 Foxit Software Inc. http://www.foxitsoftware.com

Copyright 2014 PDFium Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### hayro-cmap — Adobe の CMap リソース

```
Copyright 1990-2023 Adobe. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

Redistributions of source code must retain the above copyright notice,
this list of conditions and the following disclaimer.

Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

Neither the name of Adobe nor the names of its contributors may be
used to endorse or promote products derived from this software without
specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### hayro-interpret — CGATS001Compat-v2-micro.icc / LAB.icc

CC0 1.0 Universal (パブリックドメイン相当)。表示の義務はありません。

### 標準 14 フォントの文字幅表と Adobe Glyph List

- `pdf-kozou-core/src/std14_widths.rs` の幅表は、Adobe Core 14 AFM の値を、ReportLab (BSD) の
  `pdfbase/_fontdata*.py` から機械的に書き出したものです。
  Core 14 AFM: Copyright (c) Adobe Systems Incorporated. ReportLab: https://www.reportlab.com/
- `pdf-kozou-core/src/tounicode_lopdf.rs` のグリフ名の表は、Adobe Glyph List (BSD-3-Clause,
  https://github.com/adobe-type-tools/agl-aglfn) の一部です。

### Mozilla Public License 2.0 のクレート

Tauri が依存する次のクレートは MPL-2.0 です (ファイル単位のコピーレフト)。本アプリは、これらを
改変せずに、クレートとして使っています。ソースコードは、各クレートの配布元から入手できます。

`cssparser`、`cssparser-macros`、`selectors`、`dtoa-short`、`option-ext`
(MPL-2.0: https://www.mozilla.org/MPL/2.0/)

### 外部プログラム (同梱していません)

**Ghostscript** (AGPL-3.0, Artifex Software, Inc.) は、本アプリには含まれません。
別にインストールしたものを、別のプロセスとして呼び出す任意の外部エンジンです。
ライセンスは Ghostscript のものに従います。
