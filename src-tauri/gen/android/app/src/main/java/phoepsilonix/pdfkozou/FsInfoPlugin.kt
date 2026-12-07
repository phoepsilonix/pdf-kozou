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

  // 選んだファイルの「場所」(フォルダ込みのパス)を調べる。
  //
  // 「ダウンロード」「メディア」の提供元は、URI のドキュメントID が
  // "msf:1000000123" のような不透明な数字で、URI だけでは場所が分からない。
  // 提供元とアプリの権限によって通る方法が違うため、次の方法を順に試し、
  // 場所が分かった時点で止める(どの方法がどう失敗したかは reason に残し、
  // Rust 側が診断ログへ出す)。
  //   1. MediaStore.getMediaUri (Android 12 以降。提供元によっては未対応)
  //   2. ドキュメント URI 自身への問い合わせ (提供元が相対パス等の列を持つ場合)
  //   3. DocumentsContract.findDocumentPath で親フォルダをたどり、名前を問い合わせる
  //   4. ドキュメントID の数字から MediaStore を直接引く (権限がなく通らないことが多い)
  //
  // 結果: path = "/Download/請求書/a.pdf" (内蔵ストレージ) /
  //       "[ボリューム名] /Download/..." (SDカード等)。
  // 分からなかったときは path を返さず reason だけを返す。呼び出し元は場所の表示を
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

    val reasons = mutableListOf<String>()
    reasons.add("SDK=${Build.VERSION.SDK_INT}")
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

      var location: String? = null

      // 1. MediaStore.getMediaUri
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        try {
          val mediaUri = MediaStore.getMediaUri(activity, uri)
          if (mediaUri == null) {
            reasons.add("1:変換できない")
          } else {
            location = locationFromMediaStore(mediaUri, reasons, "1")
          }
        } catch (e: Exception) {
          reasons.add("1:${e.javaClass.simpleName}: ${e.message}")
        }
      } else {
        reasons.add("1:Android 12 未満")
      }

      // 2. ドキュメント URI 自身への問い合わせ
      if (location == null) {
        try {
          location = locationFromDocumentColumns(uri, reasons)
        } catch (e: Exception) {
          reasons.add("2:${e.javaClass.simpleName}: ${e.message}")
        }
      }

      // 3. findDocumentPath で親フォルダをたどる
      if (location == null) {
        try {
          location = locationFromDocumentPath(uri, authority, reasons)
        } catch (e: Exception) {
          reasons.add("3:${e.javaClass.simpleName}: ${e.message}")
        }
      }

      // 4. ドキュメントID の数字から MediaStore を直接引く
      if (location == null) {
        try {
          val id = DocumentsContract.getDocumentId(uri).substringAfterLast(':').toLongOrNull()
          if (id == null) {
            reasons.add("4:ID が数字でない")
          } else {
            val mediaUri = ContentUris.withAppendedId(MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL), id)
            location = locationFromMediaStore(mediaUri, reasons, "4")
          }
        } catch (e: Exception) {
          reasons.add("4:${e.javaClass.simpleName}: ${e.message}")
        }
      }

      if (location != null) {
        result.put("path", location)
      }
      result.put("reason", reasons.joinToString(" | "))
      invoke.resolve(result)
    } catch (ex: Exception) {
      // 場所の表示を諦めるだけなので、reject ではなく理由を返し、
      // Rust 側が診断ログに残せるようにする。
      reasons.add("${ex.javaClass.simpleName}: ${ex.message}")
      result.put("reason", reasons.joinToString(" | "))
      invoke.resolve(result)
    }
  }

  // MediaStore の行から RELATIVE_PATH + DISPLAY_NAME を読んで場所にする。
  // 行が無い・権限がない場合は null (理由を reasons へ)。
  @androidx.annotation.RequiresApi(Build.VERSION_CODES.Q)
  private fun locationFromMediaStore(mediaUri: Uri, reasons: MutableList<String>, tag: String): String? {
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
      reasons.add("$tag:MediaStore に該当する行が無い")
      return null
    }
    if (rel.isNullOrEmpty() || name.isNullOrEmpty()) {
      reasons.add("$tag:相対パスまたは名前が空")
      return null
    }
    // RELATIVE_PATH は "Download/請求書/" のように末尾が / で終わる。
    val location = "/$rel$name"
    return if (volume == null || volume == MediaStore.VOLUME_EXTERNAL_PRIMARY) location else "[$volume] $location"
  }

  // ドキュメント URI 自身に問い合わせ、提供元が返す列から場所を探す。
  // 返ってきた列の名前は reasons に残す(提供元が何を教えてくれるかを実機で確かめるため)。
  private fun locationFromDocumentColumns(uri: Uri, reasons: MutableList<String>): String? {
    var location: String? = null
    activity.contentResolver.query(uri, null, null, null, null)?.use { c ->
      if (!c.moveToFirst()) {
        reasons.add("2:結果が空")
        return@use
      }
      reasons.add("2:列=" + c.columnNames.joinToString(","))
      // 場所そのものを持つ列があれば使う(名前は提供元・版によって違う)。
      for (col in arrayOf("relative_path", "_data")) {
        val idx = c.getColumnIndex(col)
        if (idx >= 0 && !c.isNull(idx)) {
          val v = c.getString(idx)
          if (!v.isNullOrEmpty()) {
            val nameIdx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            val name = if (nameIdx >= 0) c.getString(nameIdx) else null
            // _data は実パス (/storage/emulated/0/...)。relative_path は末尾が / のフォルダ。
            location = if (col == "_data") v else if (name != null) "/$v$name" else null
            break
          }
        }
      }
      if (location == null) {
        val sIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_SUMMARY)
        if (sIdx >= 0 && !c.isNull(sIdx)) reasons.add("2:summary=" + c.getString(sIdx))
      }
    }
    return location
  }

  // findDocumentPath で、ルートからこのファイルまでのドキュメントID の並びを得て、
  // 親フォルダそれぞれの名前を問い合わせて場所を組み立てる。
  // 親フォルダへの問い合わせはアクセス権がなく失敗することがある(その場合は null)。
  @androidx.annotation.RequiresApi(Build.VERSION_CODES.Q)
  private fun locationFromDocumentPath(uri: Uri, authority: String, reasons: MutableList<String>): String? {
    val docPath = DocumentsContract.findDocumentPath(activity.contentResolver, uri)
    if (docPath == null) {
      reasons.add("3:findDocumentPath が null")
      return null
    }
    val ids = docPath.path
    reasons.add("3:root=${docPath.rootId} ids=$ids")
    if (ids.isEmpty()) return null

    val names = mutableListOf<String>()
    for (id in ids) {
      val docUri = DocumentsContract.buildDocumentUri(authority, id)
      var name: String? = null
      try {
        activity.contentResolver.query(docUri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
          if (c.moveToFirst()) name = c.getString(0)
        }
      } catch (e: Exception) {
        reasons.add("3:名前の問い合わせ失敗 $id ${e.javaClass.simpleName}")
        return null
      }
      val n = name
      if (n.isNullOrEmpty()) {
        reasons.add("3:名前が取れない $id")
        return null
      }
      names.add(n)
    }
    return "/" + names.joinToString("/")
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
