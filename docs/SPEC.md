# Plume — 技術規格（SPEC）

## 系統架構

```mermaid
flowchart TB
    subgraph WebView["WebView 前端（Vanilla TS，無框架）"]
        direction LR
        main["main.ts<br/>組裝 + 快捷鍵"]
        editor["editor.ts<br/>CM6 EditorView"]
        renderer["renderer.ts<br/>render(md) → safe HTML"]
        preview["preview.ts<br/>innerHTML 更新<br/>同步捲動 / 連結攔截"]
        file["file.ts<br/>open / save / saveAs / exportHtml<br/>DocState（path / dirty）"]
        recent["recent.ts<br/>最近檔案清單"]
        codex["codex.ts<br/>冊：資料夾檔案樹"]
        i18n["i18n.ts<br/>語言包載入 / 即時切換"]
        theme["theme.ts<br/>佈景主題 + 自訂主題載入"]
    end
    subgraph RustCore["Rust 核心（src-tauri）"]
        dialog["plugin-dialog"]
        fs["plugin-fs"]
        store["plugin-store"]
        pscope["plugin-persisted-scope"]
        opener["plugin-opener"]
        cmd["自訂 command（12 個）<br/>檔案：grant_scope / get_opened_urls / save_markdown_file<br/>冊：pick_codex_root / list_codex_files / delete_codex_folder<br/>i18n：load_locales / open_locales_dir<br/>主題：load_custom_themes / open_themes_dir / import_theme_file / copy_builtin_theme_template"]
    end
    editor -- "updateListener<br/>debounce 50ms" --> renderer --> preview
    main --> editor & file & recent & codex & i18n & theme
    file -- IPC --> dialog & fs
    main -- "get_opened_urls<br/>open_locales_dir" --> cmd
    file -- "grant_scope / save_markdown_file" --> cmd
    codex -- "pick_codex_root / list_codex_files<br/>唯讀列舉，不授權 fs scope" --> cmd
    codex -- "delete_codex_folder<br/>從核准清單移除冊 root" --> cmd
    i18n -- "load_locales" --> cmd
    theme -- "load_custom_themes / open_themes_dir<br/>import_theme_file / copy_builtin_theme_template" --> cmd
    cmd -- "fs_scope().allow_file()" --> fs
    recent -- IPC --> store
    preview -- IPC --> opener
    pscope -. "自動持久化<br/>dialog 授權的 fs scope" .-> fs
```

## 模組職責

| 模組 | 職責 | 依賴 |
|------|------|------|
| `src/main.ts` | 進入點：組裝各模組、撰／參／閱 模式切換、分頁列 UI 渲染與 roving tabindex 鍵盤導航、Escape 處理鏈（設定面板→快捷鍵浮層→全螢幕）、關閉攔截。**快捷鍵不在此註冊**——全部走 `menu.ts` 的原生 accelerator | 幾乎所有前端模組 |
| `src/editor.ts` | 封裝 CM6：建立 EditorView（行號、lang-markdown、基礎快捷鍵）、提供 `getContent()` / `setContent()` / `onChange(cb)` | codemirror |
| `src/renderer.ts` | **純函式** `render(md: string): string`：markdown-it（GFM + linkify + task-lists）→ highlight.js → DOMPurify | markdown-it, hljs, dompurify |
| `src/preview.ts` | 接收 HTML 更新預覽 DOM、同步捲動（編輯→預覽單向比例式）、攔截 `a[href^="http"]` 點擊改走 opener、mermaid 圖表懶載入渲染（`securityLevel: 'strict'`，雙主題同步） | renderer 輸出, plugin-opener, mermaid（動態 import） |
| `src/file.ts` | 開/存/另存/新增/匯出 HTML/外部路徑開檔（`openExternal`）；dirty 確認流程；維護 `DocState`（path/dirty）；更新視窗標題（`檔名 ●`）。內容唯一真相來源是 CM6 EditorState，**不另存字串副本** | plugin-dialog, plugin-fs, core(invoke), path-utils |
| `src/recent.ts` | 最近 10 筆（去重、新→舊）；讀寫 store；失效項移除 | plugin-store, file |
| `src/codex.ts` | 冊（Codex）：開資料夾為冊、Rust 持有 dialog 核准冊 root、Rust 唯讀列舉 `.md` 建巢狀樹、點檔走 `openExternal`、多冊切換、`codex.json` 持久化（只存根路徑，每次重列舉） | plugin-dialog, plugin-store, core(invoke), file, path-utils |
| `src/theme.ts` | 佈景主題四態（`vol-de-nuit` / `inkstone` / `office-97` / `auto`）＋自訂主題載入；`BUILTIN_THEMES` 是內建主題 id、順序、翻譯鍵的唯一清單（選單與下拉都由它產生）；`matchMedia` 監聽系統明暗；store 持久化 | plugin-store, core(invoke) |
| `src/i18n.ts` | 語言包載入（`load_locales` 讀使用者 disk 語言包，缺鍵回退編譯期內嵌的 `locales/*.json`）、即時切換、DOM 翻譯（掃 `data-i18n*` 屬性）、`<html lang>` 同步 BCP 47 | plugin-store, core(invoke), locales/*.json |
| `src/settings.ts` | 設定面板：主題選擇、語言選擇、版本顯示、更新檢查（GitHub Releases API） | theme, i18n, overlay, plugin-opener |
| `src/menu.ts` | 原生選單列（`@tauri-apps/api/menu`，JS 端建構）：Plume／檔案／編輯／檢視／分頁／輔助說明，含全部 accelerator。**accelerator 攔截 webview keydown，不會雙重觸發** | @tauri-apps/api/menu, i18n, theme |
| `src/shortcuts.ts` | 快捷鍵 cheat sheet 浮層（`⌘/`）：按鍵標示隨平台自適應；`role="dialog"` + `aria-modal` | i18n, overlay |
| `src/overlay.ts` | Modal 浮層的開關流程（設定面板／快捷鍵浮層共用）：焦點鎖定與交還、關閉動畫、`transitionend` 與保底計時器收尾、丟棄前的清理 | dialog-focus |
| `src/dialog-focus.ts` | Modal 浮層焦點管理（由 `overlay.ts` 使用）：開啟聚焦、Tab 環繞、釋放時還原原焦點。keydown 掛 capture phase，因為 CM6 也吃 Tab 做縮排 | 無 |
| `src/path-utils.ts` | 路徑字串小工具：取檔名（`/` 與 `\` 都認）、`.md`／`.markdown` 副檔名判斷 | 無 |
| `src/toc.ts` | 目錄導覽：預覽 DOM 擷取 h1–h6、階層縮排、點擊跳轉 | preview 輸出 |
| `src/statusbar.ts` | 狀態列：字數／行數／渲染時間儀表、未儲存指示（`aria-live="polite"`） | editor, file, i18n |
| `src/focus-mode.ts` | 專注模式：游標所在段落聚焦、其餘淡出（段落邊界＝空行）。CM6 extension，僅「撰」態生效 | codemirror |
| `src/typewriter.ts` | 打字機模式：游標行固定畫面垂直中央。CM6 extension，僅「撰」態生效 | codemirror |
| `src/reading-prefs.ts` | 閱讀字型（預設／Serif／Sans／Mono）與字級（12–24px），store 持久化 | plugin-store |
| `src/context-menu.ts` | 自訂右鍵選單：編輯區剪下／複製／貼上／全選，預覽區複製／全選。取代原生選單以擋掉會毀掉未存內容的「重新載入」 | i18n |
| `src-tauri/src/lib.rs` | Tauri builder：註冊五個官方 plugin ＋ **12 個自訂 command**——檔案三個（`grant_scope` / `get_opened_urls` / `save_markdown_file`）、冊三個（`pick_codex_root` / `list_codex_files` / `delete_codex_folder`）、i18n 兩個（`load_locales` / `open_locales_dir`）、主題四個（`load_custom_themes` / `open_themes_dir` / `import_theme_file` / `copy_builtin_theme_template`）；`RunEvent::Opened` 檔案關聯處理 | tauri plugins, tauri-plugin-fs(FsExt), tauri-plugin-opener |

## IPC 邊界與權限（capabilities）

原則：**渲染零 IPC、檔案全 IPC、權限最小化**。

| 操作 | 前端 API | Capability 權限 |
|------|----------|----------------|
| 開檔對話框 | `plugin-dialog` `open()` | `dialog:allow-open` |
| 存檔對話框 | `plugin-dialog` `save()` | `dialog:allow-save` |
| 訊息/確認框 | `plugin-dialog` `ask()/message()` | `dialog:allow-ask`, `dialog:allow-message` |
| 讀文字檔 | `plugin-fs` `readTextFile()` | `fs:allow-read-text-file`（scope 僅 dialog 授權路徑） |
| 存 Markdown 檔 | `invoke("save_markdown_file", { path, contents })` | `allow-save-markdown-file`（自訂 command；只接受 fs scope 已允許的路徑，先寫暫存檔再請系統換掉原檔。見下方「Markdown 存檔」） |
| 匯出 HTML 寫檔 | `plugin-fs` `writeTextFile()` | `fs:allow-write-text-file`（scope 僅 dialog 授權路徑；先清空再寫入，匯出檔是可重新產生的副本） |
| 最近檔案持久化 | `plugin-store` | `store:default` |
| 跨 session 路徑授權 | `plugin-persisted-scope` | （自動，無前端 API） |
| 外開連結 | `plugin-opener` `openUrl()` | `opener:allow-open-url` |
| 關閉攔截／視窗標題 | `onCloseRequested()` / `destroy()` / `setTitle()` | `core:window:allow-destroy`, `core:window:allow-set-title`（dirty 攔截確認後以 `destroy()` 關閉，避免 `close()` 重觸發事件） |
| 詢問前還原縮小的視窗 | `isMinimized()` / `unminimize()` | `core:window:allow-unminimize`（`isMinimized()` 已含在 `core:default`。見「關閉與結束流程」） |
| 外部路徑授權 fs scope | `invoke("grant_scope", { path })` | `allow-grant-scope`（自訂 command；驗證 .md/.markdown 副檔名後呼叫 `fs_scope().allow_file()`） |
| 冷啟動檔案路徑取得 | `invoke("get_opened_urls")` | `allow-get-opened-urls`（自訂 command；回傳 OS 傳入的檔案路徑後清空暫存） |
| 開冊資料夾選取與核准 | `invoke("pick_codex_root")` | `allow-pick-codex-root`（自訂 command；Rust 持有原生資料夾 dialog，canonical root 加入 approved-roots 白名單後回傳 `.md` 清單，**不開目錄 fs scope**） |
| 冊資料夾唯讀列舉 | `invoke("list_codex_files", { root })` | `allow-list-codex-files`（自訂 command；僅接受 approved-roots 內的 canonical root，遞迴列 `.md` 路徑，**不開目錄 fs scope**、skip symlink、深度上限 16） |
| 冊移除 | `invoke("delete_codex_folder", { path })` | `allow-delete-codex-folder`（自訂 command；canonicalize 後從 approved-roots 白名單移除並持久化。**不刪磁碟上的任何檔案**——冊是唯讀掛載，移除只是收回授權） |
| 語言包載入 | `invoke("load_locales")` | `allow-load-locales`（自訂 command；讀 `app_local_data_dir/locales/*.json` 全部檔案。zh_Hant/en/zh_Hans/ja 四份**僅在不存在時**種下編譯期內嵌的內容——既有使用者的 disk 語言包因此不會被新版覆寫） |
| 開啟語言包資料夾 | `invoke("open_locales_dir")` | `allow-open-locales-dir`（自訂 command；`tauri_plugin_opener::open_path` free function——它收 `AsRef<Path>` 保留原始 path bytes，而 `OpenerExt::open_path` 收 `Into<String>`，非 UTF-8 路徑會被 lossy 轉成開不到的路徑） |
| 自訂主題載入 | `invoke("load_custom_themes")` | `allow-load-custom-themes`（自訂 command；讀 `app_local_data_dir/themes/*.css`，**每份都過 `sanitize_theme_css`，偵測到外部參照的檔不列入回傳清單**；首次執行種下三個範本。見下方「自訂主題 CSS」） |
| 開啟主題資料夾 | `invoke("open_themes_dir")` | `allow-open-themes-dir`（自訂 command；同 `open_locales_dir` 的 free function 理由） |
| 匯入主題檔 | `invoke("import_theme_file")` | `allow-import-theme-file`（自訂 command；Rust 持有 CSS 檔 dialog，複製進 themes/。**同名已存在則報錯不覆寫**） |
| 複製內建主題為範本 | `invoke("copy_builtin_theme_template", { themeId })` | `allow-copy-builtin-theme-template`（自訂 command；寫出 `<theme>-custom.css`。**目標檔已存在則回傳錯誤、不覆寫**（使用者可能改過它），寫入失敗也回傳錯誤（指寫入當下回報的錯誤；關檔或 fsync 時才回報的延遲錯誤，例如網路檔案系統超出配額，不在此保證內）。需要支援 hard link 的檔案系統：先寫入隱藏暫存檔，再以硬連結發布以確保不覆寫；不支援 hard link 時一律回傳錯誤。範本是 UX 不是安全機制——惡意主題作者不會遵守範本，防線在載入前的強制檢查） |
| 拖曳事件 | `getCurrentWebview().onDragDropEvent()` | 無額外權限（Tauri 2 core 內建） |
| 暖啟動檔案事件 | `listen("file-open")` | 無額外權限（`core:event:default` 已含 listen） |
| 原生選單列 | `@tauri-apps/api/menu`（JS 端建構） | `core:menu:default`（`core:default` 已含；accelerator 由原生選單處理，webview 收不到該 keydown） |
| PDF 匯出（系統列印） | `invoke("plugin:webview\|print")` | `core:webview:allow-print`（**不能用 `window.print()`**——它在 WKWebView 靜默失敗。invoke 會在列印面板出現前就 resolve，不等使用者操作） |

關鍵機制：`plugin-fs` 預設 scope 不含使用者任意路徑；經 `plugin-dialog` 選取的路徑會被動態加入 fs scope，`plugin-persisted-scope` 再把這份授權跨 session 保存——這是「最近檔案重啟後仍可開」的依賴鏈，缺一不可。此鏈路已完整實測通過：前半段（dialog 授權 → fs scope → readTextFile）於 2026-06-11 Task 0 IPC spike 驗證；persisted-scope 跨 session 段於同日 Task 6 驗收驗證（重啟後不經 dialog 直開最近檔案成功）。

拖曳與檔案關聯的路徑不來自 dialog，改以自訂 command `grant_scope` 呼叫 Rust 端 `FsExt::fs_scope().allow_file()` 動態加入 scope（僅接受 .md/.markdown 副檔名）。此設計維持 capabilities 不開全域路徑的安全原則。

冊（Codex）的開冊入口是 `pick_codex_root`：Rust 端持有原生資料夾 dialog，使用者實際選取的 canonical root 才會加入 approved-roots 白名單，並持久化於 `app_local_data_dir/codex_roots.json` 私有檔（不經 store plugin、不開 fs scope，前端與 XSS 無法任意寫入）。`list_codex_files` 只接受已核准 root，拒絕任意前端傳入路徑，避免 XSS 直接枚舉任意資料夾檔名。

冊列舉本身仍以純 Rust `std::fs::read_dir` 遞迴列出 `.md` 路徑（後端不受 Tauri fs scope 限制）、**完全不呼叫 fs scope 授權**——「能列目錄」與「能讀檔內容」分離，列舉不等於可讀。使用者點某個 `.md` 才沿用 `grant_scope` 單檔授權，per-file 承重牆零增量（決策 46 方案 B）。列舉端 skip symlink + 深度上限 16，避免回傳 scope 外捷徑路徑或迴圈。

### Markdown 存檔（`save_markdown_file`）

`writeTextFile` 會先清空原檔再寫入，磁碟滿時原檔就沒了，所以 Markdown 存檔改由這個 command 負責：

1. **權限**：與 `writeTextFile` 問同一個 fs scope，含 `..` 的路徑一律拒絕。另外把 symlink 與資料夾解析成真實位置再問一次——scope 只追一層連結，檔還不存在時只比字面路徑，單靠它擋不住連結把寫入帶到範圍外。不在範圍內就拒絕，什麼都不寫。
2. **換檔**（檔案已存在）：新內容寫進暫存檔並 sync，再請系統換上。寫入失敗時原檔一個位元組都不動。磁碟不支援 sync 時略過 sync。
   - macOS：暫存檔放在系統給的 `itemReplacementDirectory`，用 `replaceItemAtURL` 換上，權限與 ACL 由系統搬。系統換檔會丟掉一部分延伸屬性（資源分支、`FinderInfo`、`TextEncoding`、`quarantine`，以及名稱帶 `#C`、`#N` 旗標的），所以換檔前先把原檔的延伸屬性全部放到暫存檔上。這一步失敗時原檔還沒被動過：放不進去或讀不到就改走第 7 點，空間不足、I/O 錯誤就報錯。設完會核對大小：HFS+ 空間不夠放資源分支時，系統仍回報成功、其實沒存，這時當成空間不足。`com.apple.*` 只核對資源分支、`FinderInfo`、`TextEncoding`、`metadata:*`，其他由系統管理、可能被改寫，不核對；系統不准設（EPERM）而略過的也不核對。
   - Windows：暫存檔與備份檔（`.plume-*.tmp`）放在原檔旁邊，用 `ReplaceFileW` 換上。暫存檔在建立的同時就設成只有建立者能用、不繼承資料夾的權限；寫入內容之前再從 handle 讀回來確認，對不上或讀不到就清掉空的暫存檔，改走第 7 點。沒有權限機制的磁碟（FAT、exFAT，看 `FILE_PERSISTENT_ACLS`）略過確認；查不到磁碟資訊時（微軟文件寫 SMB 不支援這個查詢）一樣讀回來確認，只有建立者能用就照常換檔。「查不到、讀不到」只認錯誤碼 1、5、50、87、120、124、1314、1350，空間不足、I/O、網路中斷等其他錯誤直接報錯。「建立者」是檔案的擁有者：依微軟文件，擁有者取自存取權杖的預設擁有者，以系統管理員身分執行時可能是整個 Administrators 群組。
3. **換到一半失敗**：先查原位與系統回報的位置（Windows 是備份檔名），結果分成在、不在、查不到。
   - 原檔確定被移走、原位空著：放回去，存檔報錯。
   - 原檔確定不見、原位空著：放上新內容，算存檔成功。這時權限只有建立者能用。
   - 其他情況，包含任何一處查不到、名字被別的檔占走、放不回去：舊內容與新內容都留著，錯誤訊息說出兩者的位置。
   - 放回與放上都不覆蓋：名字已經有檔就失敗。macOS 的磁碟不支援「不覆蓋改名」時改用硬連結，再不行（FAT、exFAT）就建新檔複製內容，這時檔案日期不會保留，權限變成只有建立者能用，ACL 不會搬。
4. **新檔**（檔案不存在）：直接在原位以「已存在就失敗」的方式建立。從解析路徑時第一次查到不存在開始就只走這條路，之後才出現的同名檔一律不動，回報 AlreadyExists。寫到一半失敗時先清空再刪掉自己建的檔；macOS 上若資料夾的 ACL 讓它刪不掉，留下的是空檔，繼承來的 ACL 還在，錯誤訊息會說出位置。
5. **symlink**：更新它指向的檔，連結本身保留。
6. **唯讀檔**：拒絕並報錯。換檔只看資料夾權限，所以會先確認原檔可寫。
7. **退回直接寫入**：原檔可寫，但系統因為權限不准換檔（資料夾不讓建檔、ACL 禁止刪除或禁止讀屬性、擁有者或群組換不回來、Windows 上別的程式開著該檔或暫存檔的權限限制不住），或磁碟不支援換檔時，改用先清空再寫入，否則這些檔會變成存不了。空間不足、檔案太大、I/O 錯誤一律不退回。**走這條路時若寫入失敗，原檔仍可能受損。**
   - 清空之前先確認磁碟另外放得下一整份新內容。確定空間不足（含超過配額）就報錯，原檔不動；查不出來（不支援、不准查等其他錯誤）就照舊寫入，不擋。新內容是空的就不確認。確認之後空間仍可能被別的程式用掉，所以寫入還是可能失敗。
     - macOS：用 `F_PREALLOCATE` 真的要一次空間，要不到時檔案完全不變（APFS、HFS+、FAT32、exFAT 實測）。要到的空間會在清空時釋放，或由新內容用掉。網路磁碟沒有實測，只讀過蘋果公開的原始碼：NFS 沒有實作這個操作，會回不支援，照舊寫入；SMB 會向伺服器要空間，由伺服器決定給不給。
     - Windows：用 `GetDiskFreeSpaceExW` 查這個使用者能用的空間，不碰原檔。依微軟文件，這個數字會算進配額，並需要能列出該資料夾；磁碟回報總容量是 0 時當成查不出來。一般磁碟的查詢由 CI 的 Windows 測試涵蓋；配額與網路磁碟只依據文件，沒有實測。
   - 例外：macOS 的 FAT32、exFAT 把延伸屬性存在旁邊的 `._檔名`，列不出屬性時系統換不了檔，但內容寫得進去。實測有兩種：`._檔名` 壞掉；或 `._檔名` 正常，但有屬性的**名稱**含非 ASCII 字元（內容是中文沒關係，Finder 標籤不受影響）。這種檔不先清空：
     1. 在原檔旁邊寫好一份完整的新內容（`plume-unsaved-*.md`）並 sync。失敗就報錯，原檔不動、不留殘檔。
     2. 新內容比原檔長時，先把原檔撐大到新的長度，確認放得下。空間不足就縮回原長度、刪掉旁邊那份並報錯，原檔的內容與長度都沒變。
     3. 寫入新內容，把長度改成剛好等於新內容並 sync，成功後刪掉旁邊那份。
     - 動過原檔之後出了別的錯（磁碟出錯、隨身碟被拔掉、縮不回原長度），原檔仍可能受損；旁邊那份會留著，錯誤訊息說出位置。
     - 那份放在原檔旁邊而不是系統的暫存資料夾，是因為那裡是隱藏的，而且 FAT、exFAT 上搬出來等於再複製一次，磁碟滿時會失敗。
8. **清理**：暫存檔、暫存資料夾、備份檔都會刪掉。刪不掉時存檔結果不變，路徑印到 stderr。

失敗時回傳 `{ message, originalDamaged }`。`originalDamaged` 只有在直接寫入已經動過原檔、又不能確定它完好時是 `true`。

換檔之後的屬性：

| 平台 | 保留 | 不保留 |
|------|------|--------|
| macOS | 擁有者、群組、權限、ACL、建立日期、延伸屬性（資源分支、Finder 標籤、`FinderInfo`、`TextEncoding`、`quarantine`、`macl`、自訂屬性） | 「隱藏」旗標（`chflags hidden`）。`com.apple.provenance` 由系統管理，會變成 Plume 的值，直接寫入也一樣。其他一般程式設不了的 `com.apple.*` 屬性交給系統，不擋存檔 |
| Windows（依微軟文件） | ACL、替代資料流、建立日期、加密與壓縮狀態 | 文件沒有提到擁有者，可能變成存檔的人 |

已知限制：

- 存檔途中，上層資料夾被別的程式換成連結時，內容會寫到連結指向的地方，可能在授權範圍外。兩次範圍檢查都在寫入之前，擋不住之後才發生的替換。
- 在存檔視窗選定檔名之後、這個 command 開始之前才出現的同名檔，會被當成原檔換掉。
- 硬連結會因換檔而斷開：存檔後只有這個檔名是新內容，其他名字仍指向舊內容。
- macOS 外接磁碟的根目錄會出現系統建的隱藏資料夾 `.TemporaryItems`，內容會清掉，資料夾本身由系統管理。
- 走第 7 點直接寫入的檔，磁碟要另外放得下一整份新內容，即使新內容比原檔短也一樣，放不下就存不了（查得出空間時）。macOS 上的 SMB 網路磁碟若還有空間卻回報不足，也會存不了，原檔不動（讀原始碼推論，沒有實測）。
- 列不出延伸屬性的檔（第 7 點的例外）存檔時，磁碟要另外放得下一份完整的新內容，加上原檔變長的部分，放不下就存不了。
- Windows 的 FAT、exFAT 上，另存新檔途中才出現同名檔時，錯誤可能是系統原本的錯誤而不是 AlreadyExists；那個檔不會被動。這是讀文件與範例程式推論的，沒有實測。
- 存檔途中程式被強制結束，可能留下暫存檔（包含第 7 點的 `plume-unsaved-*.md`）；Windows 若剛好在換檔中途，原檔可能留在備份檔名。不會自動清理或還原。

## 渲染管線規格

```
md 字串 → markdown-it.render() → raw HTML → DOMPurify.sanitize() → 預覽 innerHTML
                                                                         ↓（含 mermaid block 時）
                                                               動態 import mermaid.js
                                                                         ↓
                                                               mermaid.run() → SVG
                                                                         ↓
                                                               cloneNode(true)（剝 event listener）
```

| 環節 | 設定 | 理由 |
|------|------|------|
| markdown-it preset | `default`（含 table、strikethrough） | GFM 表格/刪除線開箱即用 |
| `html: true` | 允許 inline HTML 進 parser | 技術文件常見 `<img width>` 等排版標籤；安全交給 DOMPurify 把關 |
| `linkify: true` | 裸網址自動成連結 | GFM autolink 行為 |
| 插件 | `markdown-it-task-lists` | GFM checkbox（渲染為 disabled checkbox） |
| highlight 回呼 | highlight.js，僅註冊子集：js/ts/python/rust/bash/json/yaml/html/css/sql/go/java/c/cpp/markdown/diff；`lang === "mermaid"` 時輸出 `<pre class="mermaid">` 容器交由 post-render 處理；未標注或未知語言 fallback plaintext，**不開自動偵測** | 控制 bundle 與渲染時間 |
| DOMPurify | 預設白名單（擋 `<script>`、event handler 屬性、`javascript:` URI） | 見安全章節 |
| mermaid（post-render） | 懶載入 `import("mermaid")`；`securityLevel: "strict"`（內部 DOMPurify + HTML encode）；theme 跟隨 app 主題（vol-de-nuit→dark / inkstone→default）；generation 計數器防 stale DOM 操作 | 閱讀器核心：別人的 `.md` 有 mermaid 圖要能看到 |

渲染觸發：CM6 `updateListener` → `docChanged` → debounce 50ms → `render()` → `preview.update()`。同步呼叫鏈，無 async、無 race。Mermaid 渲染為唯一 async 後處理步驟（懶載入 + `mermaid.run()`），不阻塞主渲染流程。（debounce 原定 150ms，2026-06-11 Task 3 驗收時依子超實際手感調為 50ms，注音組字驗證正常。）

## 資料模型

無資料庫。以下結構作為契約：

```typescript
// file.ts — 分頁陣列是文件狀態的真相來源（v0.11 多分頁起）
interface Tab {
  id: string;
  path: string | null;          // null = 未命名新文件
  dirty: boolean;               // 內容是否與磁碟不同步
  content: string;              // 僅切離分頁時的快照，供還原用
  scrollPos: number;
  editorState: EditorState | null; // 各分頁獨立的 CM6 state，含 undo history
}

// file.ts — DocState 不是儲存結構，也沒有對應的型別：指 active tab 的
// path 與 dirty，用 getActiveTab() 讀取。編輯內容的唯一真相仍是 CM6 EditorState，不另存字串副本
interface DocState {
  path: string | null;
  dirty: boolean;
}

// lib.rs — 自訂主題（Rust → 前端）
interface CustomTheme {
  id: string;              // 檔名去副檔名
  name: string;            // CSS 註解 /* Theme Name: X */ 解析，缺則用 id
  cssContent: string;      // 已過 sanitize_theme_css；偵測到外連的檔不會出現在清單裡
}

// recent.json — plugin-store 持久化（app data 目錄）
interface RecentFile {
  path: string;          // 絕對路徑
  lastOpened: string;    // ISO 8601
}
interface RecentStore {
  files: RecentFile[];   // 最多 10 筆，新→舊，path 去重
}
```

其餘持久化位置（皆在 `app_local_data_dir`）：`settings.json`（plugin-store：language / theme / 閱讀字型字級）、`codex.json`（plugin-store：冊的根路徑清單，每次重列舉）、`codex_roots.json`（**不經 store 的私有檔**：approved-roots 白名單，避免前端或 XSS 寫入）、`locales/*.json`（使用者語言包）、`themes/*.css`（自訂主題）。

匯出 HTML 格式契約：單一獨立檔 = `<!doctype html>` + `<style>`（內嵌預覽同款 typography + hljs 主題 CSS）+ 渲染後 body。無外部資源引用，離線可開。

## 安全規格

威脅模型：開啟**他人撰寫的** `.md`（US-3）。Tauri webview 內的 XSS 比瀏覽器危險——注入的 script 可呼叫前端已獲授權的 IPC API（讀寫檔案）。

| 防線 | 實作 |
|------|------|
| 輸出消毒 | 所有 `render()` 輸出必過 DOMPurify，預設白名單，此環節**不可被任何功能繞過**（含匯出 HTML）。Mermaid SVG 不經 DOMPurify 二次處理（foreignObject 衝突），安全靠 mermaid `securityLevel: "strict"`（內部 DOMPurify + HTML encode），post-render 用 `cloneNode(true)` 剝除 `addEventListener` 綁定 |
| CSP | `tauri.conf.json` 設定：`default-src 'self'; connect-src 'self' https://api.github.com; img-src 'self' asset: http://asset.localhost https://asset.localhost https: data:; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; font-src 'self' https://fonts.gstatic.com`；不允許遠端 script。style/font 僅白名單 Google Fonts 兩域（主題字體），script-src 仍鎖 'self' |
| 權限最小化 | capabilities 僅宣告上表權限；fs scope 不開全域路徑 |
| 冊列舉授權 | `pick_codex_root` 由 Rust 持有 dialog 並核准 canonical root；`list_codex_files` 只列 approved-roots 內的冊。白名單存於 app local data 私有檔，不經前端可寫 store 或 fs scope |
| 連結外開 | 預覽區連結一律 opener 走系統瀏覽器，webview 不導航至外部 URL |
| 自訂主題 CSS | `sanitize_theme_css` **偵測到外部資源參照就整份拒絕**（回傳空字串），不做就地清除——清除要求本函式對 CSS 的理解與瀏覽器 tokenizer 完全一致，任何落差都是繞過。前一版就地改寫被四種形式穿透（註解前綴 `@import`、`\75 rl()`、`\5c 75` 二階 escape、單斜線 `https:/host`），且改寫本身會破壞合法 CSS（`content: "\22"` 被解成裸引號後打亂字串邊界）。偵測在解碼視圖上做：移除註解 → escape 解到 fixpoint → 剔除 `data:` URI（SVG data: 免防但要剔除以免誤殺）。判斷失準只會偏向拒絕載入（fail-close）；Rust 端 19 個攻擊 payload 迴歸測試鎖定；被拒的檔不列入 `load_custom_themes` 的回傳清單，否則前端會切到一個沒有 CSS 的主題 |
| Modal 焦點 | 掛 `aria-modal="true"` 的浮層必須真的關住焦點（`dialog-focus`）。宣告 modal 卻讓 Tab 走得出去，等於對輔助技術謊報：螢幕閱讀器照著把背景藏起來，鍵盤卻還站在那裡 |

## 關閉與結束流程

視窗關閉鈕與選單「結束 Plume」（`⌘Q`／`Ctrl+Q`）共用 `file.ts` 的同一段流程：

- 有未存分頁：逐一詢問儲存或放棄。全部處理完才 `destroy()`；取消或存檔失敗就留在程式裡。
- 沒有未存分頁：不詢問，直接結束。
- 詢問途中再按一次關閉鈕或「結束」：忽略，不開第二組詢問。
- 視窗縮小時有未存分頁：先還原視窗，等它還原完才問第一個分頁——詢問是掛在主視窗上的 sheet，視窗縮著時按鈕點了沒作用。等待上限約 1 秒，逾時或還原失敗都照樣詢問；等待期間再按關閉鈕或「結束」一樣忽略，要問哪些分頁等還原後才決定。沒有未存分頁時不還原。

選單的「結束」是一般選單項目，**不可換回 Tauri 預設的 `{ item: "Quit" }`**——它在 macOS 走 `terminate:`、在 Windows 走 `PostQuitMessage`，都不會觸發 `onCloseRequested`。Plume 只有一個視窗，最後一個視窗 `destroy()` 之後 Tauri 就會結束程式，所以不需要另外的結束權限或 Rust command。

**已知限制**：macOS 上從 Dock 結束、登出、關機仍不會詢問，未存內容會遺失。這些途徑要靠 `applicationShouldTerminate` 攔截，而底層的 tao 沒有實作（tao PR 1442 尚未合併，tauri issue 9198）。Windows 的登出、關機也一樣，tao 沒有處理 `WM_QUERYENDSESSION`。不以改寫 app delegate 之類的方式繞過，等上游支援。

## 錯誤處理標準

| 情境 | 行為 | UX |
|------|------|-----|
| 讀檔失敗（檔案被移走/無權限） | 不載入、不改變現有編輯內容 | 非阻斷提示 + 自動從最近清單移除 |
| 寫檔失敗（磁碟/權限） | 保留編輯內容。存回分頁自己的路徑時一律標成 dirty，且在 dialog 之前生效；另存到別的路徑時 dirty 維持原狀。原檔通常不受影響，例外見「Markdown 存檔」第 7 點 | 阻斷 dialog 顯示原因，可重試另存；只有後端回報 `originalDamaged` 時，另加一句「原檔可能已損壞，請先另存」 |
| 渲染例外 | `try-catch` 包住 `render()`，編輯區不受影響 | 預覽區顯示錯誤帶，下次輸入自動重試 |
| store 損毀／最近檔案清單載入或寫入失敗 | 損毀時重建空清單；載入或寫入失敗時不中斷開檔、存檔與關閉流程 | 靜默，不打擾使用（清單更新失敗只在 console 留警告） |
