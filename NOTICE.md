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
