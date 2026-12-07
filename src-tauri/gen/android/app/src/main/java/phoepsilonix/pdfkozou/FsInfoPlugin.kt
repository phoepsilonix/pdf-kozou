// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------
//
// FsInfoPlugin.kt
//
// SAF (Storage Access Framework) が返す content:// URI から、元のファイル名
// (日本語等の Unicode を含む) を取得するための最小限のネイティブプラグイン。
//
// なぜ必要か:
//   content:// URI の末尾セグメント(ドキュメントID)は、プロバイダによって
//   フォーマットが異なる。ExternalStorageProvider (例: 「ダウンロード」の
//   一部の実装) はパスをそのまま含む ID を返すが、MediaStore 由来の
//   ドキュメントプロバイダ (Google フォト等) は "msf:1000000123" のような
//   完全に不透明な ID を返すことがあり、この場合 URI をいくら
//   percent-decode してもファイル名は復元できない。
//
//   正しいファイル名を得る唯一の方法は、Android の ContentResolver に
//   OpenableColumns.DISPLAY_NAME を問い合わせること
//   (ContentResolver は Cursor 越しに通常の Kotlin String を返すため、
//   日本語を含む任意の Unicode ファイル名も正しく取得できる)。

package phoepsilonix.pdfkozou

import android.content.ContentUris
import android.net.Uri
import android.os.Build
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class GetDisplayNameArgs {
  lateinit var uri: String
}

@TauriPlugin
class FsInfoPlugin(private val activity: android.app.Activity) : Plugin(activity) {

  // 元ファイルの更新日時 (DocumentsContract.Document.COLUMN_LAST_MODIFIED、
  // UNIX エポックからのミリ秒)。SAF のドキュメントプロバイダが提供しない場合
  // (列が無い・null・0)は lastModified を返さず、Rust 側は取得できなかった
  // ものとして扱う(取り込んだ一時ファイルの更新日時=取り込み時刻のまま)。
  @Command
  fun getLastModified(invoke: Invoke) {
    try {
      val args = invoke.parseArgs(GetDisplayNameArgs::class.java)
      val uri = Uri.parse(args.uri)

      var lastModified: Long? = null
      val projection = arrayOf(DocumentsContract.Document.COLUMN_LAST_MODIFIED)
      val cursor = activity.contentResolver.query(uri, projection, null, null, null)
      cursor?.use {
        if (it.moveToFirst()) {
          val idx = it.getColumnIndex(DocumentsContract.Document.COLUMN_LAST_MODIFIED)
          if (idx >= 0 && !it.isNull(idx)) {
            val v = it.getLong(idx)
            if (v > 0) lastModified = v
          }
        }
      }

      val result = JSObject()
      result.put("lastModified", lastModified)
      invoke.resolve(result)
    } catch (ex: Exception) {
      invoke.reject(ex.message ?: "failed to query last modified")
    }
  }

  // 選んだファイルの「場所」(フォルダ込みのパス)を MediaStore から調べる。
  //
  // 「ダウンロード」「メディア」の提供元は、URI のドキュメントID が
  // "msf:1000000123" のような不透明な数字で、URI だけでは場所が分からない。
  // これらは中身が MediaStore の行なので、MediaStore の RELATIVE_PATH
  // (例: "Download/請求書/") と DISPLAY_NAME から場所を組み立てる。
  //
  // 結果: path = "/Download/請求書/a.pdf" (内蔵ストレージ) /
  //       "[ボリューム名] /Download/..." (SDカード等)。
  // 分からなかったとき(Android 10 未満・対象外の提供元・権限がない等)は path を返さず、
  // 理由を reason に入れる(Rust 側が診断ログに残す)。呼び出し元は場所の表示を
  // 諦めるだけで、取り込み自体には影響しない。
  @Command
  fun getMediaLocation(invoke: Invoke) {
    val result = JSObject()
    // RELATIVE_PATH / VOLUME_NAME は API 29 (Android 10) 以降のみ。
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
      result.put("reason", "Android 10 未満は未対応")
      invoke.resolve(result)
      return
    }

    try {
      val args = invoke.parseArgs(GetDisplayNameArgs::class.java)
      val uri = Uri.parse(args.uri)
      val authority = uri.authority
      if (authority != "com.android.providers.downloads.documents" &&
        authority != "com.android.providers.media.documents"
      ) {
        result.put("reason", "対象外の提供元: $authority")
        invoke.resolve(result)
        return
      }

      // ドキュメント URI → MediaStore の URI。
      //   Android 12 以降: MediaStore.getMediaUri (この変換のための公式 API)
      //   Android 10/11  : ドキュメントID の数字部分から Files テーブルの URI を作る
      var mediaUri: Uri? = null
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        mediaUri = MediaStore.getMediaUri(activity, uri)
      } else {
        val id = DocumentsContract.getDocumentId(uri).substringAfterLast(':').toLongOrNull()
        if (id != null) {
          mediaUri = ContentUris.withAppendedId(MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL), id)
        }
      }
      if (mediaUri == null) {
        result.put("reason", "MediaStore の URI に変換できない")
        invoke.resolve(result)
        return
      }

      val projection = arrayOf(
        MediaStore.MediaColumns.RELATIVE_PATH,
        MediaStore.MediaColumns.DISPLAY_NAME,
        MediaStore.MediaColumns.VOLUME_NAME,
      )
      var relativePath: String? = null
      var displayName: String? = null
      var volumeName: String? = null
      var found = false
      activity.contentResolver.query(mediaUri, projection, null, null, null)?.use { c ->
        if (c.moveToFirst()) {
          found = true
          relativePath = c.getString(0)
          displayName = c.getString(1)
          volumeName = c.getString(2)
        }
      }

      val rel = relativePath
      val name = displayName
      val volume = volumeName
      if (!found) {
        result.put("reason", "MediaStore に該当する行が無い")
      } else if (rel.isNullOrEmpty() || name.isNullOrEmpty()) {
        result.put("reason", "相対パスまたは名前が空")
      } else {
        // RELATIVE_PATH は "Download/請求書/" のように末尾が / で終わる。
        val location = "/$rel$name"
        result.put(
          "path",
          if (volume == null || volume == MediaStore.VOLUME_EXTERNAL_PRIMARY) location else "[$volume] $location",
        )
      }
      invoke.resolve(result)
    } catch (ex: Exception) {
      // SecurityException (権限がない) など。場所の表示を諦めるだけなので、
      // reject ではなく理由を返し、Rust 側が診断ログに残せるようにする。
      result.put("reason", "${ex.javaClass.simpleName}: ${ex.message}")
      invoke.resolve(result)
    }
  }

  @Command
  fun getDisplayName(invoke: Invoke) {
    try {
      val args = invoke.parseArgs(GetDisplayNameArgs::class.java)
      val uri = Uri.parse(args.uri)

      var name: String? = null
      val projection = arrayOf(OpenableColumns.DISPLAY_NAME)
      val cursor = activity.contentResolver.query(uri, projection, null, null, null)
      cursor?.use {
        if (it.moveToFirst()) {
          val idx = it.getColumnIndex(OpenableColumns.DISPLAY_NAME)
          if (idx >= 0) {
            name = it.getString(idx)
          }
        }
      }

      val result = JSObject()
      result.put("name", name)
      invoke.resolve(result)
    } catch (ex: Exception) {
      // 呼び出し元 (Rust) はこれを「取得できなかった」として扱い、
      // 従来の URI ベースの推測にフォールバックする。
      invoke.reject(ex.message ?: "failed to query display name")
    }
  }
}
