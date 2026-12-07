package phoepsilonix.pdfkozou

import android.content.Intent
import android.os.Bundle
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // 「アプリで開く(Open with)」「共有(Share)」経由でのコールドスタート。
    PendingFilesPlugin.handleIntent(intent)
  }

  // WebView は、OS の「フォントサイズ」設定に合わせて、ページの文字を既定で拡大する
  // (textZoom がその倍率)。iPhone の WKWebView は同じ設定に追従しないため、Android だけ
  // 文字が大きく見えていた。表示の大きさはアプリ側の「表示サイズ」設定 (80〜200%) で
  // 変えられるので、WebView の拡大は 100% に固定して、iPhone と同じ大きさにそろえる。
  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    webView.settings.textZoom = 100
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    // launchMode="singleTask" のため、既に起動中のインスタンスへ
    // 新しい共有/Open with が来た場合はこちらが呼ばれる。
    setIntent(intent)
    PendingFilesPlugin.handleIntent(intent)
  }
}
