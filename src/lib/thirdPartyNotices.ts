// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/lib/thirdPartyNotices.ts
// About 画面に表示する、サードパーティの著作権表示。
// 依存クレートのライセンスは public/third-party-licenses.txt (cargo-about から生成) にある。
// ここには、クレートに含まれるデータ (フォント・CMap など) と、ソースに取り込んだ
// データのうち、著作権表示が必要なものを載せる。NOTICE.md と内容をそろえること。

export interface ThirdPartyNotice {
  id: string;
  /** 表示名 */
  name: string;
  /** SPDX 形式のライセンス名 */
  license: string;
  /** どこで使っているか */
  usedBy: string;
  url?: string;
  /** 著作権表示・ライセンス本文 */
  text: string;
}

export const THIRD_PARTY_NOTICES: ThirdPartyNotice[] = [
  {
    id: "foxit-pdfium",
    name: "Foxit fonts (from PDFium)",
    license: "BSD-3-Clause",
    usedBy: "hayro-font (standard font substitutes)",
    url: "https://pdfium.googlesource.com/pdfium/",
    text: 'Copyright 2014 PDFium Authors. All rights reserved.\nOriginal code copyright 2014 Foxit Software Inc. http://www.foxitsoftware.com\n\nRedistribution and use in source and binary forms, with or without\nmodification, are permitted provided that the following conditions are\nmet:\n\n   * Redistributions of source code must retain the above copyright\nnotice, this list of conditions and the following disclaimer.\n   * Redistributions in binary form must reproduce the above\ncopyright notice, this list of conditions and the following disclaimer\nin the documentation and/or other materials provided with the\ndistribution.\n   * Neither the name of Google Inc. nor the names of its\ncontributors may be used to endorse or promote products derived from\nthis software without specific prior written permission.\n\nTHIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS\n"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT\nLIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR\nA PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT\nOWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,\nSPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT\nLIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,\nDATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY\nTHEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT\n(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE\nOF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.',
  },
  {
    id: "adobe-cmap",
    name: "Adobe CMap resources",
    license: "BSD-3-Clause",
    usedBy: "hayro-cmap (predefined CMaps and character collections)",
    url: "https://github.com/adobe-type-tools/cmap-resources",
    text: 'Copyright 1990-2023 Adobe. All rights reserved.\n\nRedistribution and use in source and binary forms, with or without\nmodification, are permitted provided that the following conditions are\nmet:\n\nRedistributions of source code must retain the above copyright notice,\nthis list of conditions and the following disclaimer.\n\nRedistributions in binary form must reproduce the above copyright\nnotice, this list of conditions and the following disclaimer in the\ndocumentation and/or other materials provided with the distribution.\n\nNeither the name of Adobe nor the names of its contributors may be\nused to endorse or promote products derived from this software without\nspecific prior written permission.\n\nTHIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS\n"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT\nLIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR\nA PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT\nHOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,\nSPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT\nLIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,\nDATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY\nTHEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT\n(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE\nOF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.',
  },
  {
    id: "adobe-afm",
    name: "Adobe Core 14 AFM font metrics (via ReportLab)",
    license: "Adobe copyright notice / BSD (ReportLab)",
    usedBy: "pdf-kozou-core: std14_widths.rs",
    url: "https://www.reportlab.com/",
    text:
      "The glyph width tables of the standard 14 fonts are derived from the Adobe Core 14 AFM files,\n" +
      "taken from ReportLab (pdfbase/_fontdata*.py).\n\n" +
      "Core 14 AFM: Copyright (c) Adobe Systems Incorporated. All rights reserved.",
  },
  {
    id: "adobe-agl",
    name: "Adobe Glyph List",
    license: "BSD-3-Clause",
    usedBy: "pdf-kozou-core: tounicode_lopdf.rs (glyph name to Unicode)",
    url: "https://github.com/adobe-type-tools/agl-aglfn",
    text: "A part of the Adobe Glyph List is used. Copyright (c) Adobe. See the URL above for the license text.",
  },
  {
    id: "cgats-icc",
    name: "CGATS001Compat-v2-micro.icc / LAB.icc",
    license: "CC0-1.0",
    usedBy: "hayro-interpret (ICC profiles)",
    url: "https://creativecommons.org/publicdomain/zero/1.0/",
    text: "Dedicated to the public domain under CC0 1.0 Universal. No attribution is required.",
  },
  {
    id: "mpl-crates",
    name: "Mozilla Public License 2.0 crates",
    license: "MPL-2.0",
    usedBy:
      "cssparser, cssparser-macros, selectors, dtoa-short, option-ext (dependencies of Tauri)",
    url: "https://www.mozilla.org/MPL/2.0/",
    text:
      "These crates are used unmodified, as libraries. The source code of each crate is available\n" +
      "from its repository, listed in the Cargo.lock of this project and at https://crates.io/.\n" +
      "The full text of the license is included in the list of all Rust crate licenses.",
  },
];
