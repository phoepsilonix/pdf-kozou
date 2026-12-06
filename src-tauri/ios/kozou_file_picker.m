// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// iOS: PDF などを開くためのドキュメントピッカー(元の場所を保ったまま選ぶ版)。
//
// tauri-plugin-dialog のピッカーは、選んだファイルをアプリの一時領域
// (tmp/<bundle>-Inbox/) へコピーした後のパスしか返さないため、元の場所
// (iCloud Drive のどのフォルダか等)が分からず、重複判定にもビューワの場所表示にも
// 使えなかった。ここでは `asCopy:NO` で選び、security-scoped URL から次を行う。
//
//   1. startAccessingSecurityScopedResource でアクセスを開始
//   2. NSFileCoordinator 経由で読む (iCloud 上の未ダウンロードのファイルは、ここで
//      ダウンロードされる)
//   3. アプリの一時ディレクトリ配下の import_<UUID>/<元のファイル名> へコピー
//      (MuPDF は実パスが必要。更新日時は元ファイルのものを引き継ぐ)
//   4. アクセスを解放 (アクセスを保持し続けない)
//
// 元の URL(file://...)は結果に含めて返し、Rust 側が「一時コピー → 元URL」として
// 覚える。Rust 側は src/platform/ios_file.rs。
// フォルダ選択 (kozou_folder_picker.m) と同様、build.rs が `cc` でコンパイルする。

#import <UIKit/UIKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

// status: 0=選択された / 1=キャンセル / 2=エラー。
// json は UTF-8 の JSON 文字列(呼び出し中のみ有効。Rust 側で即コピーすること)。
//   status 0: {"files": [{"path": "...", "name": "...", "uri": "file://..."}]}
//   status 2: {"error": "..."}
// callback はメインスレッドとは限らないスレッドから1回だけ呼ばれる。
typedef void (*KozouFilePickerCallback)(void *ctx, int32_t status, const char *json);

@interface KozouFilePickerDelegate : NSObject <UIDocumentPickerDelegate>
@property(nonatomic, assign) void *ctx;
@property(nonatomic, assign) KozouFilePickerCallback callback;
@property(nonatomic, copy) NSString *destRoot;
@end

// ピッカー表示中にデリゲートが解放されないよう保持する。
static KozouFilePickerDelegate *gFileDelegate = nil;

static void KozouFileFinish(KozouFilePickerDelegate *delegate, int32_t status,
                            NSDictionary *payload) {
  NSData *data = [NSJSONSerialization dataWithJSONObject:payload options:0 error:nil];
  NSString *text = data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : nil;
  delegate.callback(delegate.ctx, status, (text ?: @"{}").UTF8String);
}

// 1つの security-scoped URL を、一時ディレクトリへコピーする。
// 成功時は {path, name, uri}、失敗時は nil (errOut にメッセージ)。
static NSDictionary *KozouImportURL(NSURL *url, NSString *destRoot, NSString **errOut) {
  BOOL scoped = [url startAccessingSecurityScopedResource];
  __block NSDictionary *result = nil;
  __block NSString *err = nil;

  NSFileCoordinator *coordinator = [[NSFileCoordinator alloc] initWithFilePresenter:nil];
  NSError *coordError = nil;
  [coordinator
      coordinateReadingItemAtURL:url
                         options:0
                           error:&coordError
                      byAccessor:^(NSURL *readURL) {
                        NSFileManager *fm = NSFileManager.defaultManager;
                        NSString *name = readURL.lastPathComponent;
                        NSString *dir = [destRoot
                            stringByAppendingPathComponent:
                                [NSString stringWithFormat:@"import_%@",
                                                           NSUUID.UUID.UUIDString]];
                        NSError *e = nil;
                        if (![fm createDirectoryAtPath:dir
                                withIntermediateDirectories:YES
                                                 attributes:nil
                                                      error:&e]) {
                          err = [NSString stringWithFormat:@"一時フォルダを作れません: %@",
                                                           e.localizedDescription];
                          return;
                        }
                        NSString *dest = [dir stringByAppendingPathComponent:name];
                        if (![fm copyItemAtURL:readURL
                                         toURL:[NSURL fileURLWithPath:dest]
                                         error:&e]) {
                          err = [NSString stringWithFormat:@"%@ を読み込めません: %@", name,
                                                           e.localizedDescription];
                          return;
                        }
                        // 更新日時は元のファイルのものを引き継ぐ(取れなければコピー時刻のまま)。
                        NSDate *modified = [fm attributesOfItemAtPath:readURL.path
                                                                error:nil][NSFileModificationDate];
                        if (modified != nil) {
                          [fm setAttributes:@{NSFileModificationDate : modified}
                               ofItemAtPath:dest
                                      error:nil];
                        }
                        result = @{
                          @"path" : dest,
                          @"name" : name,
                          @"uri" : url.absoluteString ?: @"",
                        };
                      }];
  if (scoped) {
    [url stopAccessingSecurityScopedResource];
  }
  if (result == nil && err == nil) {
    err = [NSString stringWithFormat:@"%@ にアクセスできません: %@", url.lastPathComponent,
                                     coordError.localizedDescription ?: @"不明なエラー"];
  }
  if (errOut != NULL) {
    *errOut = err;
  }
  return result;
}

@implementation KozouFilePickerDelegate

- (void)documentPicker:(UIDocumentPickerViewController *)controller
    didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
  KozouFilePickerDelegate *delegate = self;
  gFileDelegate = nil;
  if (urls.count == 0) {
    KozouFileFinish(delegate, 1, @{});
    return;
  }
  // iCloud のダウンロード待ちやコピーでメインスレッドを塞がないよう、別スレッドで行う。
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    NSMutableArray *files = [NSMutableArray array];
    for (NSURL *url in urls) {
      NSString *err = nil;
      NSDictionary *one = KozouImportURL(url, delegate.destRoot, &err);
      if (one == nil) {
        KozouFileFinish(delegate, 2, @{@"error" : err ?: @"ファイルを読み込めませんでした"});
        return;
      }
      [files addObject:one];
    }
    KozouFileFinish(delegate, 0, @{@"files" : files});
  });
}

- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)controller {
  KozouFilePickerDelegate *delegate = self;
  gFileDelegate = nil;
  KozouFileFinish(delegate, 1, @{});
}

@end

// 最前面の ViewController を取得する(モーダル表示中ならその上に重ねる)。
static UIViewController *KozouFileTopViewController(void) {
  UIWindow *window = nil;
  for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
    if (![scene isKindOfClass:[UIWindowScene class]]) {
      continue;
    }
    UIWindowScene *windowScene = (UIWindowScene *)scene;
    for (UIWindow *w in windowScene.windows) {
      if (w.isKeyWindow) {
        window = w;
        break;
      }
    }
    if (window == nil) {
      window = windowScene.windows.firstObject;
    }
    if (window != nil) {
      break;
    }
  }
  UIViewController *top = window.rootViewController;
  while (top.presentedViewController != nil) {
    top = top.presentedViewController;
  }
  return top;
}

// ファイル選択ピッカーを表示する。結果は callback で通知する(1回だけ)。
// 任意のスレッドから呼べる。
// multiple: 0 なら1件だけ、それ以外は複数選択。
// extensions: 選べる拡張子のカンマ区切り(例 "pdf,epub")。NULL/空なら制限なし。
// dest_root: コピー先の親ディレクトリの絶対パス(アプリの一時ディレクトリ)。
void kozou_ios_pick_files(void *ctx, KozouFilePickerCallback callback, int32_t multiple,
                          const char *extensions, const char *dest_root) {
  NSString *exts = (extensions != NULL) ? [NSString stringWithUTF8String:extensions] : @"";
  NSString *root = (dest_root != NULL) ? [NSString stringWithUTF8String:dest_root] : @"";
  dispatch_async(dispatch_get_main_queue(), ^{
    UIViewController *presenter = KozouFileTopViewController();
    if (presenter == nil || root.length == 0) {
      callback(ctx, 2, "{\"error\":\"表示可能な画面が見つかりません\"}");
      return;
    }
    NSMutableArray<UTType *> *types = [NSMutableArray array];
    for (NSString *ext in [exts componentsSeparatedByString:@","]) {
      if (ext.length == 0) {
        continue;
      }
      UTType *type = [UTType typeWithFilenameExtension:ext];
      if (type != nil && ![types containsObject:type]) {
        [types addObject:type];
      }
    }
    if (types.count == 0) {
      [types addObject:UTTypeData];
    }
    // asCopy:NO → 元の場所を指す security-scoped URL が得られる。
    UIDocumentPickerViewController *picker =
        [[UIDocumentPickerViewController alloc] initForOpeningContentTypes:types asCopy:NO];
    picker.allowsMultipleSelection = (multiple != 0);
    KozouFilePickerDelegate *delegate = [[KozouFilePickerDelegate alloc] init];
    delegate.ctx = ctx;
    delegate.callback = callback;
    delegate.destRoot = root;
    gFileDelegate = delegate;
    picker.delegate = delegate;
    picker.modalPresentationStyle = UIModalPresentationFullScreen;
    [presenter presentViewController:picker animated:YES completion:nil];
  });
}
