use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_fs::FsExt;

struct OpenedUrls(Mutex<Option<Vec<tauri::Url>>>);

// 已核准為「冊」的根資料夾（canonical paths）。只有經 pick_codex_root 的原生 dialog
// 選取的資料夾才會進此集合——前端無法注入任意路徑（防 XSS 任意路徑枚舉，決策 50）。
// 跨重啟持久化於 app_local_data_dir 私有檔（不經 store plugin / fs scope，XSS 不可寫）。
struct ApprovedRoots(Mutex<HashSet<PathBuf>>);

#[tauri::command]
fn grant_scope(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let p = PathBuf::from(&path);
    let canonical = p.canonicalize().map_err(|e| e.to_string())?;
    let target = if canonical.is_file() {
        if !is_markdown(&canonical) {
            return Err("Only .md and .markdown files are allowed".into());
        }
        canonical
    } else if canonical.is_dir() {
        find_readme(&canonical).ok_or("No README.md found in this folder")?
    } else {
        return Err("Path is not a file or folder".into());
    };
    app.fs_scope()
        .allow_file(&target)
        .map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

fn find_readme(dir: &std::path::Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries.filter_map(|e| e.ok()).find_map(|entry| {
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_lowercase();
        if matches!(lower.as_str(), "readme.md" | "readme.markdown") {
            entry.path().canonicalize().ok().filter(|p| p.is_file())
        } else {
            None
        }
    })
}

#[tauri::command]
fn get_opened_urls(state: tauri::State<'_, OpenedUrls>) -> Vec<String> {
    state
        .0
        .lock()
        .unwrap()
        .take()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|url| url.to_file_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn is_markdown(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_lowercase().as_str(), "md" | "markdown"))
}

const MAX_DEPTH: usize = 16;
const MAX_FILES: usize = 5000; // 上限：防誤選巨大資料夾拖慢遍歷 / 無界 Vec

// Read-only recursive listing of .md files under a folder (the "Codex" feature).
// Pure std::fs — does NOT touch fs_scope / allow_file: listing grants no scope.
// Opening a file still goes through per-file grant_scope (load-bearing wall intact).
#[tauri::command]
fn list_codex_files(
    state: tauri::State<'_, ApprovedRoots>,
    root: String,
) -> Result<Vec<String>, String> {
    let base = PathBuf::from(&root)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !base.is_dir() {
        return Err("Path is not a folder".into());
    }
    // 授權閘：root 必須是經 pick_codex_root 核准過的冊，否則拒絕（防 XSS 任意路徑枚舉，決策 50）。
    if !state.0.lock().unwrap().contains(&base) {
        return Err("Folder is not an approved codex".into());
    }
    let mut out = Vec::new();
    walk(&base, 0, &mut out);
    Ok(out)
}

fn walk(dir: &std::path::Path, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return; // unreadable dir: skip silently (mirrors find_readme .ok()?)
    };
    for entry in entries.filter_map(|e| e.ok()) {
        if out.len() >= MAX_FILES {
            return; // 達檔案數上限即停（含遞迴中途），避免無界遍歷
        }
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue; // skip symlinks: avoid out-of-tree shortcuts + loops
        }
        if meta.is_dir() {
            walk(&path, depth + 1, out);
        } else if meta.is_file() && is_markdown(&path) {
            out.push(path.to_string_lossy().into_owned());
        }
    }
}

const APPROVED_ROOTS_FILE: &str = "codex_roots.json";

// 私有白名單檔路徑：app_local_data_dir/codex_roots.json（不在任何 fs scope 內，XSS 不可碰）。
fn approved_roots_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map(|dir| dir.join(APPROVED_ROOTS_FILE))
        .map_err(|e| e.to_string())
}

// 啟動載入白名單：檔不存在 / 不可讀 / JSON 損毀一律回空集合（fail-safe）。
// 正因為壞檔等於清空所有冊的授權，寫入端必須保證不會留下寫一半的檔（見 persist_approved_roots）。
fn load_approved_roots(app: &tauri::AppHandle) -> HashSet<PathBuf> {
    let Ok(path) = approved_roots_path(app) else {
        return HashSet::new();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return HashSet::new();
    };
    serde_json::from_slice::<Vec<String>>(&bytes)
        .map(|list| list.into_iter().map(PathBuf::from).collect())
        .unwrap_or_default()
}

// 持久化白名單。用 replace_atomically 而不是直接覆寫：直接寫到一半被 kill 會留下截斷的
// JSON，下次啟動 load_approved_roots 讀成空集合，使用者所有冊的授權一次清光。
// 任何一步失敗都回 Err——舊版吞掉錯誤，使用者以為冊已核准，重啟後卻消失。
fn persist_approved_roots(path: &std::path::Path, roots: &HashSet<PathBuf>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let list: Vec<String> = roots
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let json = serde_json::to_vec(&list).map_err(|e| e.to_string())?;
    replace_atomically(path, &json).map_err(|e| e.to_string())
}

// 在副本上套用變更、寫檔，寫成功才把副本換進 set。寫失敗時 set 一點都不動，
// 記憶體與磁碟維持同一個舊狀態：不會有「這次執行看似已核准、重啟就消失」的冊，
// 也不會有「看似已移除、重啟又復活」的冊。不依賴 AppHandle，方便單元測試。
fn update_roots(
    set: &mut HashSet<PathBuf>,
    path: &std::path::Path,
    change: impl FnOnce(&mut HashSet<PathBuf>),
) -> Result<(), String> {
    let mut next = set.clone();
    change(&mut next);
    persist_approved_roots(path, &next)?;
    *set = next;
    Ok(())
}

#[derive(serde::Serialize)]
struct CodexPick {
    root: String,
    files: Vec<String>,
}

// 開「冊」：原生 dialog 選資料夾 → 核准（加入 approved set + 持久化）→ 唯讀列舉 .md。
// dialog 由 Rust 持有：root 來自使用者真實選取、前端無法注入任意路徑（決策 50）。
// 必為 async fn：blocking_pick_folder 不可在 main thread。
#[tauri::command]
async fn pick_codex_root(app: tauri::AppHandle) -> Result<Option<CodexPick>, String> {
    let Some(picked) = app.dialog().file().blocking_pick_folder() else {
        return Ok(None); // 使用者取消
    };
    let canonical = picked
        .into_path()
        .map_err(|e| e.to_string())?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !canonical.is_dir() {
        return Err("Selected path is not a folder".into());
    }
    // 白名單寫不進磁碟就不核准、不列舉：回 Err 讓前端顯示錯誤，而不是給一個重啟就失效的冊。
    let roots_path = approved_roots_path(&app)?;
    {
        let state = app.state::<ApprovedRoots>();
        let mut set = state.0.lock().unwrap();
        update_roots(&mut set, &roots_path, |s| {
            s.insert(canonical.clone());
        })?;
    }
    let mut files = Vec::new();
    walk(&canonical, 0, &mut files);
    Ok(Some(CodexPick {
        root: canonical.to_string_lossy().into_owned(),
        files,
    }))
}

// 翻譯真相唯一來源是 repo 的 locales/*.json（前端 i18n.ts 亦 import 同一組檔案，
// 編譯期內嵌保證兩端同步）。只在使用者語言包不存在時種下初始檔。
// 放 module scope 讓 mod tests 能對這張表做語義斷言——測試若只 grep 原始碼字串，
// 把檔名改成 "ja.json.disabled" 或用區塊註解包起來都能騙過去。
const SEEDS: &[(&str, &str)] = &[
    ("zh_Hant.json", include_str!("../../locales/zh_Hant.json")),
    ("en.json", include_str!("../../locales/en.json")),
    ("zh_Hans.json", include_str!("../../locales/zh_Hans.json")),
    ("ja.json", include_str!("../../locales/ja.json")),
];

// 語言包目錄是使用者可寫的（UI 有「開啟語言包資料夾」入口），檔名會成為前端
// `allLocales[code]` 的 key。`__proto__.json` 會讓那個寫入穿到 Object.prototype
// ——Tauri 的 freezePrototype 預設關閉，本專案也沒開。擋在 Rust 這側，讓危險 key
// 根本不進 IPC。
const UNSAFE_LOCALE_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];

fn is_unsafe_locale_key(stem: &str) -> bool {
    UNSAFE_LOCALE_KEYS.contains(&stem)
}

#[tauri::command]
fn load_locales(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let app_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let locales_dir = app_dir.join("locales");
    if !locales_dir.exists() {
        std::fs::create_dir_all(&locales_dir).map_err(|e| e.to_string())?;
    }

    // 一份種子寫不出來不該讓整個語言包載入失敗：印出原因，目錄裡已有的照常讀。
    for err in seed_missing(&locales_dir, SEEDS) {
        eprintln!("load_locales: failed to seed {err}");
    }

    // Read all JSON files in the locales directory
    let mut locales = serde_json::Map::new();
    if let Ok(entries) = std::fs::read_dir(&locales_dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("json") {
                if let Some(filename) = path.file_stem().and_then(|s| s.to_str()) {
                    if is_unsafe_locale_key(filename) {
                        continue;
                    }
                    if let Ok(content_str) = std::fs::read_to_string(&path) {
                        if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&content_str) {
                            locales.insert(filename.to_string(), json_val);
                        }
                    }
                }
            }
        }
    }

    Ok(serde_json::Value::Object(locales))
}

#[tauri::command]
async fn delete_codex_folder(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    let canonical = p.canonicalize().map_err(|e| e.to_string())?;
    let roots_path = approved_roots_path(&app)?;

    // Remove from ApprovedRoots。寫檔失敗時 set 不變並回 Err：不然記憶體裡已移除、
    // 磁碟上還在，重啟後這個冊會悄悄恢復授權。
    {
        let state = app.state::<ApprovedRoots>();
        let mut set = state.0.lock().unwrap();
        update_roots(&mut set, &roots_path, |s| {
            s.remove(&canonical);
        })?;
    }

    Ok(())
}

#[tauri::command]
fn open_locales_dir(app: tauri::AppHandle) -> Result<(), String> {
    let app_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let locales_dir = app_dir.join("locales");
    if !locales_dir.exists() {
        std::fs::create_dir_all(&locales_dir).map_err(|e| e.to_string())?;
    }
    // free function 收 AsRef<Path>，保留原始 path bytes；OpenerExt::open_path
    // 的簽名是 Into<String>，非 UTF-8 路徑會被 lossy 轉換成開不到的路徑。
    tauri_plugin_opener::open_path(&locales_dir, None::<&str>).map_err(|e| e.to_string())
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CustomTheme {
    pub id: String,
    pub name: String,
    pub css_content: String,
}

// 自訂主題 CSS 的外連防線：偵測到任何外部資源參照就整份拒絕（回傳空字串），
// 乾淨的主題則原文原樣輸出。
//
// 為何是「偵測 + 拒絕」而非「就地清除」：清除要求本函式對 CSS 的理解與瀏覽器
// tokenizer 完全一致，任何落差都是繞過。前一版就地改寫的實作被四種形式穿透
// （註解前綴 @import、\75 rl()、\5c 75 二階 escape、單斜線 https:/host），
// 且改寫本身會破壞合法 CSS（content: "\22" 被解成裸引號後打亂字串邊界）。
// 改為偵測後，判斷失準只會偏向「誤判為可疑 → 拒絕載入」，方向是安全的。
//
// 這是 best-effort 的深度防禦，不是安全邊界：CSP 的 img-src 含萬用 `https:`
// （Markdown 外部圖片所需），故此函式是自訂主題外連的唯一防線。
fn sanitize_theme_css(css: &str) -> String {
    if has_external_reference(css) {
        String::new()
    } else {
        css.to_string()
    }
}

// 已知會觸發外部請求的 scheme。判定在解碼後的分析視圖上做，故 escape 偽裝無效。
const EXTERNAL_SCHEMES: [&str; 6] = ["http:", "https:", "ftp:", "ws:", "wss:", "file:"];

fn has_external_reference(css: &str) -> bool {
    let decoded = decode_css_escapes_to_fixpoint(&strip_css_comments(css)).to_ascii_lowercase();
    let view = elide_data_uris(&decoded);

    if view.contains("@import") {
        return true;
    }
    // 涵蓋 protocol-relative（//host/path）
    if view.contains("//") {
        return true;
    }
    if EXTERNAL_SCHEMES.iter().any(|s| view.contains(s)) {
        return true;
    }
    // url() 內容帶任何 scheme 即拒絕（涵蓋清單外的協定）。相對／同源絕對路徑
    // 受 CSP default-src 'self' 侷限，不構成外連，予以放行。
    let mut rest = view.as_str();
    while let Some(pos) = rest.find("url(") {
        let after = &rest[pos + 4..];
        let Some(end) = after.find(')') else {
            return true; // 未閉合的 url( — 無法判定，保守拒絕
        };
        let inner = after[..end].trim().trim_matches(|c: char| c == '"' || c == '\'');
        if inner.contains(':') {
            return true;
        }
        rest = &after[end..];
    }
    false
}

// data: URI 不會外連，但其內容常含 SVG 命名空間 http://www.w3.org/2000/svg 等字面，
// 會誤觸上方的 scheme 偵測（內建 Office 97 主題就是這樣被誤殺的）。偵測前先剔除。
//
// data:image/svg+xml 內嵌的 <image href> / <use href> 已實測確認被瀏覽器阻擋
// （SVG 作為 background-image 處於 secure static mode），故不需再對 MIME 分類。
//
// 邊界抓錯只會讓更多內容留在視圖裡 → 更容易判為可疑 → 偏保守，不是安全缺口。
fn elide_data_uris(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut chars = css.char_indices().peekable();

    while let Some(&(i, c)) = chars.peek() {
        // url(...)：以括號配對取內容，是 data: 就整段剔除
        if css.get(i..i + 4).is_some_and(|s| s.eq_ignore_ascii_case("url(")) {
            for _ in 0..4 {
                chars.next();
            }
            let mut inner = String::new();
            let mut depth = 1;
            for (_, ch) in chars.by_ref() {
                if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                if ch == '(' {
                    depth += 1;
                }
                inner.push(ch);
            }
            let probe = inner.trim().trim_matches(|c: char| c == '"' || c == '\'');
            out.push_str("url(");
            if !probe.starts_with("data:") {
                out.push_str(&inner);
            }
            out.push(')');
            continue;
        }
        // 引號字串：以配對的同類引號為界（data: 內部的異類引號不會誤斷）
        if c == '"' || c == '\'' {
            let quote = c;
            chars.next();
            let mut inner = String::new();
            for (_, ch) in chars.by_ref() {
                if ch == quote {
                    break;
                }
                inner.push(ch);
            }
            out.push(quote);
            if !inner.trim_start().starts_with("data:") {
                out.push_str(&inner);
            }
            out.push(quote);
            continue;
        }
        chars.next();
        out.push(c);
    }
    out
}

// 移除 /* */ 註解。字串內的 /* 不算註解，故需追蹤引號狀態。
// 註解替換為空白而非直接刪除，避免 `a/**/b` 黏合成新 token。
fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut chars = css.chars().peekable();
    let mut in_string: Option<char> = None;

    while let Some(c) = chars.next() {
        match in_string {
            Some(quote) => {
                out.push(c);
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                    }
                } else if c == quote {
                    in_string = None;
                }
            }
            None => {
                if c == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    let mut prev = '\0';
                    for cur in chars.by_ref() {
                        if prev == '*' && cur == '/' {
                            break;
                        }
                        prev = cur;
                    }
                    out.push(' ');
                } else {
                    if c == '"' || c == '\'' {
                        in_string = Some(c);
                    }
                    out.push(c);
                }
            }
        }
    }
    out
}

// 反覆解碼直到不再變化：單次解碼擋不住二階 escape（`\5c 75 rl(` 解一次得
// `\75 rl(`，瀏覽器自己會再解一次還原成 `url(`）。迭代上限防病態輸入。
fn decode_css_escapes_to_fixpoint(css: &str) -> String {
    let mut current = css.to_string();
    for _ in 0..8 {
        let next = decode_css_escapes_once(&current);
        if next == current {
            break;
        }
        current = next;
    }
    current
}

// `\` + 1-6 hex（可跟一個終止空白）→ 該 code point；`\` + 其他字元 → 該字元。
// 只用於產生分析視圖，不影響輸出，故不必顧慮字串邊界是否被破壞。
fn decode_css_escapes_once(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut chars = css.chars().peekable();

    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 {
            match chars.peek() {
                Some(h) if h.is_ascii_hexdigit() => {
                    hex.push(*h);
                    chars.next();
                }
                _ => break,
            }
        }
        if hex.is_empty() {
            if let Some(literal) = chars.next() {
                out.push(literal);
            }
        } else {
            // CSS 規範：hex escape 後的單一空白是終止符，不是內容
            if chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            if let Some(decoded) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                out.push(decoded);
            }
        }
    }
    out
}

fn parse_theme_name(content: &str, default_id: &str) -> String {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("/*") {
            if let Some(pos) = trimmed.find("Theme Name:") {
                let rest = &trimmed[pos + "Theme Name:".len()..];
                let cleaned = rest.trim_matches(|c: char| c == '*' || c == '/' || c.is_whitespace());
                if !cleaned.is_empty() {
                    return cleaned.to_string();
                }
            }
        }
    }
    default_id.to_string()
}

const TEMPLATE_EMERALD_FOREST: &str = r#"/* Theme Name: 翠綠森林 (Emerald Forest) */
html[data-theme="emerald-forest"] {
  --bg: #0d1b1e;
  --bg-bar: #122428;
  --bg-panel: #152828;
  --bg-inset: #091315;
  --fg: #e0ece4;
  --fg-strong: #f0f7f4;
  --fg-muted: #799a8b;
  --accent: #4ecca3;
  --accent-2: #36d399;
  --line: #1f3a34;
  --font-ui: "JetBrains Mono", ui-monospace, monospace;
  --font-edit: "JetBrains Mono", ui-monospace, "Noto Sans TC", monospace;
  --font-preview: "Literata", "Noto Serif TC", serif;
}

html[data-theme="emerald-forest"] body {
  background:
    radial-gradient(1.5px 1.5px at 70% 8%, rgba(78, 204, 163, 0.35), transparent 60%),
    radial-gradient(1px 1px at 30% 92%, rgba(78, 204, 163, 0.25), transparent 60%),
    var(--bg);
}
"#;

const TEMPLATE_NORDIC_FROST: &str = r#"/* Theme Name: 極光北歐 (Nordic Frost) */
html[data-theme="nordic-frost"] {
  --bg: #edf2f7;
  --bg-bar: #e2e8f0;
  --bg-panel: #e2e8f0;
  --bg-inset: rgba(203, 213, 225, 0.5);
  --fg: #1e293b;
  --fg-strong: #0f172a;
  --fg-muted: #64748b;
  --accent: #0284c7;
  --accent-2: #14b8a6;
  --line: #cbd5e1;
  --font-ui: "Space Mono", "Noto Sans TC", monospace;
  --font-edit: "Martian Mono", "Noto Sans TC", monospace;
  --font-preview: "Noto Sans TC", "PingFang TC", sans-serif;
}

html[data-theme="nordic-frost"] #toolbar {
  background: var(--bg-bar);
  border-bottom: 1px solid var(--line);
  box-shadow: 0 4px 12px rgba(15, 23, 42, 0.05);
}
"#;

const TEMPLATE_OFFICE_97: &str = r#"/* Theme Name: Office 97 (經典辦公室) */
html[data-theme="office-97"] {
  --bg: #d4d0c8;
  --bg-bar: #d4d0c8;
  --bg-panel: #d4d0c8;
  --bg-inset: #ffffff;
  --fg: #000000;
  --fg-strong: #000080;
  --fg-muted: #404040;
  --accent: #000080;
  --accent-2: #1084d0;
  --line: #808080;
  --font-ui: "Tahoma", "MS Sans Serif", "Arial", "Noto Sans TC", sans-serif;
  --font-edit: "Courier New", ui-monospace, monospace;
  --font-preview: "Times New Roman", "Noto Serif TC", serif;
}

html[data-theme="office-97"] #toolbar {
  background: #d4d0c8;
  border-bottom: 2px solid #808080;
  box-shadow: inset 1px 1px 0 #ffffff, inset -1px -1px 0 #404040;
}

html[data-theme="office-97"] #toolbar button {
  background: #d4d0c8;
  border-top: 1px solid #ffffff;
  border-left: 1px solid #ffffff;
  border-right: 1px solid #404040;
  border-bottom: 1px solid #404040;
  border-radius: 0;
  color: #000000;
  box-shadow: inset -1px -1px 0 #808080;
}

html[data-theme="office-97"] #toolbar button:hover {
  background: #e4e0d8;
  border-top: 1px solid #ffffff;
  border-left: 1px solid #ffffff;
  border-right: 1px solid #000000;
  border-bottom: 1px solid #000000;
}

html[data-theme="office-97"] #toolbar button:active {
  border-top: 1px solid #404040;
  border-left: 1px solid #404040;
  border-right: 1px solid #ffffff;
  border-bottom: 1px solid #ffffff;
  box-shadow: inset 1px 1px 0 #808080;
}

/* Toolbar Retro Icons for Office 97 */
html[data-theme="office-97"] #toolbar button svg {
  display: none !important;
}

html[data-theme="office-97"] #toolbar button::before {
  content: "";
  width: 16px;
  height: 16px;
  display: block;
  background-repeat: no-repeat;
  background-position: center;
  background-size: contain;
}

html[data-theme="office-97"] #btn-new::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Cpath fill='%23ffffff' stroke='%23000000' stroke-width='1' d='M3 1h7l4 4v10H3z'/%3E%3Cpath fill='%23c0c0c0' stroke='%23000000' stroke-width='1' d='M10 1v4h4'/%3E%3Cline x1='5' y1='7' x2='11' y2='7' stroke='%23808080'/%3E%3Cline x1='5' y1='9' x2='11' y2='9' stroke='%23808080'/%3E%3Cline x1='5' y1='11' x2='9' y2='11' stroke='%23808080'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] #btn-open::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Cpath fill='%23ffca28' stroke='%23b26a00' d='M1 3h5l2 2h7v9H1z'/%3E%3Cpath fill='%23ffe082' stroke='%23b26a00' d='M1 6h14l-2 7H3z'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] #btn-codex::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Crect x='2' y='2' width='12' height='12' fill='%23000080' stroke='%23000000' rx='1'/%3E%3Crect x='4' y='2' width='2' height='12' fill='%23ffffff'/%3E%3Crect x='7' y='5' width='5' height='2' fill='%23ffca28'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] #btn-save::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Crect x='2' y='1' width='12' height='14' fill='%23000080' stroke='%23000000' rx='1'/%3E%3Crect x='4' y='1' width='7' height='5' fill='%23c0c0c0' stroke='%23808080'/%3E%3Crect x='5' y='2' width='2' height='3' fill='%23000080'/%3E%3Crect x='4' y='8' width='8' height='6' fill='%23ffffff' stroke='%23808080'/%3E%3Cline x1='6' y1='10' x2='10' y2='10' stroke='%23000080'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] #btn-export::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Cpath fill='%23ffffff' stroke='%23000000' d='M2 1h8v12H2z'/%3E%3Cpath fill='%23008000' d='M8 4v3H4v2h4v3l5-4z'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] #btn-fullscreen::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Crect x='2' y='2' width='12' height='12' fill='none' stroke='%23000000' stroke-width='2'/%3E%3Crect x='2' y='2' width='12' height='3' fill='%23000080'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] button[data-mode-target="write"]::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Cpath fill='%23ffca28' stroke='%23000000' d='M12 1l3 3-9 9-4 1 1-4z'/%3E%3Cpath fill='%23ff8f00' d='M10 3l3 3-7 7-3-3z'/%3E%3Cpath fill='%23000000' d='M2 14l-1 1 2-1z'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] button[data-mode-target="split"]::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Crect x='1' y='2' width='6' height='12' fill='%23ffffff' stroke='%23000000'/%3E%3Crect x='9' y='2' width='6' height='12' fill='%23ffffff' stroke='%23000000'/%3E%3Cline x1='3' y1='5' x2='5' y2='5' stroke='%23000080'/%3E%3Cline x1='11' y1='5' x2='13' y2='5' stroke='%23000080'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] button[data-mode-target="read"]::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Cpath fill='%23ffffff' stroke='%23000000' d='M1 3c3-1 6 0 7 2 1-2 4-3 7-2v9c-3-1-6 0-7 2-1-2-4-3-7-2z'/%3E%3Cline x1='8' y1='5' x2='8' y2='14' stroke='%23000080'/%3E%3C/svg%3E");
}

html[data-theme="office-97"] #btn-settings::before {
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'%3E%3Cpath fill='%23808080' stroke='%23000000' d='M12 1a3 3 0 0 0-3 4L2 12l2 2 7-7a3 3 0 0 0 1-6z'/%3E%3Ccircle cx='13' cy='3' r='1' fill='%23ffffff'/%3E%3C/svg%3E");
}
"#;

// 首次啟動種進 themes 目錄的範本。檔名去掉 .css 就是主題 id，必須等於範本裡
// html[data-theme="..."] 的值，否則套用時一條規則都不會命中。
const THEME_SEEDS: &[(&str, &str)] = &[
    ("emerald-forest.css", TEMPLATE_EMERALD_FOREST),
    ("nordic-frost.css", TEMPLATE_NORDIC_FROST),
    ("office-97.css", TEMPLATE_OFFICE_97),
];

fn scan_custom_themes(themes_dir: &std::path::Path) -> Vec<CustomTheme> {
    let mut themes = Vec::new();
    if let Ok(entries) = std::fs::read_dir(themes_dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("css") {
                if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
                    if let Ok(raw_css) = std::fs::read_to_string(&path) {
                        // 被淨化器整份拒絕的主題沒有任何 CSS，列進清單的話，
                        // 前端會切到一個沒有配色的主題。
                        if has_external_reference(&raw_css) {
                            continue;
                        }
                        let name = parse_theme_name(&raw_css, id);
                        themes.push(CustomTheme {
                            id: id.to_string(),
                            name,
                            css_content: sanitize_theme_css(&raw_css),
                        });
                    }
                }
            }
        }
    }
    themes.sort_by(|a, b| a.id.cmp(&b.id));
    themes
}

#[tauri::command]
fn load_custom_themes(app: tauri::AppHandle) -> Result<Vec<CustomTheme>, String> {
    let app_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let themes_dir = app_dir.join("themes");
    if !themes_dir.exists() {
        std::fs::create_dir_all(&themes_dir).map_err(|e| e.to_string())?;
    }

    // 一份範本寫不出來不該讓整個主題清單載入失敗：印出原因，目錄裡已有的照常掃。
    for err in seed_missing(&themes_dir, THEME_SEEDS) {
        eprintln!("load_custom_themes: failed to seed {err}");
    }

    Ok(scan_custom_themes(&themes_dir))
}

#[tauri::command]
fn open_themes_dir(app: tauri::AppHandle) -> Result<(), String> {
    let app_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let themes_dir = app_dir.join("themes");
    if !themes_dir.exists() {
        std::fs::create_dir_all(&themes_dir).map_err(|e| e.to_string())?;
    }
    tauri_plugin_opener::open_path(&themes_dir, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
async fn import_theme_file(app: tauri::AppHandle) -> Result<Option<Vec<CustomTheme>>, String> {
    let Some(picked) = app
        .dialog()
        .file()
        .add_filter("CSS Theme", &["css"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };

    let source_path = picked.into_path().map_err(|e| e.to_string())?;
    let app_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let themes_dir = app_dir.join("themes");
    if !themes_dir.exists() {
        std::fs::create_dir_all(&themes_dir).map_err(|e| e.to_string())?;
    }

    let file_name = source_path
        .file_name()
        .ok_or_else(|| "Invalid file name".to_string())?;
    let dest_path = themes_dir.join(file_name);

    if dest_path.exists() {
        return Err(format!("Theme file '{}' already exists in themes directory", file_name.to_string_lossy()));
    }

    std::fs::copy(&source_path, &dest_path).map_err(|e| e.to_string())?;

    let themes = load_custom_themes(app)?;
    Ok(Some(themes))
}

#[tauri::command]
fn copy_builtin_theme_template(app: tauri::AppHandle, theme_id: String) -> Result<Vec<CustomTheme>, String> {
    let app_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let themes_dir = app_dir.join("themes");
    write_builtin_theme_template(&themes_dir, &theme_id)?;
    load_custom_themes(app)
}

// 把內建主題寫成 `<id>-custom.css` 範本。不依賴 AppHandle，方便單元測試。
// 同名檔已存在時回 Err、不覆寫——那多半是使用者改過的自訂主題（對齊 import_theme_file）。
fn write_builtin_theme_template(themes_dir: &std::path::Path, theme_id: &str) -> Result<(), String> {
    // 先驗 id 再動檔案系統：未知 id（含 "../x" 這類路徑字串）不建立任何目錄或檔案。
    let (filename, content) = match theme_id {
        "vol-de-nuit" => ("vol-de-nuit-custom.css", r#"/* Theme Name: 暗夜飛行 (自訂版) */
html[data-theme="vol-de-nuit-custom"] {
  --bg: #14161f;
  --bg-panel: #1b1e2b;
  --bg-inset: #10131d;
  --fg: #e6e9f0;
  --fg-strong: #e6e9f0;
  --fg-muted: #8a93ad;
  --accent: #e8b84b;
  --accent-2: #7fd1c9;
  --line: #2a2f42;
  --font-ui: "JetBrains Mono", ui-monospace, monospace;
  --font-edit: "JetBrains Mono", ui-monospace, "Noto Sans TC", monospace;
  --font-preview: "Literata", "Noto Serif TC", serif;
}
"#),
        "inkstone" => ("inkstone-custom.css", r#"/* Theme Name: 硯台 (自訂版) */
html[data-theme="inkstone-custom"] {
  --bg: #f5f2eb;
  --bg-bar: #f1ede3;
  --bg-panel: #f5f2eb;
  --bg-inset: rgba(214, 209, 196, 0.32);
  --fg: #1f1d1a;
  --fg-strong: #3d3a33;
  --fg-muted: #6b675e;
  --accent: #3d3a33;
  --accent-2: #6b675e;
  --line: #d6d1c4;
  --cinnabar: #b3402a;
  --font-ui: "Space Mono", "Noto Sans TC", monospace;
  --font-edit: "Martian Mono", "Noto Sans TC", monospace;
  --font-preview: "Noto Sans TC", "PingFang TC", sans-serif;
}
"#),
        _ => return Err("Unknown built-in theme template".to_string()),
    };

    std::fs::create_dir_all(themes_dir).map_err(|e| e.to_string())?;

    // publish_new 從不刪除、寫入、截斷或改名既有的同名檔，已存在時回 AlreadyExists。
    match publish_new(themes_dir, filename, content.as_bytes()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(format!("Theme file '{filename}' already exists in themes directory"))
        }
        Err(e) => Err(e.to_string()),
    }
}

// 原子寫入共用的暫存檔序號。cargo test 在同一行程內平行呼叫時 pid 相同、時間也可能相同，
// 靠這個行程內遞增的序號保證暫存檔名不撞。
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

// 暫存檔放在目標的同一個目錄：hard_link 與 rename 都不能跨檔案系統，同目錄才保證可行。
// 檔名含 pid、時間與序號，只有本次呼叫知道。開頭的點讓它是隱藏檔；副檔名是 .tmp，
// 而 load_locales 只讀 .json、scan_custom_themes 只讀 .css，萬一殘留也不會被當成語言包或主題。
fn temp_path_for(dir: &std::path::Path, filename: &std::ffi::OsStr) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let mut name = std::ffi::OsString::from(".");
    name.push(filename);
    name.push(format!(".{pid}-{nanos}-{seq}.tmp"));
    dir.join(name)
}

// 在 dir 裡建一個本次呼叫私有的暫存檔，寫完整並 sync 到磁碟後回傳它的路徑。
// sync_all 放在發布之前：不然發布後斷電，目標檔名可能指向還沒落地的空內容。
fn write_temp_file(
    dir: &std::path::Path,
    filename: &std::ffi::OsStr,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    let tmp = temp_path_for(dir, filename);

    // create_new 不覆寫任何既有檔。這裡的 AlreadyExists 代表暫存檔名撞到別的檔，不是
    // 「目標已存在」；改成 Other（訊息不變），呼叫端看到 AlreadyExists 就只會是發布那一步回的。
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                std::io::Error::other(e)
            } else {
                e
            }
        })?;

    // 之後所有清理都只刪 tmp：它是上面 create_new 剛建出來的，檔名含 pid、時間與序號，
    // 只有本次呼叫知道，不可能是使用者的檔。不刪的話會留下截斷的隱藏檔。
    // 刪除本身失敗不影響要回報的結果，一律忽略。
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(file);
    Ok(tmp)
}

// 只在 dir/filename 不存在時，把 bytes 完整地發布成這個檔。目標已存在時回
// ErrorKind::AlreadyExists，目標一個位元組都不動。發布前內容已完整寫進暫存檔，
// 中途被 kill 只會留下隱藏 .tmp，目標檔名不會指向寫一半的內容。
//
// 整個函式對目標只做一次 hard_link，從不對它刪除、寫入、截斷或改名——就算有別的行程
// 在這段期間把使用者的檔放到目標，也不會被我們動到。
fn publish_new(dir: &std::path::Path, filename: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = write_temp_file(dir, std::ffi::OsStr::new(filename), bytes)?;

    // 用 hard_link 發布：link(2) 在目的地已存在時失敗（EEXIST）、不覆寫，而且
    // 「確認不存在＋建立」是同一個原子動作。rename 會直接覆寫既有的目標，不能用。
    let published = std::fs::hard_link(&tmp, dir.join(filename));
    // 發布成功時目標與 tmp 是同一個檔的兩個名字，刪 tmp 只移除暫存名、不影響目標；
    // 刪不掉只會留下一個隱藏 .tmp，不影響功能。
    let _ = std::fs::remove_file(&tmp);
    published
}

// 用 bytes 整份取代 path（不存在就建立）。讀者在任何時間點看到的只會是舊檔或完整的新檔：
// 內容先寫進同目錄的暫存檔並 sync，再用 rename 一次換上。這裡要的就是覆寫，
// 所以跟 publish_new 相反，用 rename 不用 hard_link。
fn replace_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let (Some(dir), Some(filename)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent directory or file name",
        ));
    };
    let tmp = write_temp_file(dir, filename, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        // 理由同 write_temp_file：tmp 只有本次呼叫知道，刪除失敗一律忽略。
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

// ----- Markdown 存檔 -----
//
// 已有的檔：新內容先寫進暫存檔並 sync，再請系統換上（macOS 的 replaceItemAtURL、Windows 的
// ReplaceFileW），權限與延伸屬性由系統搬。不用 replace_atomically：rename 只換內容，
// 使用者設在檔案上的權限、標籤會不見。

type SyncAttempt<'a> = &'a dyn Fn(&std::fs::File) -> io::Result<()>;

// 可以抽換的步驟，測試才能模擬磁碟滿、換檔被拒或換到一半，不必真的弄壞磁碟。
#[derive(Clone, Copy)]
struct SaveSteps<'a> {
    // 寫入內容之前，確認暫存檔可以安全地裝內容、換上去也不會弄丟原檔的東西。
    prepare: &'a dyn Fn(&Staged, &std::fs::File, &Path) -> io::Result<()>,
    write: &'a dyn Fn(&mut std::fs::File, &[u8]) -> io::Result<()>,
    // 依序嘗試，前一個回「不支援」才換下一個。
    sync: &'a [SyncAttempt<'a>],
    // 確認磁碟另外放得下這麼多 bytes，不動原檔的內容與長度。放不下才回空間不足。
    ensure_room: &'a dyn Fn(&std::fs::File, &Path, u64) -> io::Result<()>,
    // 改變檔案長度。撐大時，FAT、exFAT 會當場配置空間，不夠就回錯。
    resize: &'a dyn Fn(&std::fs::File, u64) -> io::Result<()>,
    swap: &'a dyn Fn(&Staged, &Path) -> Result<(), SwapFailure>,
    // 把檔案移到一個空著的名字。名字已經有檔就失敗，不覆蓋。
    place: &'a dyn Fn(&Path, &Path) -> io::Result<()>,
    report_leftover: &'a dyn Fn(&Path, &io::Error),
}

const SAVE_STEPS: SaveSteps<'static> = SaveSteps {
    prepare: &native::prepare,
    write: &|file, bytes| file.write_all(bytes),
    sync: &[
        // macOS 的 sync_all 用 F_FULLFSYNC，只有 APFS、HFS+、FAT、UDF 有實作，其他的改用一般的 fsync。
        &std::fs::File::sync_all,
        #[cfg(target_os = "macos")]
        &native::plain_fsync,
    ],
    ensure_room: &native::ensure_room,
    resize: &std::fs::File::set_len,
    swap: &native::swap,
    place: &native::place,
    report_leftover: &|path, e| {
        eprintln!("save_markdown_file: failed to remove {}: {e}", path.display());
    },
};

// 準備換上去的新檔。
struct Staged {
    tmp: PathBuf,
    // 只為這次存檔建的資料夾（macOS）。
    dir: Option<PathBuf>,
    // 換檔時系統暫放原檔的名字（Windows）。
    backup: Option<PathBuf>,
}

struct SwapFailure {
    error: io::Error,
    // 系統說原檔現在在哪。通常就是原位。
    original_at: Option<PathBuf>,
}

enum ReplaceError {
    // 系統不准在這裡換檔，或這種磁碟不支援。原檔還沒被動過，可以改用直接寫入。
    Refused,
    // 列不出原檔的延伸屬性，系統自己也換不了檔（見 BrokenAttributes）。原檔還沒被動過。
    Broken,
    // 其他失敗，例如空間不足。這時直接寫入會先清空原檔再失敗，不能退回。
    Failed(io::Error),
    // 原檔離開原位又放不回去，或查不出它在哪。暫存檔與備份都要留著，它們可能是唯一的一份。
    Stranded(io::Error),
}

impl ReplaceError {
    // 只用在準備暫存檔與換檔。寫入內容的錯誤不論種類一律是 Failed。
    fn classify(e: io::Error) -> Self {
        if e.get_ref().is_some_and(|inner| inner.is::<BrokenAttributes>()) {
            Self::Broken
        } else if is_denied(&e) || is_unsupported(&e) {
            Self::Refused
        } else {
            Self::Failed(e)
        }
    }
}

// FAT、exFAT 把延伸屬性存在旁邊的 `._檔名`。那個檔壞掉，或是有屬性的名稱含非 ASCII 字元
// （檔本身正常，是系統讀不回自己寫的名稱），都會連有哪些屬性都列不出來，replaceItemAtURL 也一律
// 失敗（實測都是 ENOATTR），但檔案內容照樣寫得進去。
#[derive(Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct BrokenAttributes;

impl std::fmt::Display for BrokenAttributes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the extended attributes of the original file cannot be listed")
    }
}

impl std::error::Error for BrokenAttributes {}

fn is_denied(e: &io::Error) -> bool {
    // Windows：別的程式開著檔案（ERROR_SHARING_VIOLATION、ERROR_LOCK_VIOLATION）、
    // 原檔刪不掉（ERROR_UNABLE_TO_REMOVE_REPLACED，文件保證兩個檔都還在原位）。
    e.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33 | 1175)))
}

fn is_no_space(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)
}

fn is_unsupported(e: &io::Error) -> bool {
    // Windows：ERROR_INVALID_FUNCTION、ERROR_NOT_SUPPORTED、ERROR_CALL_NOT_IMPLEMENTED。
    // macOS：ENOTSUP、EOPNOTSUPP；EXDEV 是系統給的暫存資料夾不在同一個磁碟。
    let codes: &[i32] = if cfg!(windows) { &[1, 50, 120] } else { &[18, 45, 102] };
    e.kind() == io::ErrorKind::Unsupported
        || e.raw_os_error().is_some_and(|code| codes.contains(&code))
}

#[derive(Debug)]
struct SaveFailure {
    error: io::Error,
    // 直接寫入已經動過原檔、又不能確定它完好時是 true。
    original_damaged: bool,
}

impl From<io::Error> for SaveFailure {
    fn from(error: io::Error) -> Self {
        Self { error, original_damaged: false }
    }
}

// 傳給前端的錯誤（src/file.ts 的 SaveError）。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveError {
    message: String,
    original_damaged: bool,
}

// async：存檔要等資料落到磁碟，不能在主執行緒上做。
//
// 權限範圍與 writeTextFile 相同：SafePathBuf 拒絕含 `..` 的路徑，再問同一個 fs scope。
// scope 只追一層 symlink，檔還不存在時只比字面路徑，所以解析出真正要寫的位置後再問一次，
// 連結才不能把寫入帶到範圍外。
#[tauri::command(async)]
fn save_markdown_file<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    path: tauri::path::SafePathBuf,
    contents: String,
) -> Result<(), SaveError> {
    let path: &Path = path.as_ref();
    let scope = app.fs_scope();
    let forbidden = || SaveError {
        message: format!("forbidden path: {}", path.display()),
        original_damaged: false,
    };
    let failed = |e: SaveFailure| SaveError {
        message: format!("failed to save file at path: {} with error: {}", path.display(), e.error),
        original_damaged: e.original_damaged,
    };

    if !scope.is_allowed(path) {
        return Err(forbidden());
    }
    let target = resolve_save_target(path).map_err(|e| failed(e.into()))?;
    if !scope.is_allowed(&target.path) {
        return Err(forbidden());
    }
    save_to(&target, contents.as_bytes(), &SAVE_STEPS).map_err(failed)
}

// 真正要寫的位置。
struct SaveTarget {
    path: PathBuf,
    // 解析時檔還不存在。之後就算出現同名檔也是別人的，只能用「已存在就失敗」建立。
    is_new: bool,
}

// symlink 追到底，資料夾也換成真實路徑。檔可以還不存在。
fn resolve_save_target(path: &Path) -> io::Result<SaveTarget> {
    resolve_with(path, &|path| path.canonicalize())
}

fn resolve_with(
    path: &Path,
    canonicalize: &dyn Fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<SaveTarget> {
    let mut path = path.to_path_buf();
    // 只會從 false 變 true：解析途中才出現的檔，不能當成一開始就在。
    let mut is_new = false;
    // 繞圈的連結 canonicalize 自己會回錯；上限只防解析途中連結一直被改。
    for _ in 0..32 {
        match canonicalize(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => is_new = true,
            // ACL 禁止讀屬性的檔查不到真實路徑，但仍可能寫得進去，改查它的資料夾。
            Err(e) if cfg!(unix) && e.kind() == io::ErrorKind::PermissionDenied => {}
            resolved => return Ok(SaveTarget { path: resolved?, is_new }),
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        match std::fs::read_link(&path) {
            // 相對連結以連結所在的資料夾為準；絕對連結 join 後就是它自己。
            Ok(points_to) => path = dir.join(points_to),
            // 確定不是連結才能用：檔不存在，或系統明說它不是連結。
            Err(e) if e.kind() == io::ErrorKind::NotFound || is_not_a_link(&e) => {
                return Ok(SaveTarget { path: dir.canonicalize()?.join(name), is_new });
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

// read_link 對一般檔的回答：macOS 是 EINVAL，Windows 是 ERROR_NOT_A_REPARSE_POINT。
fn is_not_a_link(e: &io::Error) -> bool {
    e.raw_os_error() == Some(if cfg!(windows) { 4390 } else { 22 })
}

fn save_to(target: &SaveTarget, bytes: &[u8], steps: &SaveSteps) -> Result<(), SaveFailure> {
    if target.is_new {
        return Ok(create_file(&target.path, bytes, steps)?);
    }
    save_file(&target.path, bytes, steps)
}

// target 必須是 resolve_save_target 解析出來的路徑。
fn save_file(target: &Path, bytes: &[u8], steps: &SaveSteps) -> Result<(), SaveFailure> {
    // 換檔只看資料夾的權限，不先確認原檔可寫，唯讀檔會被悄悄蓋掉。只開不寫，不動內容。
    let mut existing = match std::fs::OpenOptions::new().write(true).open(target) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(create_file(target, bytes, steps)?);
        }
        Err(e) => return Err(e.into()),
    };
    // 具名管道、裝置之類沒有「換檔」可言。
    if existing.metadata().is_ok_and(|meta| !meta.is_file()) {
        return Ok((steps.write)(&mut existing, bytes)?);
    }
    drop(existing);

    match replace_file(target, bytes, steps) {
        Ok(()) => Ok(()),
        Err(ReplaceError::Refused) => overwrite_file(target, bytes, steps),
        Err(ReplaceError::Broken) => overwrite_with_copy(target, bytes, steps),
        Err(ReplaceError::Failed(e) | ReplaceError::Stranded(e)) => Err(e.into()),
    }
}

// 目標不存在時直接建在原位，沒有原檔要保護。create_new 讓「不存在才建立」是單一動作：
// 檢查之後才出現的同名檔（例如雲端同步放進來的）會讓它失敗，不會被蓋掉。
fn create_file(target: &Path, bytes: &[u8], steps: &SaveSteps) -> io::Result<()> {
    fill_new(native::create_new(target)?, target, bytes, steps)
}

// file 是剛在 target 建好的空檔。
fn fill_new(
    mut file: std::fs::File,
    target: &Path,
    bytes: &[u8],
    steps: &SaveSteps,
) -> io::Result<()> {
    let left_behind = |e: &io::Error, what: &str, why: &io::Error| {
        (steps.report_leftover)(target, why);
        io::Error::new(e.kind(), format!("{e}; {what} was left at {}", target.display()))
    };

    let written = (steps.write)(&mut file, bytes).and_then(|()| sync_to_disk(&file, steps.sync));
    if let Err(e) = written {
        // 先清空再刪：萬一刪不掉，留下的檔裡也沒有這次的內容。
        let what = if file.set_len(0).is_ok() { "an empty file" } else { "an incomplete file" };
        return Err(match native::discard_created(file, target) {
            Ok(()) => e,
            Err(why) => left_behind(&e, what, &why),
        });
    }
    // 到這裡內容已經完整。查不出名字底下是不是我們的檔時，不能清空也不能刪。
    native::ensure_still_at(&file, target).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound => e,
        _ => left_behind(&e, "an incomplete file", &e),
    })
}

// 先清空再寫，中途失敗會毀掉原檔。只在系統不能換檔時使用，不然那些檔會變成存不了。
//
// 清空之前先確認放得下。只有系統回報空間不足才擋：查不出來（例如 NFS 不支援）就照舊寫，不能讓
// 原本存得了的檔變成存不了。SMB 由伺服器回答，誤報不足時會存不了，但原檔不動；不檢查的話，
// 伺服器真的滿了原檔會變空。確認之後空間仍可能被別的程式用掉，那時原檔還是會受損。
fn overwrite_file(target: &Path, bytes: &[u8], steps: &SaveSteps) -> Result<(), SaveFailure> {
    let mut file = std::fs::OpenOptions::new().write(true).open(target)?;
    if !bytes.is_empty() {
        match (steps.ensure_room)(&file, target, bytes.len() as u64) {
            Err(e) if is_no_space(&e) => return Err(e.into()),
            _ => {}
        }
    }
    file.set_len(0)?;
    (steps.write)(&mut file, bytes)
        .map_err(|error| SaveFailure { error, original_damaged: true })
}

// 不能換檔，但先在旁邊寫好一份完整的新內容，才去動原檔：直接寫入到一半失敗時，使用者手上還有那一份。
//
// 那份放在原檔旁邊、檔名看得見，不放系統的暫存資料夾：那裡是隱藏的，使用者找不到；事後再搬出來
// 也不行，FAT、exFAT 上只能用複製的，磁碟滿的時候正好會失敗。
fn overwrite_with_copy(
    target: &Path,
    bytes: &[u8],
    steps: &SaveSteps,
) -> Result<(), SaveFailure> {
    let copy = target.with_file_name(unsaved_copy_name());
    fill_new(native::create_private(&copy)?, &copy, bytes, steps)?;

    match overwrite_in_place(target, bytes, steps) {
        Err(SaveFailure { error, original_damaged: true }) => {
            let message = format!("{error}; the complete new content is at {}", copy.display());
            Err(SaveFailure {
                error: io::Error::new(error.kind(), message),
                original_damaged: true,
            })
        }
        result => {
            if let Err(e) = std::fs::remove_file(&copy) {
                (steps.report_leftover)(&copy, &e);
            }
            result
        }
    }
}

// 不先清空：新內容比較長時先把原檔撐大，確定放得下才開始改。放不下就縮回去，原本的內容還沒被碰過。
// 回報 original_damaged: false 時，原檔一定跟存檔前一樣，呼叫端會因此刪掉旁邊那份。
fn overwrite_in_place(target: &Path, bytes: &[u8], steps: &SaveSteps) -> Result<(), SaveFailure> {
    let mut file = std::fs::OpenOptions::new().write(true).open(target)?;
    let (old_len, new_len) = (file.metadata()?.len(), bytes.len() as u64);

    if new_len > old_len {
        if let Err(error) = (steps.resize)(&file, new_len) {
            let restored = (steps.resize)(&file, old_len).is_ok()
                && file.metadata().is_ok_and(|meta| meta.len() == old_len);
            // 空間不足以外的錯誤（例如 I/O）不能保證原本的內容還讀得出來。
            let intact = is_no_space(&error) && restored;
            return Err(SaveFailure { error, original_damaged: !intact });
        }
    }
    // 確定原檔也寫到磁碟上了，才算成功。
    (steps.write)(&mut file, bytes)
        .and_then(|()| (steps.resize)(&file, new_len))
        .and_then(|()| sync_to_disk(&file, steps.sync))
        .map_err(|error| SaveFailure { error, original_damaged: true })
}

// 不含原檔名：原檔名已接近長度上限時，加上去就建不出來。
fn unsaved_copy_name() -> String {
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let since_epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let nanos = since_epoch.map(|d| d.as_nanos()).unwrap_or(0);
    format!("plume-unsaved-{}-{nanos}-{seq}.md", std::process::id())
}

fn replace_file(target: &Path, bytes: &[u8], steps: &SaveSteps) -> Result<(), ReplaceError> {
    let (staged, file) = native::stage(target).map_err(ReplaceError::classify)?;
    let result = fill_and_swap(&staged, file, target, bytes, steps);
    if !matches!(result, Err(ReplaceError::Stranded(_))) {
        clean_up(&staged, result.is_ok(), steps);
    }
    result
}

fn fill_and_swap(
    staged: &Staged,
    mut file: std::fs::File,
    target: &Path,
    bytes: &[u8],
    steps: &SaveSteps,
) -> Result<(), ReplaceError> {
    (steps.prepare)(staged, &file, target).map_err(ReplaceError::classify)?;
    (steps.write)(&mut file, bytes)
        .and_then(|()| sync_to_disk(&file, steps.sync))
        .map_err(ReplaceError::Failed)?;
    drop(file);
    (steps.swap)(staged, target).or_else(|failure| recover(staged, target, failure, steps))
}

enum Presence {
    Present,
    Missing,
    // 查詢本身失敗，例如沒有權限或磁碟出錯。不能當成在，也不能當成不在。
    Unknown,
}

fn presence(path: &Path) -> Presence {
    match path.symlink_metadata() {
        Ok(_) => Presence::Present,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Presence::Missing,
        Err(_) => Presence::Unknown,
    }
}

// 同一個位置可以有不同寫法（/var 與 /private/var）。查不出來回 None。
fn is_same_place(a: &Path, b: &Path) -> Option<bool> {
    Some(a.canonicalize().ok()? == b.canonicalize().ok()?)
}

// 換檔失敗後，確保原本的檔名底下是完整的舊內容或新內容。做不到或查不出來，就保留所有檔案
// 並說出位置。
fn recover(
    staged: &Staged,
    target: &Path,
    failure: SwapFailure,
    steps: &SaveSteps,
) -> Result<(), ReplaceError> {
    use Presence::{Missing, Present, Unknown};
    let SwapFailure { error, original_at } = failure;
    // 原檔可能被移去的地方。系統回報的位置可能就是原位。
    let away = original_at.or_else(|| staged.backup.clone()).filter(|away| away != target);
    let stranded = |original: String| {
        let tmp = staged.tmp.display();
        let message = format!("{error}; {original} and the new content is at {tmp}");
        Err(ReplaceError::Stranded(io::Error::new(error.kind(), message)))
    };

    let here = presence(target);
    let away = away.as_deref().map(|away| match (&here, presence(away)) {
        (Present, Present) => match is_same_place(away, target) {
            Some(true) => (away, Missing), // 就是原位，沒有被移去別處
            Some(false) => (away, Present),
            None => (away, Unknown),
        },
        (_, state) => (away, state),
    });

    match (here, away) {
        (Present, None | Some((_, Missing))) => Err(ReplaceError::classify(error)),
        // 原檔不見了，手上完整的只剩新內容，放上去就等於存檔成功。
        (Missing, None | Some((_, Missing))) => (steps.place)(&staged.tmp, target)
            .or_else(|_| stranded("the original file is gone".into())),
        (Missing, Some((away, Present))) if (steps.place)(away, target).is_ok() => {
            Err(ReplaceError::Failed(error))
        }
        (Present | Missing, Some((away, Present))) => {
            stranded(format!("the original file is now at {}", away.display()))
        }
        (Unknown, None) => stranded(format!("the original file may be at {}", target.display())),
        (_, Some((away, _))) => stranded(format!(
            "the original file may be at {} or {}",
            target.display(),
            away.display()
        )),
    }
}

// 只刪這次存檔自己建的東西。刪不掉不影響存檔結果，但要留下紀錄。
fn clean_up(staged: &Staged, swapped: bool, steps: &SaveSteps) {
    let report = |path: &Path, result: io::Result<()>| match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => (steps.report_leftover)(path, &e),
        _ => {}
    };
    report(&staged.tmp, std::fs::remove_file(&staged.tmp));
    // 備份是原檔，確定新內容已經換上才能刪。
    if let Some(backup) = staged.backup.as_deref().filter(|_| swapped) {
        report(backup, std::fs::remove_file(backup));
    }
    // 不用 remove_dir_all：裡面若還有東西，可能是系統移過去的原檔。
    if let Some(dir) = &staged.dir {
        report(dir, std::fs::remove_dir(dir));
    }
}

// 有些網路磁碟不支援 sync。舊的存檔方式從不 sync，不能因為多了這一步就讓那些檔存不了，
// 所以全部都不支援也不算失敗；空間不足、I/O 錯誤照樣回報。
fn sync_to_disk(file: &std::fs::File, attempts: &[SyncAttempt]) -> io::Result<()> {
    // macOS 另有 EINVAL、ENOTTY。
    let unsupported = |e: &io::Error| {
        is_unsupported(e) || (cfg!(unix) && matches!(e.raw_os_error(), Some(22 | 25)))
    };
    for attempt in attempts {
        match attempt(file) {
            Err(e) if unsupported(&e) => {}
            result => return result,
        }
    }
    Ok(())
}

#[cfg(unix)]
fn is_same_file(file: &std::fs::File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (ours, there) = (file.metadata()?, path.symlink_metadata()?);
    Ok((ours.dev(), ours.ino()) == (there.dev(), there.ino()))
}

// 給不支援「不覆蓋改名」的磁碟用。硬連結與改名一樣不換檔案本身，權限都在；
// 連硬連結都沒有的（FAT、exFAT）才複製內容。
#[cfg(unix)]
fn link_or_copy_new(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => copy_new(from, to)?,
    }
    // 內容已經在新名字底下，舊名字刪不掉只是多一份。
    if let Err(e) = std::fs::remove_file(from) {
        (SAVE_STEPS.report_leftover)(from, &e);
    }
    Ok(())
}

#[cfg(unix)]
fn copy_new(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = std::fs::File::open(from)?;
    let mut file = native::create_private(to)?;
    native::carry_attributes(from, &file)
        .and_then(|()| io::copy(&mut source, &mut file))
        .and_then(|_| sync_to_disk(&file, SAVE_STEPS.sync))
        .or_else(|e| {
            let _ = file.set_len(0);
            native::discard_created(file, to)?;
            Err(e)
        })
}

// 暫存檔的權限是不是只有建立者能用。輸入是系統以 SDDL 寫法列出的 DACL：開頭是旗標
// （P 代表不接受資料夾的權限），後面每個括號一條規則。
#[cfg(any(windows, test))]
fn is_private_dacl(sddl: &str) -> bool {
    sddl.strip_prefix("D:")
        .and_then(|dacl| dacl.split_once('('))
        .is_some_and(|(flags, rules)| flags.contains('P') && rules == "A;;FA;;;OW)")
}

// 寫入內容之前，確認 Windows 的暫存檔只有建立者能用。has_acls 是「這個磁碟有沒有權限機制」，
// 查不到也不放棄（SMB 不支援查詢磁碟資訊），直接看暫存檔的權限。
//
// 確認不了一律回 PermissionDenied，呼叫端會改走直接寫入。那條路會清空原檔，所以只有「這裡不支援
// 或不准查詢」才算確認不了；其他錯誤（空間不足、I/O、網路中斷）原樣回報。
#[cfg(any(windows, test))]
fn ensure_private(
    has_acls: io::Result<bool>,
    dacl: impl FnOnce() -> io::Result<String>,
) -> io::Result<()> {
    let unconfirmed = |why: String| io::Error::new(io::ErrorKind::PermissionDenied, why);
    match has_acls {
        // FAT、exFAT：沒有東西可確認。
        Ok(false) => return Ok(()),
        Err(e) if !is_query_refused(&e) => return Err(e),
        Ok(true) | Err(_) => {}
    }
    match dacl() {
        Ok(dacl) if is_private_dacl(&dacl) => Ok(()),
        Ok(dacl) => Err(unconfirmed(format!("the temporary file is not private: {dacl}"))),
        Err(e) if is_query_refused(&e) => Err(unconfirmed(e.to_string())),
        Err(e) => Err(e),
    }
}

// 只用在 ensure_private，不要併進 is_unsupported：例如 87 在別的步驟可能是程式用錯，不能因此清空原檔。
#[cfg(any(windows, test))]
fn is_query_refused(e: &io::Error) -> bool {
    const CODES: [i32; 8] = [
        1,    // ERROR_INVALID_FUNCTION
        5,    // ERROR_ACCESS_DENIED
        50,   // ERROR_NOT_SUPPORTED
        87,   // ERROR_INVALID_PARAMETER
        120,  // ERROR_CALL_NOT_IMPLEMENTED
        124,  // ERROR_INVALID_LEVEL：對方不支援這一種查詢
        1314, // ERROR_PRIVILEGE_NOT_HELD
        1350, // ERROR_NO_SECURITY_ON_OBJECT：這個檔沒有權限資料
    ];
    e.raw_os_error().is_some_and(|code| CODES.contains(&code))
}

// 系統回報的可用空間夠不夠。總容量是 0 等於沒有回答（有些網路或虛擬磁碟會這樣），不能當成滿了。
#[cfg(any(windows, test))]
fn check_free_space(available: u64, total: u64, needed: u64) -> io::Result<()> {
    if total == 0 {
        Err(io::ErrorKind::Unsupported.into())
    } else if available < needed {
        Err(io::ErrorKind::StorageFull.into())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use objc2::{rc::autoreleasepool, Message};
    use objc2_foundation::{
        NSError, NSFileManager, NSFileManagerItemReplacementOptions, NSPOSIXErrorDomain,
        NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSUnderlyingErrorKey, NSURL,
    };
    use std::ffi::{c_int, c_void, CStr, CString};
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::os::unix::{
        ffi::OsStrExt,
        fs::{fchown, MetadataExt, OpenOptionsExt},
    };

    // <sys/acl.h>，在每個程式必定連結的 libSystem 裡。libc crate 沒有這幾個。
    extern "C" {
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_get_fd(fd: c_int) -> *mut c_void;
        fn acl_set_fd(fd: c_int, acl: *mut c_void) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }

    fn check(result: c_int) -> io::Result<()> {
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn c_path(path: &Path) -> io::Result<CString> {
        Ok(CString::new(path.as_os_str().as_bytes())?)
    }

    pub fn plain_fsync(file: &File) -> io::Result<()> {
        // SAFETY：fd 在呼叫期間開著。
        check(unsafe { libc::fsync(file.as_raw_fd()) })
    }

    // 暫存檔放在系統給的專用資料夾，不放原檔旁邊：放旁邊會繼承那個資料夾的 ACL，
    // 可能多出讀寫權，也可能變成刪不掉。
    pub fn stage(target: &Path) -> io::Result<(Staged, File)> {
        ensure_deletable(target)?;
        let dir = replacement_dir(target)?;
        let tmp = dir.join("plume-save");
        match create_private(&tmp) {
            Ok(file) => Ok((Staged { tmp, dir: Some(dir), backup: None }, file)),
            Err(e) => {
                let _ = std::fs::remove_dir(&dir);
                Err(e)
            }
        }
    }

    pub fn create_private(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
    }

    // ACL 可以禁止刪除一個檔，這種檔換不掉。要先知道：系統換檔時會先把那條 ACL 搬到暫存檔，
    // 失敗之後連暫存檔都會刪不掉。
    fn ensure_deletable(target: &Path) -> io::Result<()> {
        const DELETE_OK: c_int = 1 << 12; // <sys/unistd.h> 的 _DELETE_OK

        let path = c_path(target)?;
        // SAFETY：path 是以 NUL 結尾、呼叫期間都有效的字串。
        match check(unsafe { libc::access(path.as_ptr(), DELETE_OK) }) {
            Err(e) if is_denied(&e) => Err(e),
            // 其他錯誤代表檔案系統答不出來，交給真正的換檔判定。
            _ => Ok(()),
        }
    }

    // 擁有者或群組換不回來時，系統仍會回報換檔成功，但權限已經縮成暫存檔的 0600
    // （實測：群組 wheel、0660 的檔）。先確認換得回來，不行就不換檔。
    pub fn prepare(_staged: &Staged, file: &File, target: &Path) -> io::Result<()> {
        let (ours, original) = (file.metadata()?, target.metadata()?);
        if (ours.uid(), ours.gid()) != (original.uid(), original.gid()) {
            fchown(file, Some(original.uid()), Some(original.gid()))?;
        }
        carry_attributes(target, file)
    }

    // 系統換檔會丟掉一部分延伸屬性（實測：資源分支、FinderInfo、TextEncoding、quarantine，
    // 以及名稱帶 #C、#N 旗標的）。先放到暫存檔上，換檔後就全部都在；而且出錯時原檔還沒被動過。
    pub fn carry_attributes(from: &Path, file: &File) -> io::Result<()> {
        carry_with(from, file, list_names, set_attribute)
    }

    pub fn carry_with(
        from: &Path,
        file: &File,
        list: impl Fn(&CStr) -> io::Result<Vec<u8>>,
        set: impl Fn(&File, &CStr, &[u8]) -> io::Result<bool>,
    ) -> io::Result<()> {
        let path = c_path(from)?;
        let names = list_result(list(&path))?;
        for name in names.split_inclusive(|&byte| byte == 0) {
            let name = CStr::from_bytes_with_nul(name).map_err(io::Error::other)?;
            // SAFETY：path、name 以 NUL 結尾；緩衝區與長度由 read_all 配對。
            let value = read_all(|buffer, size| unsafe {
                libc::getxattr(path.as_ptr(), name.as_ptr(), buffer, size, 0, libc::XATTR_NOFOLLOW)
            })?;
            if set(file, name, &value)? {
                ensure_stored(file, name, value.len())?;
            }
        }
        Ok(())
    }

    pub fn list_names(path: &CStr) -> io::Result<Vec<u8>> {
        // SAFETY：path 以 NUL 結尾；緩衝區與長度由 read_all 配對。
        read_all(|buffer, size| unsafe {
            libc::listxattr(path.as_ptr(), buffer.cast(), size, libc::XATTR_NOFOLLOW)
        })
    }

    pub fn list_result(names: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
        match names {
            // 這種磁碟沒有延伸屬性。
            Err(e) if is_unsupported(&e) => Ok(Vec::new()),
            Err(e) if e.raw_os_error() == Some(libc::ENOATTR) => {
                Err(io::Error::other(BrokenAttributes))
            }
            names => names,
        }
    }

    // HFS+ 空間不夠放資源分支時，fsetxattr 仍回報成功，其實什麼都沒存（實測：讀回來是不存在），
    // 所以設完要核對。只比大小：FinderInfo 之類系統可能調整內容。
    fn ensure_stored(file: &File, name: &CStr, expected: usize) -> io::Result<()> {
        // 其他 com.apple.* 由系統管理，可能被改寫或略過（例如 provenance、quarantine），不能因此擋下存檔。
        const USER_DATA: [&[u8]; 4] = [
            b"com.apple.ResourceFork",
            b"com.apple.FinderInfo",
            b"com.apple.TextEncoding",
            b"com.apple.metadata:",
        ];
        let bytes = name.to_bytes();
        if bytes.starts_with(b"com.apple.") && !USER_DATA.iter().any(|&own| bytes.starts_with(own)) {
            return Ok(());
        }
        // SAFETY：name 以 NUL 結尾，fd 在呼叫期間開著；只問大小，不給緩衝區。
        let size = unsafe {
            libc::fgetxattr(file.as_raw_fd(), name.as_ptr(), std::ptr::null_mut(), 0, 0, 0)
        };
        let stored = usize::try_from(size).map_err(|_| io::Error::last_os_error());
        match stored {
            Ok(size) if size == expected => Ok(()),
            Err(e) if e.raw_os_error() != Some(libc::ENOATTR) => Err(e),
            _ => Err(io::Error::new(
                io::ErrorKind::StorageFull,
                format!("no space left to keep the extended attribute {name:?}"),
            )),
        }
    }

    // 真的向磁碟要一次空間：可用空間的數字不可靠（APFS 有可清除空間與快照），用 ftruncate 撐大
    // 在 APFS 也一律成功。要不到時檔案完全沒變。
    //
    // 要到的空間不必另外放掉：呼叫端接著清空檔案就會一起釋放；原檔本來就是空的時候清空不會釋放
    // （實測 APFS），但剛好由新內容用掉。
    pub fn ensure_room(file: &File, _target: &Path, len: u64) -> io::Result<()> {
        let mut request = libc::fstore_t {
            // 一定要全部要到才算。不給的話，空間不足時會先拿走剩下的。
            fst_flags: libc::F_ALLOCATEALL,
            fst_posmode: libc::F_PEOFPOSMODE,
            fst_offset: 0,
            fst_length: len.try_into().map_err(io::Error::other)?,
            fst_bytesalloc: 0,
        };
        // SAFETY：fd 在呼叫期間開著；request 是 F_PREALLOCATE 要求的型別，呼叫期間有效。
        let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &mut request) };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    // 先問大小再讀。兩次之間變大就重來。
    fn read_all(call: impl Fn(*mut c_void, usize) -> isize) -> io::Result<Vec<u8>> {
        let length = |result: isize| {
            usize::try_from(result).map_err(|_| io::Error::last_os_error())
        };
        loop {
            let mut buffer = vec![0; length(call(std::ptr::null_mut(), 0))?];
            match length(call(buffer.as_mut_ptr().cast(), buffer.len())) {
                Err(e) if e.raw_os_error() == Some(libc::ERANGE) => {}
                read => {
                    buffer.truncate(read?);
                    return Ok(buffer);
                }
            }
        }
    }

    // 回傳 false：系統不准設這個屬性，已經略過，不必再核對有沒有存進去。
    pub fn set_attribute(file: &File, name: &CStr, value: &[u8]) -> io::Result<bool> {
        // SAFETY：name 以 NUL 結尾，value 的指標與長度來自同一個 slice，fd 在呼叫期間開著。
        let result = check(unsafe {
            let value = (value.as_ptr().cast(), value.len());
            libc::fsetxattr(file.as_raw_fd(), name.as_ptr(), value.0, value.1, 0, 0)
        });
        match result {
            // 暫存檔是自己建的，這時的 EPERM 代表這個屬性由系統管理、一般程式一律不能設。
            Err(e) if e.raw_os_error() == Some(libc::EPERM)
                && name.to_bytes().starts_with(b"com.apple.") =>
            {
                eprintln!("save_markdown_file: {name:?} is managed by the system: {e}");
                Ok(false)
            }
            // 放不進暫存檔就不能換檔，但直接寫入不會動到它。
            Err(e) if matches!(
                e.raw_os_error(),
                Some(libc::E2BIG | libc::ENAMETOOLONG | libc::EINVAL)
            ) =>
            {
                Err(io::Error::new(io::ErrorKind::Unsupported, e))
            }
            result => result.map(|()| true),
        }
    }

    pub fn place(from: &Path, to: &Path) -> io::Result<()> {
        let (source, destination) = (c_path(from)?, c_path(to)?);
        // SAFETY：兩個字串都以 NUL 結尾、呼叫期間都有效。
        match check(unsafe {
            libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL)
        }) {
            Err(e) if is_unsupported(&e) => link_or_copy_new(from, to),
            result => result,
        }
    }

    fn replacement_dir(target: &Path) -> io::Result<PathBuf> {
        autoreleasepool(|_| {
            let url = file_url(target)?;
            NSFileManager::defaultManager()
                .URLForDirectory_inDomain_appropriateForURL_create_error(
                    NSSearchPathDirectory::ItemReplacementDirectory,
                    NSSearchPathDomainMask::UserDomainMask,
                    Some(&url),
                    true,
                )
                .map_err(|e| io_error(&e))?
                .to_file_path()
                .ok_or_else(|| io::ErrorKind::InvalidData.into())
        })
    }

    pub fn swap(staged: &Staged, target: &Path) -> Result<(), SwapFailure> {
        let invalid = |error| SwapFailure { error, original_at: None };
        autoreleasepool(|_| {
            let original = file_url(target).map_err(invalid)?;
            let new = file_url(&staged.tmp).map_err(invalid)?;
            NSFileManager::defaultManager()
                .replaceItemAtURL_withItemAtURL_backupItemName_options_resultingItemURL_error(
                    &original,
                    &new,
                    None,
                    NSFileManagerItemReplacementOptions::empty(),
                    None,
                )
                .map_err(|e| swap_failure(&e))
        })
    }

    pub fn swap_failure(e: &NSError) -> SwapFailure {
        let key = NSString::from_str("NSFileOriginalItemLocationKey");
        let original_at = e
            .userInfo()
            .objectForKey(&key)
            .and_then(|value| value.downcast::<NSURL>().ok())
            .and_then(|url| url.to_file_path());
        SwapFailure { error: io_error(e), original_at }
    }

    fn file_url(path: &Path) -> io::Result<objc2::rc::Retained<NSURL>> {
        NSURL::from_file_path(path).ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }

    // Foundation 的錯誤一層包一層，最裡面的 POSIX 錯誤碼才分得出是權限還是空間不足。
    fn io_error(e: &NSError) -> io::Error {
        let mut current = e.retain();
        loop {
            // SAFETY：兩個都是 Foundation 的字串常數。
            let (posix, underlying) = unsafe { (NSPOSIXErrorDomain, NSUnderlyingErrorKey) };
            if &*current.domain() == posix {
                return io::Error::from_raw_os_error(current.code() as i32);
            }
            let inner = current.userInfo().objectForKey(underlying);
            match inner.and_then(|value| value.downcast::<NSError>().ok()) {
                Some(inner) => current = inner,
                None => return io::Error::other(e.localizedDescription().to_string()),
            }
        }
    }

    pub fn create_new(target: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new().write(true).create_new(true).open(target)
    }

    pub fn ensure_still_at(file: &File, target: &Path) -> io::Result<()> {
        if is_same_file(file, target)? {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, "the file was replaced while saving"))
        }
    }

    // 同一個名字可能已經換成別人的檔，確認還是自己建的那個才刪。
    pub fn discard_created(file: File, target: &Path) -> io::Result<()> {
        match is_same_file(&file, target) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
        std::fs::remove_file(target).or_else(|denied| {
            // 資料夾可以讓新檔繼承「禁止刪除」，拿掉檔案的 ACL 就能刪。資料夾若也禁止刪子項目，
            // 還是會刪不掉，這時要把 ACL 放回去：裡面可能有「禁止別人讀」。讀不到就放不回去，不動它。
            let Ok(acl) = Acl::of(&file) else {
                return Err(denied);
            };
            Acl::empty()?.apply_to(&file)?;
            std::fs::remove_file(target).or_else(|e| {
                acl.apply_to(&file)?;
                Err(e)
            })
        })
    }

    struct Acl(*mut c_void);

    impl Acl {
        // 沒有 ACL 時也是錯誤（ENOENT）。
        fn of(file: &File) -> io::Result<Self> {
            // SAFETY：fd 在呼叫期間開著。
            Self::checked(unsafe { acl_get_fd(file.as_raw_fd()) })
        }

        fn empty() -> io::Result<Self> {
            // SAFETY：只配置記憶體。
            Self::checked(unsafe { acl_init(0) })
        }

        fn checked(acl: *mut c_void) -> io::Result<Self> {
            if acl.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(acl))
            }
        }

        fn apply_to(&self, file: &File) -> io::Result<()> {
            // SAFETY：self.0 在 drop 之前都有效；fd 在呼叫期間開著。
            check(unsafe { acl_set_fd(file.as_raw_fd(), self.0) })
        }
    }

    impl Drop for Acl {
        fn drop(&mut self) {
            // SAFETY：指標由 acl_get_fd 或 acl_init 配置，只釋放這一次。
            unsafe { acl_free(self.0) };
        }
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::fs::File;
    use std::os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    };
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{LocalFree, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileDispositionInfo, GetDiskFreeSpaceExW, GetVolumeInformationByHandleW,
        MoveFileExW, ReplaceFileW, SetFileInformationByHandle, CREATE_NEW, DELETE, FILE_ATTRIBUTE_NORMAL,
        FILE_DISPOSITION_INFO, FILE_SHARE_READ, READ_CONTROL,
    };
    use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn check(result: windows_sys::core::BOOL) -> io::Result<()> {
        if result != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    // ReplaceFileW 要求三個檔在同一個磁碟，所以暫存檔與備份都放在原檔旁邊。
    // 檔名不含原檔名：原檔名已接近上限時，加上前後綴就建不出來。
    pub fn stage(target: &Path) -> io::Result<(Staged, File)> {
        let dir = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let tmp = temp_path_for(dir, std::ffi::OsStr::new("plume-save"));
        let backup = temp_path_for(dir, std::ffi::OsStr::new("plume-backup"));
        let file = create_private(&tmp)?;
        Ok((Staged { tmp, dir: None, backup: Some(backup) }, file))
    }

    // 照一般方式建立會繼承資料夾的權限，可能讓別人讀得到，也可能變成刪不掉。事後再改也不行：
    // 中間那一瞬間別人就能先開好。所以建立的同時就給「只有建立者能用、不接受繼承」的權限；
    // 換檔時 ReplaceFileW 會再換成原檔的權限。
    pub fn create_private(path: &Path) -> io::Result<File> {
        let sddl = wide("D:P(A;;FA;;;OW)".as_ref());
        let path = wide(path.as_os_str());
        let mut descriptor = null_mut();
        // SAFETY：字串都以 NUL 結尾；descriptor 由系統配置，用完以 LocalFree 釋放；
        // handle 確認有效後交給 File，由它關閉。
        unsafe {
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ))?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE | READ_CONTROL,
                FILE_SHARE_READ,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            let created = if handle == INVALID_HANDLE_VALUE {
                Err(io::Error::last_os_error())
            } else {
                Ok(File::from_raw_handle(handle))
            };
            LocalFree(descriptor);
            created
        }
    }

    // 有些檔案伺服器會收下建立請求卻不照給的權限做，所以寫內容之前從 handle 讀回來確認。
    pub fn prepare(_staged: &Staged, file: &File, _target: &Path) -> io::Result<()> {
        let mut flags = 0;
        // SAFETY：handle 在呼叫期間開著；不需要的輸出依文件給 NULL。
        let queried = check(unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            )
        });
        ensure_private(queried.map(|()| flags & FILE_PERSISTENT_ACLS != 0), || dacl(file))
    }

    // 只查詢，不碰原檔：用 FileAllocationInfo 預訂空間的話，設得比檔案短會直接截斷它。
    // 查到的是這個使用者能用的空間，有配額時已經算進去。
    pub fn ensure_room(_file: &File, target: &Path, len: u64) -> io::Result<()> {
        let folder = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        // 文件要求 UNC 路徑以反斜線結尾。join("") 只在還沒有的時候補上。
        let folder = wide(folder.join("").as_os_str());
        let (mut available, mut total) = (0, 0);
        // SAFETY：folder 以 NUL 結尾、呼叫期間有效；不需要的輸出依文件給 NULL。
        check(unsafe {
            GetDiskFreeSpaceExW(folder.as_ptr(), &mut available, &mut total, null_mut())
        })?;
        check_free_space(available, total, len)
    }

    // 檔案目前的 DACL，SDDL 寫法。
    pub fn dacl(file: &File) -> io::Result<String> {
        let (mut descriptor, mut text) = (null_mut(), null_mut());
        // SAFETY：handle 在呼叫期間開著；descriptor 與 text 由系統配置，用完以 LocalFree 釋放；
        // text 轉換成功時以 NUL 結尾。
        unsafe {
            let code = GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            );
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let converted = check(ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                null_mut(),
            ));
            LocalFree(descriptor);
            // 只是在記憶體裡轉換，不是磁碟出錯：轉不出來等於沒有可確認的權限。
            if converted.is_err() {
                return Ok(String::new());
            }
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(sddl)
        }
    }

    // 不給 MOVEFILE_REPLACE_EXISTING：名字已經有檔就失敗。std::fs::rename 會覆蓋，不能用。
    pub fn place(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (wide(from.as_os_str()), wide(to.as_os_str()));
        // SAFETY：字串都以 NUL 結尾、呼叫期間都有效。
        check(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) })
    }

    // 一定要給備份檔名：沒給的話，某些失敗會讓原檔直接消失。給了之後最壞是原檔留在備份檔名，
    // recover 會把它放回去。不忽略合併錯誤，否則權限沒搬成也會回報成功。
    pub fn swap(staged: &Staged, target: &Path) -> Result<(), SwapFailure> {
        let (original, new) = (wide(target.as_os_str()), wide(staged.tmp.as_os_str()));
        let backup = staged.backup.as_ref().map(|path| wide(path.as_os_str()));
        // SAFETY：字串都以 NUL 結尾、呼叫期間都有效；最後兩個參數是保留欄位，必須是 NULL。
        check(unsafe {
            ReplaceFileW(
                original.as_ptr(),
                new.as_ptr(),
                backup.as_ref().map_or(null(), |path| path.as_ptr()),
                0,
                null(),
                null(),
            )
        })
        .map_err(|error| SwapFailure { error, original_at: None })
    }

    // 建立時就要到刪除權：資料夾若讓新檔繼承「禁止刪除」，事後再開就要不到了。
    // 不分享寫入與刪除，寫入期間別人就換不掉這個檔。
    pub fn create_new(target: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_WRITE | DELETE)
            .share_mode(FILE_SHARE_READ)
            .open(target)
    }

    pub fn ensure_still_at(_file: &File, _target: &Path) -> io::Result<()> {
        Ok(())
    }

    // 用建立時的 handle 刪，不會刪到別人的檔。handle 關閉時才真的消失。
    pub fn discard_created(file: File, _target: &Path) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY：handle 在呼叫期間開著；info 的型別與大小符合 FileDispositionInfo 的要求。
        check(unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        })
    }
}

// 不出貨的平台（Linux）：只求編得起來，一律走直接寫入。
#[cfg(not(any(target_os = "macos", windows)))]
mod native {
    use super::*;
    use std::fs::File;
    use std::os::unix::fs::OpenOptionsExt;

    pub fn create_private(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
    }

    pub fn stage(_target: &Path) -> io::Result<(Staged, File)> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn prepare(_staged: &Staged, _file: &File, _target: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn swap(_staged: &Staged, _target: &Path) -> Result<(), SwapFailure> {
        Err(SwapFailure { error: io::ErrorKind::Unsupported.into(), original_at: None })
    }

    pub fn carry_attributes(_from: &Path, _file: &File) -> io::Result<()> {
        Ok(())
    }

    pub fn ensure_room(_file: &File, _target: &Path, _len: u64) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn place(from: &Path, to: &Path) -> io::Result<()> {
        link_or_copy_new(from, to)
    }

    pub fn create_new(target: &Path) -> io::Result<File> {
        File::create_new(target)
    }

    pub fn ensure_still_at(_file: &File, _target: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn discard_created(file: File, target: &Path) -> io::Result<()> {
        if is_same_file(&file, target)? {
            std::fs::remove_file(target)?;
        }
        Ok(())
    }
}

// 把 seeds 裡缺的檔種進 dir，回傳每一份失敗的「檔名: 原因」。逐份獨立，一份失敗不擋其他份。
// 不依賴 AppHandle，方便單元測試。
//
// 用 publish_new 而不是直接寫：直接寫到一半被 kill 會留下截斷檔，而下面的 exists()
// 會讓它永遠不再重種。
fn seed_missing(dir: &std::path::Path, seeds: &[(&str, &str)]) -> Vec<String> {
    let mut errors = Vec::new();
    for &(filename, content) in seeds {
        // 快速路徑：絕大多數啟動時種子都已存在，不必每次建一個暫存檔再被 hard_link 拒絕。
        // 真正保證「不覆寫使用者的檔」的是 publish_new，不是這個檢查。
        if dir.join(filename).exists() {
            continue;
        }
        match publish_new(dir, filename, content.as_bytes()) {
            Ok(()) => {}
            // exists() 之後才被放進來的檔：照樣是使用者的，算跳過不算失敗。
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => errors.push(format!("{filename}: {e}")),
        }
    }
    errors
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_persisted_scope::init())
        .plugin(tauri_plugin_opener::init())
        .manage(OpenedUrls(Mutex::new(None)))
        .manage(ApprovedRoots(Mutex::new(HashSet::new())))
        .invoke_handler(tauri::generate_handler![
            grant_scope,
            get_opened_urls,
            list_codex_files,
            pick_codex_root,
            load_locales,
            open_locales_dir,
            delete_codex_folder,
            load_custom_themes,
            open_themes_dir,
            import_theme_file,
            copy_builtin_theme_template,
            save_markdown_file
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // 啟動載入持久化的冊白名單（決策 50；fail-safe 回空集合，不阻斷啟動）。
    {
        let loaded = load_approved_roots(app.handle());
        *app.state::<ApprovedRoots>().0.lock().unwrap() = loaded;
    }

    // Windows: file path comes as CLI argument (RunEvent::Opened is macOS-only)
    #[cfg(target_os = "windows")]
    {
        if let Some(path_str) = std::env::args().nth(1) {
            let path = PathBuf::from(&path_str);
            if is_markdown(&path) {
                if let Ok(url) = tauri::Url::from_file_path(&path) {
                    app.state::<OpenedUrls>().0.lock().unwrap().replace(vec![url]);
                }
            }
        }
    }

    app.run(|app_handle, event| {
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
        if let tauri::RunEvent::Opened { urls } = event {
            let md_urls: Vec<tauri::Url> = urls
                .into_iter()
                .filter(|url| {
                    url.to_file_path()
                        .ok()
                        .map(|p| is_markdown(&p))
                        .unwrap_or(false)
                })
                .collect();
            if md_urls.is_empty() {
                return;
            }
            let paths: Vec<String> = md_urls
                .iter()
                .filter_map(|url| url.to_file_path().ok())
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            app_handle
                .state::<OpenedUrls>()
                .0
                .lock()
                .unwrap()
                .replace(md_urls);
            let _ = app_handle.emit("file-open", &paths);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // 漏一份 SEEDS，新使用者就永遠拿不到那個語言的種子檔，而且沒有任何錯誤訊號。
    // 對真實目錄做雙向斷言——先前這條守在 TS 側 grep lib.rs 原始碼，擋不住把檔名
    // 改成 "ja.json.disabled"（字串仍在）或用區塊註解包住整張表。
    #[test]
    fn seeds_cover_every_locale_file() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../locales");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .expect("locales dir should exist")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".json"))
            .collect();
        on_disk.sort();

        let mut seeded: Vec<String> = SEEDS.iter().map(|(name, _)| name.to_string()).collect();
        seeded.sort();

        assert_eq!(seeded, on_disk, "SEEDS 與 locales/ 目錄不同步");
    }

    // include_str! 只保證檔案存在，不保證內容是合法 JSON。種下壞檔的話 load_locales
    // 的讀取端會 serde 解析失敗然後靜默 skip，而 exists() 讓它永遠不再重種。
    #[test]
    fn seeded_content_parses_as_json() {
        for (name, content) in SEEDS {
            serde_json::from_str::<serde_json::Value>(content)
                .unwrap_or_else(|e| panic!("{name} 不是合法 JSON: {e}"));
        }
    }

    // 檔名會成為前端 allLocales 的 key，`__proto__.json` 能穿到 Object.prototype。
    #[test]
    fn rejects_prototype_polluting_locale_names() {
        for bad in ["__proto__", "constructor", "prototype"] {
            assert!(is_unsafe_locale_key(bad), "{bad} 應被擋下");
        }
        for good in ["zh_Hant", "en", "zh_Hans", "ja", "ko"] {
            assert!(!is_unsafe_locale_key(good), "{good} 不該被擋");
        }
    }

    // 每一條都是實測確認過會發出真實外連請求的形式（2026-07-26 取證，
    // 瀏覽器引擎 + 本地 server 收證）。CSP 的 img-src 含萬用 `https:`，擋不住這些。
    #[test]
    fn rejects_proven_exfiltration_payloads() {
        let payloads = [
            // 直接形式
            r#"@import "https://evil.example/x.css";"#,
            r#"body { background: url("https://evil.example/leak.png"); }"#,
            r#"body { background: url(//evil.example/leak.png); }"#,
            // 註解前綴讓 @import 躲過行首比對
            r#"/*x*/@import "https://evil.example/x.css";"#,
            r#"/*a*/ @import "https://evil.example/x.css";"#,
            // escape 偽裝 url()
            r#"body { background: \75 rl("https://evil.example/leak.png"); }"#,
            // 二階 escape：解一次得 \75 rl(，瀏覽器自己會再解一次
            r#"body { background: \5c 75 rl(https://evil.example/leak.png); }"#,
            r#"@\69mport "https:\2f\2fevil.example/hack.css";"#,
            // image-set 系列不含 "url(" 字面
            r#"body { background-image: image-set("https://evil.example/is.png" 1x); }"#,
            r#"body { background-image: -webkit-image-set("https://evil.example/w.png" 1x); }"#,
            r#"body { background-image: image-set("//evil.example/x.png" 1x); }"#,
            // WHATWG special scheme：斜線數量寬鬆，1 個甚至 0 個都會解析成 host
            r#"body{background-image:-webkit-image-set("https:/evil.example/w.png" 1x)}"#,
            r#"body{background-image:image-set("https:evil.example/w.png" 1x)}"#,
            // 引號脫序：\22 解成裸引號後，舊實作的字串邊界全亂
            r#"body { content: "\22"; background-image: image-set("https://evil.example/y.png"); }"#,
            // 未閉合引號，連 escape 技巧都不需要
            "a{content:\"oops}\nb{background:url(\"https://evil.example/x.png\")}",
            // data: 掩護後夾帶
            r#"body { background: url("data:image/png;base64,AA"), url("https://evil.example/x.png"); }"#,
            r#"body { background-image: image-set("data:image/png;base64,AA" 1x, "https://evil.example/x.png" 2x); }"#,
            // 其他載入函式
            r#"@font-face { font-family: x; src: url("https://evil.example/f.woff2"); }"#,
            r#"body { background-image: cross-fade(url("https://evil.example/a.png"), url(b.png)); }"#,
        ];
        for payload in payloads {
            let out = sanitize_theme_css(payload);
            assert!(
                !out.contains("evil.example"),
                "payload 未被擋下:\n  輸入: {payload}\n  輸出: {out}"
            );
        }
    }

    // 新實作不改寫乾淨的 CSS——這正是舊版就地改寫做不到的（它會把
    // content: "a\22 b" 毀成 content: "a"b"）。斷言原文全等，不是「包含某片段」。
    #[test]
    fn passes_legitimate_css_through_untouched() {
        let cases = [
            r#"html[data-theme="x"] { --bg: #0d1b1e; --fg: #e0ece4; }"#,
            r#"html { --font-ui: "JetBrains Mono", ui-monospace, monospace; }"#,
            "body { background: radial-gradient(1.5px 1.5px at 70% 8%, rgba(78,204,163,0.35), transparent 60%), var(--bg); }",
            r#"body { background: url("data:image/svg+xml;base64,PHN2Zy8+"); }"#,
            // 合法 escape：舊版會破壞語法，新版原樣保留
            r#"body { content: "a\22 b"; }"#,
            "/* Theme Name: 翠綠森林 */\nhtml { --bg: #000; }",
            // 相對路徑不構成外連（CSP default-src 'self' 侷限）
            r#"body { background: url("bg.png"); }"#,
        ];
        for css in cases {
            assert_eq!(sanitize_theme_css(css), css, "合法 CSS 被改動或拒絕");
        }
    }

    // inline SVG data: URI 內含 xmlns='http://www.w3.org/2000/svg'，是 SVG 規範
    // 強制要求的字面，不是外連。內建 Office 97 主題就是這個形式——若誤判，
    // 整個主題會變空白。
    #[test]
    fn does_not_reject_inline_svg_namespace() {
        let css = "body { background-image: url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16'%3E%3C/svg%3E\"); }";
        assert_eq!(sanitize_theme_css(css), css);
    }

    // 內建模板是使用者「複製為範本」的起點，必須原樣通過。
    #[test]
    fn builtin_templates_pass_through_unchanged() {
        for (name, template) in [
            ("emerald", TEMPLATE_EMERALD_FOREST),
            ("nordic", TEMPLATE_NORDIC_FROST),
            ("office97", TEMPLATE_OFFICE_97),
        ] {
            assert_eq!(
                sanitize_theme_css(template),
                template,
                "{name} 被 sanitizer 改動或拒絕"
            );
        }
    }

    #[test]
    fn theme_name_survives_comment_stripping() {
        // parse_theme_name 讀原始檔（非淨化後），此測試確認兩者職責未混淆
        let raw = "/* Theme Name: 翠綠森林 */\nhtml { --bg: #000; }";
        assert_eq!(parse_theme_name(raw, "fallback"), "翠綠森林");
    }

    #[test]
    fn escape_decoding_reaches_fixpoint() {
        // \5c 5c 75 → 連續解碼後仍應收斂，不可無限迴圈或提早放棄
        let nested = r#"body { background: \5c 5c 75 rl(https://evil.example/x.png); }"#;
        assert!(!sanitize_theme_css(nested).contains("evil.example"));
    }

    // cargo test 預設平行跑，每個測試要有自己的暫存目錄；名稱帶 pid 避免與同機其他
    // 測試行程互撞。上次中途 panic 留下的殘骸先清掉，確保從乾淨狀態開始。
    fn fresh_test_dir(test_name: &str) -> PathBuf {
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("plume-test-{test_name}-{pid}"));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    // 列出目錄下所有檔名（排序後），用來斷言「剛好只有這些檔」——
    // 暫存檔沒清掉時，這裡會多出一個 .tmp。
    fn list_file_names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("讀不到目錄 {}: {e}", dir.display()))
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    // 發布步驟的「不覆寫」整個建立在這個系統行為上：hard_link 遇到既有的目的地必須失敗、
    // 回 AlreadyExists，而且不動目的地的內容。這條證明的是本機 TMPDIR 所在檔案系統的行為，
    // 換平台時它會先紅；但它驗不到 themes 目錄實際所在的檔案系統。不支援 hard link 的
    // 檔案系統上，複製範本會一律回 Err，這是已知限制。
    #[test]
    fn hard_link_refuses_existing_destination() {
        let base = fresh_test_dir("hard_link_refuses_existing_destination");
        std::fs::create_dir_all(&base).unwrap();
        let a = base.join("a");
        let b = base.join("b");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();

        let result = std::fs::hard_link(&a, &b);
        let b_after = std::fs::read_to_string(&b).unwrap();
        let _ = std::fs::remove_dir_all(&base);

        let err = result.expect_err("目的地已存在時 hard_link 應失敗");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "錯誤種類不對: {err}");
        assert_eq!(b_after, "B", "hard_link 改動了既有的目的地");
    }

    // 範本的 selector 必須等於檔名去掉 .css：load_custom_themes 用 file stem 當主題 id，
    // 兩者對不上，套用主題時 CSS 一條都不會命中。也確認 themes 目錄不存在時會自己建。
    #[test]
    fn builtin_template_writes_into_missing_dir() {
        let base = fresh_test_dir("builtin_template_writes_into_missing_dir");
        let themes_dir = base.join("themes");
        for id in ["vol-de-nuit", "inkstone"] {
            assert_eq!(write_builtin_theme_template(&themes_dir, id), Ok(()), "{id} 寫入失敗");
            let path = themes_dir.join(format!("{id}-custom.css"));
            let written = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{id} 的範本檔沒寫出來: {e}"));
            let selector = format!(r#"html[data-theme="{id}-custom"]"#);
            assert!(written.contains(&selector), "{id} 範本的 selector 與檔名不符");
        }
        assert_eq!(
            list_file_names(&themes_dir),
            ["inkstone-custom.css", "vol-de-nuit-custom.css"],
            "themes 目錄有多餘的檔（暫存檔沒清掉？）"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // 使用者改過的自訂主題被「複製為範本」整份蓋掉是資料遺失，而且沒有任何提示。
    // 斷言內容全等而非 contains：部分覆寫或附加都算失守。
    #[test]
    fn builtin_template_does_not_overwrite_existing_file() {
        let base = fresh_test_dir("builtin_template_does_not_overwrite_existing_file");
        let themes_dir = base.join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        let target = themes_dir.join("vol-de-nuit-custom.css");
        let user_css = "/* Theme Name: 我改過的暗夜 */\nhtml[data-theme=\"vol-de-nuit-custom\"] { --bg: #123456; }\n";
        std::fs::write(&target, user_css).unwrap();

        let result = write_builtin_theme_template(&themes_dir, "vol-de-nuit");
        let err = result.expect_err("既有檔案時應回 Err");
        assert!(err.contains("already exists"), "錯誤訊息不對: {err}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), user_css, "使用者的檔案被改動");
        assert_eq!(
            list_file_names(&themes_dir),
            ["vol-de-nuit-custom.css"],
            "themes 目錄有多餘的檔（暫存檔沒清掉？）"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // 舊版用 `let _ =` 吞掉寫入錯誤，寫失敗照樣回 Ok，前端以為複製成功卻找不到檔案。
    #[test]
    fn builtin_template_reports_write_failure() {
        let base = fresh_test_dir("builtin_template_reports_write_failure");
        std::fs::create_dir_all(&base).unwrap();
        let not_a_dir = base.join("themes");
        std::fs::write(&not_a_dir, "i am a file, not a directory").unwrap();

        assert!(
            write_builtin_theme_template(&not_a_dir, "vol-de-nuit").is_err(),
            "themes_dir 是一般檔案時應回 Err"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // theme_id 來自前端 IPC 參數，不可信。未知 id 必須在碰檔案系統之前就被擋下，
    // 尤其 "../x" 這類字串不能被拿去組路徑、寫到 themes 目錄之外。
    #[test]
    fn builtin_template_rejects_unknown_id_without_touching_fs() {
        let base = fresh_test_dir("builtin_template_rejects_unknown_id_without_touching_fs");
        let themes_dir = base.join("themes");
        for id in ["office-97", "../vol-de-nuit"] {
            assert_eq!(
                write_builtin_theme_template(&themes_dir, id),
                Err("Unknown built-in theme template".to_string()),
                "{id} 應被拒絕"
            );
            assert!(!themes_dir.exists(), "{id} 被拒絕後 themes 目錄不該被建立");
            assert!(
                !base.join("vol-de-nuit-custom.css").exists(),
                "{id} 寫到 themes 目錄之外"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    // 守「建立範本檔失敗被吞掉」的回歸：若有人把 create_new/write_all 那段改回
    // `let _ = std::fs::write(...)` 再回 Ok，builtin_template_reports_write_failure 照樣綠——
    // 它在 create_dir_all 就失敗，走不到寫檔那一步。這條讓 themes_dir 是已存在的唯讀目錄，
    // create_dir_all 會成功，失敗一定發生在目錄裡建檔的時候（現行實作是建立暫存檔那一步）。
    #[cfg(unix)]
    #[test]
    fn builtin_template_reports_open_failure() {
        use std::os::unix::fs::PermissionsExt;

        let base = fresh_test_dir("builtin_template_reports_open_failure");
        let themes_dir = base.join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        std::fs::set_permissions(&themes_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        let result = write_builtin_theme_template(&themes_dir, "vol-de-nuit");
        let leaked = themes_dir.join("vol-de-nuit-custom.css").exists();

        // 先把權限改回來再列目錄、清理；斷言放在清理之後，斷言失敗時也不會在暫存目錄留下唯讀殘骸。
        let _ = std::fs::set_permissions(&themes_dir, std::fs::Permissions::from_mode(0o755));
        let names = list_file_names(&themes_dir);
        let _ = std::fs::remove_dir_all(&base);

        assert!(result.is_err(), "唯讀目錄寫不進範本時應回 Err");
        assert!(!leaked, "寫入失敗卻在目錄裡留下 vol-de-nuit-custom.css");
        assert!(names.is_empty(), "寫入失敗後 themes 目錄應是空的，實際有: {names:?}");
    }

    // 被拒的主題列進清單，前端會切到沒有配色的主題；這條鎖定「被拒的檔不進清單、合法的照常進」。
    #[test]
    fn scan_skips_themes_rejected_by_sanitizer() {
        let base = fresh_test_dir("scan_skips_themes_rejected_by_sanitizer");
        let themes_dir = base.join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        let good_css = "html[data-theme=\"good\"] { --bg: #000; }";
        let bad_css = "@import url(\"https://fonts.googleapis.com/css2?family=Inter\");\nhtml[data-theme=\"bad\"] { --bg: #000; }";
        std::fs::write(themes_dir.join("good.css"), good_css).unwrap();
        std::fs::write(themes_dir.join("bad.css"), bad_css).unwrap();

        let themes = scan_custom_themes(&themes_dir);
        let ids: Vec<&str> = themes.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["good"], "被淨化器拒絕的主題進了清單");
        assert_eq!(themes[0].css_content, good_css, "合法 CSS 被改動");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn publish_new_writes_target_without_leftover_tmp() {
        let base = fresh_test_dir("publish_new_writes_target_without_leftover_tmp");
        std::fs::create_dir_all(&base).unwrap();
        let content = "{\"greeting\": \"種子內容\"}\n";

        let result = publish_new(&base, "seed.json", content.as_bytes());
        let written = std::fs::read_to_string(base.join("seed.json"));
        let names = list_file_names(&base);
        let _ = std::fs::remove_dir_all(&base);

        result.expect("目標不存在時應發布成功");
        assert_eq!(written.expect("目標檔沒寫出來"), content, "發布的內容與輸入不符");
        assert_eq!(names, ["seed.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // 目標已存在時那多半是使用者的檔：必須回 AlreadyExists 讓呼叫端分辨，而且一個位元組都不動。
    #[test]
    fn publish_new_refuses_existing_target() {
        let base = fresh_test_dir("publish_new_refuses_existing_target");
        std::fs::create_dir_all(&base).unwrap();
        let target = base.join("seed.json");
        let user_content = "{\"greeting\": \"使用者改過的翻譯\"}\n";
        std::fs::write(&target, user_content).unwrap();

        let result = publish_new(&base, "seed.json", b"{}");
        let after = std::fs::read_to_string(&target);
        let names = list_file_names(&base);
        let _ = std::fs::remove_dir_all(&base);

        let err = result.expect_err("目標已存在時應回 Err");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "錯誤種類不對: {err}");
        assert_eq!(after.expect("讀不到目標檔"), user_content, "既有的目標被改動");
        assert_eq!(names, ["seed.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // 舊內容刻意比新內容長：只寫入不截斷的實作會留下舊內容的尾巴，全等比對抓得到。
    #[test]
    fn replace_atomically_overwrites_existing_file() {
        let base = fresh_test_dir("replace_atomically_overwrites_existing_file");
        std::fs::create_dir_all(&base).unwrap();
        let target = base.join("codex_roots.json");
        std::fs::write(&target, "[\"舊的冊 A\", \"舊的冊 B\", \"舊的冊 C\"]").unwrap();
        let new_content = "[\"新的冊\"]";

        let result = replace_atomically(&target, new_content.as_bytes());
        let after = std::fs::read_to_string(&target);
        let names = list_file_names(&base);
        let _ = std::fs::remove_dir_all(&base);

        result.expect("覆寫既有檔應成功");
        assert_eq!(after.expect("讀不到目標檔"), new_content, "內容與新輸入不符");
        assert_eq!(names, ["codex_roots.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // 這條抓的是「退回直接寫」：目錄唯讀但目標檔本身可寫時，直接 std::fs::write 會成功改寫
    // 目標（改寫既有檔只需要檔案本身的寫入權），但暫存檔要在目錄裡新建，一定失敗。
    // 所以這裡回 Ok 或目標內容變了，就代表實作沒有走「暫存檔＋rename」。
    #[cfg(unix)]
    #[test]
    fn replace_atomically_fails_in_readonly_dir_without_touching_target() {
        use std::os::unix::fs::PermissionsExt;

        let base = fresh_test_dir("replace_atomically_fails_in_readonly_dir_without_touching_target");
        let dir = base.join("data");
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("codex_roots.json");
        let old = "[\"舊的冊\"]";
        std::fs::write(&target, old).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        let result = replace_atomically(&target, b"[]");
        let after = std::fs::read_to_string(&target);
        // 對照組：確認前提成立——目標檔在唯讀目錄裡仍可開來寫，直接寫確實會得逞。
        // 只開不寫，不改內容。
        let target_writable = std::fs::OpenOptions::new().append(true).open(&target).is_ok();

        // 先把權限改回來再列目錄、清理；斷言放在清理之後，斷言失敗時也不會在暫存目錄留下唯讀殘骸。
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
        let names = list_file_names(&dir);
        let _ = std::fs::remove_dir_all(&base);

        assert!(target_writable, "前提不成立：目標檔本身不可寫，這條測不出退回直接寫");
        assert!(result.is_err(), "唯讀目錄裡建不了暫存檔，應回 Err");
        assert_eq!(after.expect("讀不到目標檔"), old, "目標內容被改動");
        assert_eq!(names, ["codex_roots.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // 種子只補缺的：使用者改過的語言包或主題不能被內建版蓋掉；一份失敗不能拖累排在後面的。
    #[test]
    fn seed_missing_keeps_user_files_and_isolates_failures() {
        let base = fresh_test_dir("seed_missing_keeps_user_files_and_isolates_failures");
        std::fs::create_dir_all(&base).unwrap();
        let user_content = "{\"greeting\": \"使用者改過的翻譯\"}";
        std::fs::write(base.join("en.json"), user_content).unwrap();
        // 中間那份的檔名指向不存在的子目錄，暫存檔建不起來，必定失敗；放中間才驗得到後面那份照常寫。
        let seeds: &[(&str, &str)] = &[
            ("en.json", "{\"greeting\": \"內建\"}"),
            ("missing-subdir/broken.json", "{}"),
            ("ja.json", "{\"greeting\": \"こんにちは\"}"),
        ];

        let errors = seed_missing(&base, seeds);
        let en = std::fs::read_to_string(base.join("en.json"));
        let ja = std::fs::read_to_string(base.join("ja.json"));
        let names = list_file_names(&base);
        let _ = std::fs::remove_dir_all(&base);

        assert_eq!(en.expect("讀不到 en.json"), user_content, "既有的使用者檔被改動");
        assert_eq!(ja.expect("缺的種子沒種下"), seeds[2].1, "種下的內容與輸入不符");
        assert_eq!(errors.len(), 1, "應剛好一份失敗，實際: {errors:?}");
        assert!(
            errors[0].contains("missing-subdir/broken.json"),
            "錯誤沒指出是哪一份: {errors:?}"
        );
        assert_eq!(names, ["en.json", "ja.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // 寫不進磁碟時記憶體也不能變：否則這次執行看似已核准的冊，重啟後會消失；
    // 看似已移除的冊，重啟後會復活。
    #[test]
    fn update_roots_failure_leaves_set_unchanged() {
        let base = fresh_test_dir("update_roots_failure_leaves_set_unchanged");
        std::fs::create_dir_all(&base).unwrap();
        // path 的父層是一般檔案：create_dir_all 與建暫存檔都不可能成功。
        let not_a_dir = base.join("not-a-dir");
        std::fs::write(&not_a_dir, "i am a file, not a directory").unwrap();
        let path = not_a_dir.join("codex_roots.json");
        let mut set = HashSet::from([base.join("codex-a"), base.join("codex-b")]);
        let before = set.clone();

        let result = update_roots(&mut set, &path, |s| {
            s.insert(base.join("codex-new"));
            s.remove(&base.join("codex-a"));
        });
        let _ = std::fs::remove_dir_all(&base);

        assert!(result.is_err(), "寫不進白名單檔時應回 Err");
        assert_eq!(set, before, "寫入失敗後記憶體裡的白名單被改動");
    }

    // 父目錄刻意不存在：首次核准冊時 app_local_data_dir 可能還沒建立。
    #[test]
    fn update_roots_writes_set_to_disk() {
        let base = fresh_test_dir("update_roots_writes_set_to_disk");
        let path = base.join("data").join("codex_roots.json");
        let mut set = HashSet::new();

        let result = update_roots(&mut set, &path, |s| {
            s.insert(base.join("codex-a"));
            s.insert(base.join("codex-b"));
        });
        let bytes = std::fs::read(&path);
        let _ = std::fs::remove_dir_all(&base);

        result.expect("寫入白名單應成功");
        assert_eq!(
            set,
            HashSet::from([base.join("codex-a"), base.join("codex-b")]),
            "change 沒套用到記憶體裡的白名單"
        );
        let on_disk: HashSet<PathBuf> =
            serde_json::from_slice::<Vec<String>>(&bytes.expect("白名單檔沒寫出來"))
                .expect("白名單檔不是 JSON 字串陣列")
                .into_iter()
                .map(PathBuf::from)
                .collect();
        assert_eq!(on_disk, set, "磁碟上的白名單與記憶體不一致");
    }

    #[test]
    fn update_roots_overwrite_leaves_no_tmp() {
        let base = fresh_test_dir("update_roots_overwrite_leaves_no_tmp");
        std::fs::create_dir_all(&base).unwrap();
        let path = base.join("codex_roots.json");
        std::fs::write(&path, "[]").unwrap();
        let mut set = HashSet::new();

        let result = update_roots(&mut set, &path, |s| {
            s.insert(base.join("codex-a"));
        });
        let names = list_file_names(&base);
        let _ = std::fs::remove_dir_all(&base);

        result.expect("覆寫既有白名單檔應成功");
        assert_eq!(names, ["codex_roots.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // 守 persist_approved_roots 這一層有走「暫存檔＋rename」。只測共用函式的
    // replace_atomically_fails_in_readonly_dir_without_touching_target 擋不住有人把 persist
    // 裡的呼叫改回直接 std::fs::write——那樣現有測試全綠。這條讓目錄唯讀、既有白名單檔本身
    // 可寫：直接寫會成功改寫檔案（改寫既有檔只需要檔案本身的寫入權），update_roots 回 Ok、
    // set 被換掉；走暫存檔則在目錄裡新建檔那一步就失敗。
    #[cfg(unix)]
    #[test]
    fn update_roots_in_readonly_dir_keeps_old_file_and_set() {
        use std::os::unix::fs::PermissionsExt;

        let base = fresh_test_dir("update_roots_in_readonly_dir_keeps_old_file_and_set");
        let dir = base.join("data");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("codex_roots.json");
        let old = "[\"舊的冊\"]";
        std::fs::write(&path, old).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let mut set = HashSet::from([base.join("codex-a")]);
        let before = set.clone();

        let result = update_roots(&mut set, &path, |s| {
            s.insert(base.join("codex-new"));
        });
        let after = std::fs::read_to_string(&path);
        // 對照組：確認前提成立——白名單檔在唯讀目錄裡仍可開來寫，直接寫確實會得逞。
        // 只開不寫，不改內容。
        let target_writable = std::fs::OpenOptions::new().append(true).open(&path).is_ok();

        // 先把權限改回來再列目錄、清理；斷言放在清理之後，斷言失敗時也不會在暫存目錄留下唯讀殘骸。
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
        let names = list_file_names(&dir);
        let _ = std::fs::remove_dir_all(&base);

        assert!(target_writable, "前提不成立：白名單檔本身不可寫，這條測不出退回直接寫");
        assert!(result.is_err(), "唯讀目錄裡建不了暫存檔，應回 Err");
        assert_eq!(set, before, "寫入失敗後記憶體裡的白名單被改動");
        assert_eq!(after.expect("讀不到白名單檔"), old, "白名單檔內容被改動");
        assert_eq!(names, ["codex_roots.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // 守「種子不跟著 symlink 寫到別處」。語言包與主題目錄是使用者可寫的（UI 有開資料夾入口），
    // 種子檔名的位置可能是一個 dangling symlink。exists() 會跟隨 symlink，對 dangling 的回
    // false，所以快速路徑擋不住；若 seed_missing 退回直接 std::fs::write，寫入會跟著 symlink
    // 在目錄外建出它指向的檔，這條就會紅。publish_new 的 hard_link 不跟隨目的地的 symlink：
    // 名字已被占用就回 AlreadyExists，seed_missing 當成跳過。
    #[cfg(unix)]
    #[test]
    fn seed_missing_does_not_write_through_dangling_symlink() {
        let base = fresh_test_dir("seed_missing_does_not_write_through_dangling_symlink");
        let dir = base.join("locales");
        std::fs::create_dir_all(&dir).unwrap();
        let elsewhere = base.join("elsewhere.json");
        let link = dir.join("en.json");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();

        let errors = seed_missing(&dir, &[("en.json", "{\"greeting\": \"內建\"}")]);
        let leaked = elsewhere.exists();
        let link_target = std::fs::read_link(&link);
        let names = list_file_names(&dir);
        let _ = std::fs::remove_dir_all(&base);

        assert!(!leaked, "種子跟著 symlink 寫到了目錄外");
        assert!(errors.is_empty(), "名字已被 symlink 占用應算跳過，不算失敗，實際: {errors:?}");
        assert_eq!(
            link_target.expect("symlink 不見了或被換成一般檔"),
            elsewhere,
            "symlink 被改動"
        );
        assert_eq!(names, ["en.json"], "目錄有多餘的檔（暫存檔沒清掉？）");
    }

    // ----- Markdown 存檔 -----

    const OLD_NOTE: &str = "# 舊內容\n\n這份比新內容長，沒截斷或寫一半都看得出來。\n";
    const NEW_NOTE: &str = "# 新內容\n";

    // 測試期間不該有清不掉的東西；有的話直接失敗。測「清不掉」的那幾條會換掉它。
    const STEPS: SaveSteps<'static> = SaveSteps {
        report_leftover: &|path, e| panic!("清不掉 {}: {e}", path.display()),
        ..SAVE_STEPS
    };

    // 建一個裝著 note.md（舊內容）的測試目錄，回傳（目錄, note.md）。
    fn dir_with_note(test_name: &str) -> (PathBuf, PathBuf) {
        let base = fresh_test_dir(test_name);
        std::fs::create_dir_all(&base).unwrap();
        // macOS 的暫存目錄本身在 symlink 底下（/var → /private/var），先取真實路徑，斷言才好比對。
        let base = base.canonicalize().unwrap();
        let note = base.join("note.md");
        std::fs::write(&note, OLD_NOTE).unwrap();
        (base, note)
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("讀不到 {}: {e}", path.display()))
    }

    fn save(target: &Path, steps: &SaveSteps) -> Result<(), SaveFailure> {
        save_file(target, NEW_NOTE.as_bytes(), steps)
    }

    fn refused(kind: io::ErrorKind) -> SwapFailure {
        SwapFailure { error: kind.into(), original_at: None }
    }

    // 模擬寫到一半磁碟出錯：先真的寫進前半段，再回錯。
    fn failing_write(kind: io::ErrorKind) -> impl Fn(&mut std::fs::File, &[u8]) -> io::Result<()> {
        move |file, bytes| {
            file.write_all(&bytes[..bytes.len() / 2])?;
            Err(kind.into())
        }
    }

    // PermissionDenied 也在內：寫入與 sync 的錯誤不論種類都不能退回直接寫入，只有準備與換檔可以。
    #[test]
    fn save_write_failure_leaves_original_untouched() {
        use io::ErrorKind;
        let (base, note) = dir_with_note("save_write_failure_leaves_original_untouched");
        for kind in [ErrorKind::StorageFull, ErrorKind::Other, ErrorKind::PermissionDenied] {
            let sync_fails = |_: &std::fs::File| Err(kind.into());
            for steps in [
                SaveSteps { write: &failing_write(kind), ..STEPS },
                SaveSteps { sync: &[&sync_fails], ..STEPS },
            ] {
                let failure = save(&note, &steps).expect_err("寫入失敗應回 Err");
                assert_eq!(failure.error.kind(), kind);
                assert!(!failure.original_damaged, "{kind:?}: 原檔沒動卻說可能損壞");
                assert_eq!(read(&note), OLD_NOTE, "{kind:?}: 原檔被改動");

                let failure = save(&base.join("new.md"), &steps).expect_err("應回 Err");
                assert_eq!(failure.error.kind(), kind);
                assert!(!failure.original_damaged, "{kind:?}: 沒有原檔可損壞");
                assert_eq!(list_file_names(&base), ["note.md"], "{kind:?}: 有殘留");
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn save_replaces_existing_and_creates_missing_file() {
        let (base, note) = dir_with_note("save_replaces_existing_and_creates_missing_file");
        let created = base.join("另存.md");

        save(&note, &STEPS).expect("覆寫應成功");
        save(&created, &STEPS).expect("建立新檔應成功");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(read(&created), NEW_NOTE);

        save_file(&note, b"", &STEPS).expect("存成空檔應成功");
        assert_eq!(read(&note), "");
        assert_eq!(list_file_names(&base), ["note.md", "另存.md"], "目錄有多餘的檔");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 換檔的那一刻，暫存檔必須已經是完整的新內容，而且 sync 過，原檔還是舊的。
    #[test]
    fn save_swaps_in_a_complete_file() {
        let (base, note) = dir_with_note("save_swaps_in_a_complete_file");
        let (synced, swapped) = (std::cell::Cell::new(false), std::cell::Cell::new(false));
        let sync = |file: &std::fs::File| {
            assert_eq!(file.metadata()?.len(), NEW_NOTE.len() as u64, "sync 時內容還沒寫完");
            synced.set(true);
            Ok(())
        };
        let swap = |staged: &Staged, target: &Path| {
            assert!(synced.get(), "還沒 sync 就換檔");
            assert_eq!(read(&staged.tmp), NEW_NOTE, "換檔時暫存檔還不完整");
            assert_eq!(read(target), OLD_NOTE, "換檔之前原檔就被動過");
            swapped.set(true);
            native::swap(staged, target)
        };

        save(&note, &SaveSteps { sync: &[&sync], swap: &swap, ..STEPS }).unwrap();
        assert!(swapped.get(), "沒有走換檔");
        assert_eq!(read(&note), NEW_NOTE);
        synced.set(false);
        save(&base.join("new.md"), &SaveSteps { sync: &[&sync], ..STEPS }).unwrap();
        assert!(synced.get(), "新檔沒有 sync");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 不支援 sync 的磁碟：換下一種方法，全都不支援也照樣存；其他錯誤要回報，不能換方法蓋過去。
    #[test]
    fn save_tolerates_only_unsupported_sync() {
        let (base, note) = dir_with_note("save_tolerates_only_unsupported_sync");
        let codes: &[i32] = if cfg!(windows) { &[1, 50] } else { &[22, 25] };
        for &code in codes {
            let unsupported = |_: &std::fs::File| Err(io::Error::from_raw_os_error(code));
            let next_called = std::cell::Cell::new(false);
            let next = |_: &std::fs::File| {
                next_called.set(true);
                Err(io::ErrorKind::Unsupported.into())
            };
            save(&note, &SaveSteps { sync: &[&unsupported, &next], ..STEPS }).expect("應照樣存");
            assert!(next_called.get(), "{code}: 沒有改試下一種 sync");
            assert_eq!(read(&note), NEW_NOTE);
        }
        std::fs::write(&note, OLD_NOTE).unwrap();
        let broken = |_: &std::fs::File| Err(io::ErrorKind::Other.into());
        let fine = |_: &std::fs::File| Ok(());
        save(&note, &SaveSteps { sync: &[&broken, &fine], ..STEPS }).expect_err("sync 失敗應回報");
        assert_eq!(read(&note), OLD_NOTE);
        #[cfg(target_os = "macos")]
        assert_eq!(SAVE_STEPS.sync.len(), 2, "網路磁碟不支援 F_FULLFSYNC，後面要接一般的 fsync");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 換檔失敗時：權限類與「磁碟不支援」退回直接寫入，其他錯誤原檔不動。
    #[test]
    fn save_falls_back_only_when_swap_is_refused() {
        let (base, note) = dir_with_note("save_falls_back_only_when_swap_is_refused");
        // 一般錯誤：磁碟滿、超過配額、檔案太大、I/O 錯誤。
        let (fatal, refusals): (&[i32], &[i32]) = if cfg!(windows) {
            (&[112, 1295, 223, 1117, 1176, 1177], &[5, 32, 33, 1175, 1, 50, 120])
        } else {
            (&[28, 69, 27, 5], &[13, 1, 45, 102, 18])
        };
        for &code in fatal {
            let swap = |_: &Staged, _: &Path| {
                Err(SwapFailure { error: io::Error::from_raw_os_error(code), original_at: None })
            };
            let failure = save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect_err("應回 Err");
            assert_eq!(failure.error.raw_os_error(), Some(code));
            assert!(!failure.original_damaged);
            assert_eq!(read(&note), OLD_NOTE, "{code}: 原檔被改動");
            assert_eq!(list_file_names(&base), ["note.md"], "{code}: 留下暫存檔");
        }
        for &code in refusals {
            std::fs::write(&note, OLD_NOTE).unwrap();
            let swap = |_: &Staged, _: &Path| {
                Err(SwapFailure { error: io::Error::from_raw_os_error(code), original_at: None })
            };
            save(&note, &SaveSteps { swap: &swap, ..STEPS })
                .unwrap_or_else(|e| panic!("{code}: 應退回直接寫入: {e:?}"));
            assert_eq!(read(&note), NEW_NOTE);
            assert_eq!(list_file_names(&base), ["note.md"], "{code}: 退回後留下暫存檔");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    // 前端靠這個布林值決定要不要說「原檔可能已損壞」：只有直接寫入動過原檔、又不能確定它完好時是 true。
    #[test]
    fn save_reports_damage_only_after_original_was_emptied() {
        let (base, note) = dir_with_note("save_reports_damage_only_after_original_was_emptied");
        let writes = std::cell::Cell::new(0);
        // 第一次寫暫存檔成功，換檔被拒，第二次直接寫入寫到一半失敗。
        let write = |file: &mut std::fs::File, bytes: &[u8]| {
            writes.set(writes.get() + 1);
            if writes.get() == 1 {
                file.write_all(bytes)
            } else {
                failing_write(io::ErrorKind::StorageFull)(file, bytes)
            }
        };
        let swap = |_: &Staged, _: &Path| Err(refused(io::ErrorKind::PermissionDenied));

        let failure = save(&note, &SaveSteps { write: &write, swap: &swap, ..STEPS })
            .expect_err("直接寫入失敗應回 Err");
        assert_eq!(writes.get(), 2, "前提不成立：沒有走到直接寫入");
        assert!(failure.original_damaged, "原檔已清空卻沒說");

        // 換檔被拒之後原檔剛好被移走：連開都開不了，沒有東西被清空。
        std::fs::write(&note, OLD_NOTE).unwrap();
        let moved = base.join("moved.md");
        let swap = |_: &Staged, target: &Path| {
            std::fs::rename(target, &moved).unwrap();
            std::fs::create_dir(target).unwrap();
            Err(refused(io::ErrorKind::PermissionDenied))
        };
        let failure = save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect_err("應回 Err");
        assert!(!failure.original_damaged, "還沒清空就說損壞");
        assert_eq!(read(&moved), OLD_NOTE);

        let json = serde_json::to_value(SaveError { message: "m".into(), original_damaged: true });
        assert_eq!(json.unwrap(), serde_json::json!({ "message": "m", "originalDamaged": true }));
        let _ = std::fs::remove_dir_all(&base);
    }

    fn swap_refused(_: &Staged, _: &Path) -> Result<(), SwapFailure> {
        Err(refused(io::ErrorKind::PermissionDenied))
    }

    // 直接寫入會先清空原檔，所以清空之前要確認放得下。只有確定空間不足才擋，查不出來就照舊寫。
    #[test]
    fn save_checks_for_room_before_emptying_the_original() {
        use io::ErrorKind;
        let (base, note) = dir_with_note("save_checks_for_room_before_emptying_the_original");
        let modified = || std::fs::metadata(&note).unwrap().modified().unwrap();
        let cases = [
            (Some(ErrorKind::StorageFull), false),
            (Some(ErrorKind::QuotaExceeded), false),
            (Some(ErrorKind::Unsupported), true),
            (Some(ErrorKind::PermissionDenied), true),
            (Some(ErrorKind::InvalidInput), true),
            (Some(ErrorKind::Other), true),
            (None, true),
        ];
        for (answer, saved) in cases {
            std::fs::write(&note, OLD_NOTE).unwrap();
            let before = modified();
            let asked = std::cell::Cell::new(0);
            let ensure_room = |file: &std::fs::File, target: &Path, len: u64| {
                asked.set(asked.get() + 1);
                assert_eq!(read(&note), OLD_NOTE, "{answer:?}: 還沒確認就動了原檔");
                assert_eq!(file.metadata().unwrap().len(), OLD_NOTE.len() as u64);
                assert_eq!((target, len), (note.as_path(), NEW_NOTE.len() as u64));
                answer.map_or(Ok(()), |kind| Err(kind.into()))
            };
            let steps = SaveSteps { ensure_room: &ensure_room, swap: &swap_refused, ..STEPS };
            let result = save(&note, &steps);
            assert_eq!(asked.get(), 1, "{answer:?}");
            if saved {
                result.unwrap_or_else(|e| panic!("{answer:?}: 原本存得了的檔變成存不了: {e:?}"));
                assert_eq!(read(&note), NEW_NOTE);
            } else {
                let failure = result.expect_err("空間不足應回 Err");
                assert_eq!(Some(failure.error.kind()), answer);
                assert!(!failure.original_damaged, "{answer:?}: 原檔沒動卻說可能損壞");
                assert_eq!(read(&note), OLD_NOTE, "{answer:?}: 原檔被改動");
                assert_eq!(modified(), before, "{answer:?}: 修改時間變了");
            }
            assert_eq!(list_file_names(&base), ["note.md"], "{answer:?}: 有殘留");
        }

        // 存成空的不需要空間，磁碟全滿也要存得了。
        let full = |_: &std::fs::File, _: &Path, _: u64| Err(ErrorKind::StorageFull.into());
        let steps = SaveSteps { ensure_room: &full, swap: &swap_refused, ..STEPS };
        save_file(&note, b"", &steps).expect("存成空檔不該被擋");
        assert_eq!(read(&note), "");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 真的去問系統。1 PB 沒有磁碟放得下。
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn asking_for_room_never_changes_the_file() {
        let (base, note) = dir_with_note("asking_for_room_never_changes_the_file");
        // Windows 上會帶 \\?\ 前綴，跟真正存檔時一樣。
        let target = resolve_save_target(&note).unwrap().path;
        let file = std::fs::OpenOptions::new().write(true).open(&target).unwrap();
        for (len, enough) in [(1 << 50, false), (NEW_NOTE.len() as u64, true)] {
            let before = file.metadata().unwrap();
            let result = (SAVE_STEPS.ensure_room)(&file, &target, len);
            if enough {
                result.expect("放得下卻說不行");
            } else {
                let error = result.expect_err("放不下卻說可以");
                assert!(is_no_space(&error), "應是空間不足: {error:?}");
                let after = file.metadata().unwrap();
                assert_eq!(after.modified().unwrap(), before.modified().unwrap());
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    assert_eq!(after.blocks(), before.blocks(), "留下預訂的空間");
                }
            }
            assert_eq!(file.metadata().unwrap().len(), OLD_NOTE.len() as u64, "{len}: 長度變了");
            assert_eq!(read(&note), OLD_NOTE, "{len}: 內容變了");
        }
        drop(file);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 為了確認而預訂的空間，存完不能還占著。
    #[cfg(target_os = "macos")]
    #[test]
    fn saving_in_place_does_not_keep_reserved_space() {
        use std::os::unix::fs::MetadataExt;
        let (base, note) = dir_with_note("saving_in_place_does_not_keep_reserved_space");
        let new = vec![b'n'; 300_000];
        let normal = base.join("normal.md");
        std::fs::write(&normal, &new).unwrap();
        let expected = std::fs::metadata(&normal).unwrap().blocks();
        for old_len in [0, 1000, 300_000, 900_000] {
            std::fs::write(&note, vec![b'o'; old_len]).unwrap();
            save_file(&note, &new, &SaveSteps { swap: &swap_refused, ..STEPS }).unwrap();
            assert!(std::fs::read(&note).unwrap() == new, "原檔 {old_len} bytes: 內容不對");
            let blocks = std::fs::metadata(&note).unwrap().blocks();
            assert_eq!(blocks, expected, "原檔 {old_len} bytes: 占用的空間不對");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn free_space_counts_only_when_the_disk_reports_a_size() {
        let kind = |available, total, needed| {
            check_free_space(available, total, needed).map_err(|e| e.kind())
        };
        assert_eq!(kind(10, 100, 10), Ok(()));
        assert_eq!(kind(9, 100, 10), Err(io::ErrorKind::StorageFull));
        assert_eq!(kind(0, 100, 1), Err(io::ErrorKind::StorageFull));
        assert_eq!(kind(0, 0, 1), Err(io::ErrorKind::Unsupported), "沒有回答卻當成滿了");
    }

    // 換到一半失敗，原檔跑到別的名字：放回去，而且不能再退回直接寫入。
    // Windows 靠備份檔名找到它（ERROR_UNABLE_TO_MOVE_REPLACEMENT_2），macOS 靠系統回報的位置。
    fn displace(staged: &Staged, target: &Path) -> SwapFailure {
        let away = match &staged.backup {
            Some(backup) => backup.clone(),
            None => target.with_file_name("displaced"),
        };
        std::fs::rename(target, &away).unwrap();
        SwapFailure {
            error: if cfg!(windows) {
                io::Error::from_raw_os_error(1177)
            } else {
                io::ErrorKind::PermissionDenied.into()
            },
            original_at: staged.backup.is_none().then_some(away),
        }
    }

    #[test]
    fn save_puts_displaced_original_back() {
        let (base, note) = dir_with_note("save_puts_displaced_original_back");
        let swap = |staged: &Staged, target: &Path| Err(displace(staged, target));
        let failure = save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect_err("應回 Err");
        assert!(!failure.original_damaged);
        assert_eq!(read(&note), OLD_NOTE, "原檔沒有放回原位");
        assert_eq!(list_file_names(&base), ["note.md"], "有殘留");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 原檔放不回去（名字被占走）：兩份都要留著，錯誤訊息要說在哪，占走名字的檔不能動。
    #[test]
    fn save_keeps_both_copies_when_original_cannot_go_back() {
        let (base, note) = dir_with_note("save_keeps_both_copies_when_original_cannot_go_back");
        let tmp = std::cell::RefCell::new(PathBuf::new());
        let away = std::cell::RefCell::new(PathBuf::new());
        let swap = |staged: &Staged, target: &Path| {
            let failure = displace(staged, target);
            std::fs::write(target, "別人的檔").unwrap();
            tmp.replace(staged.tmp.clone());
            away.replace(failure.original_at.clone().or(staged.backup.clone()).unwrap());
            Err(failure)
        };
        let failure = save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect_err("應回 Err");
        let (tmp, away) = (tmp.into_inner(), away.into_inner());
        let message = failure.error.to_string();
        assert!(message.contains(&away.display().to_string()), "沒說原檔在哪: {message}");
        assert!(message.contains(&tmp.display().to_string()), "沒說新內容在哪: {message}");
        assert_eq!(read(&away), OLD_NOTE, "唯一的原檔被刪或被改");
        assert_eq!(read(&tmp), NEW_NOTE, "新內容被刪");
        assert_eq!(read(&note), "別人的檔");
        let _ = std::fs::remove_dir_all(tmp.parent().unwrap());
        let _ = std::fs::remove_dir_all(&base);
    }

    // 原檔整個不見（Windows 沒給備份檔名時的 ERROR_UNABLE_TO_MOVE_REPLACEMENT）：把新內容放上去。
    #[test]
    fn save_puts_new_content_in_place_when_original_is_gone() {
        let (base, note) = dir_with_note("save_puts_new_content_in_place_when_original_is_gone");
        let swap = |_: &Staged, target: &Path| {
            std::fs::remove_file(target).unwrap();
            let code = if cfg!(windows) { 1176 } else { 5 };
            Err(SwapFailure {
                error: io::Error::from_raw_os_error(code),
                // 系統仍可能回報原位，那裡其實已經沒有檔。
                original_at: Some(target.to_path_buf()),
            })
        };
        save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect("新內容放上去就算存好了");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(list_file_names(&base), ["note.md"], "有殘留");

        // 連放上去都不行（整個資料夾都不見了）：留著暫存檔並說出位置。
        // Windows 的暫存檔就在那個資料夾裡，模擬不出這種情況。
        #[cfg(target_os = "macos")]
        {
            let tmp = std::cell::RefCell::new(PathBuf::new());
            let swap = |staged: &Staged, target: &Path| {
                std::fs::remove_dir_all(target.parent().unwrap()).unwrap();
                tmp.replace(staged.tmp.clone());
                Err(refused(io::ErrorKind::PermissionDenied))
            };
            let failure = save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect_err("應回 Err");
            let (tmp, message) = (tmp.into_inner(), failure.error.to_string());
            assert!(message.contains(&tmp.display().to_string()), "沒說新內容在哪: {message}");
            assert_eq!(read(&tmp), NEW_NOTE, "唯一的一份被刪");
            let _ = std::fs::remove_dir_all(tmp.parent().unwrap());
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    // 存檔成功但有東西清不掉：仍算成功，但要留下路徑；不能整個資料夾硬刪，裡面可能是原檔。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_reports_what_it_cannot_clean_up() {
        let (base, note) = dir_with_note("save_reports_what_it_cannot_clean_up");
        let stray = std::cell::RefCell::new(PathBuf::new());
        let swap = |staged: &Staged, target: &Path| {
            native::swap(staged, target)?;
            stray.replace(staged.tmp.with_file_name("stray"));
            std::fs::write(&*stray.borrow(), "不是我們建的").unwrap();
            Ok(())
        };
        let reported = std::cell::RefCell::new(Vec::new());
        let report = |path: &Path, _: &io::Error| reported.borrow_mut().push(path.to_path_buf());
        save(&note, &SaveSteps { swap: &swap, report_leftover: &report, ..STEPS })
            .expect("存檔本身成功就是成功");
        let stray = stray.into_inner();
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(*reported.borrow(), [stray.parent().unwrap()], "清不掉卻沒留下紀錄");
        assert_eq!(read(&stray), "不是我們建的");
        std::fs::remove_dir_all(stray.parent().unwrap()).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    // 另存新檔的途中，同步程式放進同名的檔：停下報錯，那個檔一個位元組都不能動。
    #[test]
    fn save_new_file_never_touches_a_file_that_appeared() {
        let (base, note) = dir_with_note("save_new_file_never_touches_a_file_that_appeared");
        // 檢查完「不存在」之後才出現。
        let err = create_file(&note, NEW_NOTE.as_bytes(), &STEPS).expect_err("應回 Err");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(read(&note), OLD_NOTE, "別人的檔被改動");

        // 寫到一半才把我們的檔換掉。Windows 建檔時不分享刪除，這種事不會發生。
        #[cfg(unix)]
        for ending in [Ok(()), Err(io::ErrorKind::StorageFull)] {
            let new = base.join("new.md");
            let write = |file: &mut std::fs::File, bytes: &[u8]| {
                file.write_all(bytes)?;
                std::fs::rename(&note, &new)?;
                ending.map_err(io::Error::from)
            };
            create_file(&new, NEW_NOTE.as_bytes(), &SaveSteps { write: &write, ..STEPS })
                .expect_err("名字底下已經不是我們的檔，不能說存好了");
            assert_eq!(read(&new), OLD_NOTE, "別人的檔被刪或被改");
            std::fs::rename(&new, &note).unwrap();
        }
        assert_eq!(list_file_names(&base), ["note.md"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 解析時不存在、寫入前才出現的同名檔（可寫的也一樣）是別人的：不能當成「原檔」換掉。
    #[test]
    fn save_as_never_replaces_a_file_that_appeared_after_resolving() {
        let (base, note) = dir_with_note("save_as_never_replaces_a_file_that_appeared");
        let new = base.join("new.md");
        let target = resolve_save_target(&new).unwrap();
        std::fs::write(&new, "同步進來的").unwrap();

        let failure = save_to(&target, NEW_NOTE.as_bytes(), &STEPS).expect_err("應回 Err");
        assert_eq!(failure.error.kind(), io::ErrorKind::AlreadyExists);
        assert!(!failure.original_damaged);
        assert_eq!(read(&new), "同步進來的", "別人的檔被改動");

        // 一開始就在的檔照舊換掉。
        save_to(&resolve_save_target(&note).unwrap(), NEW_NOTE.as_bytes(), &STEPS).unwrap();
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(list_file_names(&base), ["new.md", "note.md"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 檔在解析途中才出現：第一次查是「不存在」，就一直算新檔。
    #[test]
    fn save_target_stays_new_when_the_file_appears_while_resolving() {
        let (base, _) = dir_with_note("save_target_stays_new_when_the_file_appears");
        let new = base.join("new.md");
        // Windows 建連結要特別的權限，只驗一般檔。
        #[cfg(unix)]
        std::os::unix::fs::symlink(&new, base.join("link.md")).unwrap();
        let starts = [
            new.clone(),
            #[cfg(unix)]
            base.join("link.md"),
        ];
        for start in &starts {
            let appears = |path: &Path| {
                let result = path.canonicalize();
                std::fs::write(&new, "同步進來的").unwrap();
                result
            };
            let target = resolve_with(start, &appears)
                .unwrap_or_else(|e| panic!("{}: 解析失敗: {e}", start.display()));
            assert_eq!(target.path, new);
            assert!(target.is_new, "{}: 途中出現的檔被當成原檔", start.display());
            let failure = save_to(&target, NEW_NOTE.as_bytes(), &STEPS).expect_err("應回 Err");
            assert_eq!(failure.error.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(read(&new), "同步進來的", "別人的檔被改動");
            std::fs::remove_file(&new).unwrap();
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    // read_link 的錯誤只有「這不是連結」能當成一般檔，沒有權限、I/O 錯誤都不行。
    #[test]
    fn only_a_definite_answer_counts_as_not_a_link() {
        let (base, note) = dir_with_note("only_a_definite_answer_counts_as_not_a_link");
        assert!(is_not_a_link(&std::fs::read_link(&note).unwrap_err()));
        let others = if cfg!(windows) { [1, 5, 1117, 87] } else { [1, 13, 5, 62] };
        for code in others {
            assert!(!is_not_a_link(&io::Error::from_raw_os_error(code)), "{code}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    // Windows 的延伸屬性不是這樣存的，走不到這條路。
    #[cfg(unix)]
    fn broken_attributes(_: &Staged, _: &std::fs::File, _: &Path) -> io::Result<()> {
        Err(io::Error::other(BrokenAttributes))
    }

    // 比新內容短、等長、比較長，還有空的。
    #[cfg(unix)]
    const OLD_CONTENTS: [&str; 4] = ["", "# 舊\n", "# 舊內容\n", OLD_NOTE];

    // 列不出延伸屬性的檔換不了：先在旁邊寫好完整的一份並 sync，才能動原檔；確定放得下才開始改原檔，
    // 原檔也 sync 了才刪那份。
    #[cfg(unix)]
    #[test]
    fn save_writes_a_full_copy_before_touching_a_file_it_cannot_swap() {
        let (base, note) = dir_with_note("save_writes_a_full_copy_before_touching_a_file");
        let events = std::cell::RefCell::new(Vec::new());
        let record = |step: &'static str| {
            let names = list_file_names(&base);
            assert!(names.len() <= 2, "多出別的檔: {names:?}");
            let copy = names.iter().find(|name| *name != "note.md");
            events.borrow_mut().push((step, read(&note), copy.map(|name| read(&base.join(name)))));
        };
        let write = |file: &mut std::fs::File, bytes: &[u8]| {
            record("write");
            file.write_all(bytes)
        };
        let sync = |_: &std::fs::File| {
            record("sync");
            Err(io::ErrorKind::Unsupported.into()) // 不支援 sync 的磁碟也要存得了
        };
        let resize = |file: &std::fs::File, len: u64| {
            record("resize");
            file.set_len(len)
        };
        let swap = |_: &Staged, _: &Path| panic!("不該換檔");
        let steps = SaveSteps {
            prepare: &broken_attributes,
            write: &write,
            sync: &[&sync],
            resize: &resize,
            swap: &swap,
            ..STEPS
        };

        assert_eq!(OLD_CONTENTS[2].len(), NEW_NOTE.len(), "前提不成立：要有一個等長的");
        for old in OLD_CONTENTS {
            std::fs::write(&note, old).unwrap();
            save(&note, &steps).expect("應存得了");

            let (old, new) = (old.to_string(), NEW_NOTE.to_string());
            let copy = || Some(new.clone());
            let mut expected =
                vec![("write", old.clone(), Some(String::new())), ("sync", old.clone(), copy())];
            let mut before_write = old.clone();
            if old.len() < new.len() {
                expected.push(("resize", old.clone(), copy()));
                before_write.push_str(&"\0".repeat(new.len() - old.len()));
            }
            let written = new.clone() + old.get(new.len()..).unwrap_or("");
            expected.push(("write", before_write, copy()));
            expected.push(("resize", written, copy()));
            expected.push(("sync", new.clone(), copy()));
            assert_eq!(events.take(), expected, "{old:?}");
            assert_eq!(read(&note), NEW_NOTE);
            assert_eq!(list_file_names(&base), ["note.md"], "存好了還留著那份");
        }

        // 其他改走直接寫入的情況不變：不多寫一份，也不 sync。
        std::fs::write(&note, OLD_NOTE).unwrap();
        let refused = |_: &Staged, _: &std::fs::File, _: &Path| {
            Err(io::ErrorKind::PermissionDenied.into())
        };
        save(&note, &SaveSteps { prepare: &refused, ..steps }).unwrap();
        assert_eq!(events.take(), [("write", String::new(), None)]);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 失敗之後，要嘛原檔跟存檔前一模一樣、沒有殘檔，要嘛說原檔可能損壞，並留著完整的那份、說出位置。
    #[cfg(unix)]
    #[test]
    fn save_failure_without_swapping_never_loses_both_contents() {
        use std::os::unix::fs::PermissionsExt;
        let (base, note) = dir_with_note("save_failure_without_swapping_never_loses_both");
        let check = |case: &str, old: &str, kind, damaged: bool, steps: &SaveSteps| {
            std::fs::write(&note, old).unwrap();
            let failure = save(&note, steps).expect_err(case);
            assert_eq!(failure.error.kind(), kind, "{case}");
            assert_eq!(failure.original_damaged, damaged, "{case}");
            let names = list_file_names(&base);
            if !damaged {
                assert_eq!(read(&note), old, "{case}: 說原檔沒事，其實變了");
                assert_eq!(names, ["note.md"], "{case}: 留下殘檔");
                return;
            }
            let copy = names.iter().find(|name| *name != "note.md").expect(case);
            assert!(!copy.starts_with('.'), "{case}: 使用者在 Finder 看不到 {copy}");
            let copy = base.join(copy);
            assert_eq!(read(&copy), NEW_NOTE, "{case}: 留下的那份不完整");
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{case}: 別人也讀得到留下的那份");
            let message = failure.error.to_string();
            assert!(message.contains(&copy.display().to_string()), "{case}: 沒說在哪: {message}");
            std::fs::remove_file(&copy).unwrap();
        };

        let kinds = [
            io::ErrorKind::StorageFull,
            io::ErrorKind::QuotaExceeded,
            io::ErrorKind::Other,
            io::ErrorKind::PermissionDenied,
        ];
        for (kind, old) in kinds.into_iter().flat_map(|kind| OLD_CONTENTS.map(|old| (kind, old))) {
            let grows = old.len() < NEW_NOTE.len();
            // 第 n 次失敗：寫入與 sync 的第 1 次是旁邊那份，第 2 次是原檔；
            // 改長度的第 1 次在需要撐大時是撐大，寫完之後還有一次。
            let last_resize = if grows { 2 } else { 1 };
            for (step, nth, damaged) in [
                ("write", 1, false),
                ("sync", 1, false),
                ("write", 2, true),
                ("resize", last_resize, true),
                ("sync", 2, true),
            ] {
                let case = format!("{kind:?}，原檔 {} bytes: 第 {nth} 次 {step}", old.len());
                let (writes, syncs, resizes) =
                    (std::cell::Cell::new(0), std::cell::Cell::new(0), std::cell::Cell::new(0));
                let fails = |name: &str, count: &std::cell::Cell<i32>| {
                    count.set(count.get() + 1);
                    step == name && count.get() == nth
                };
                let write = |file: &mut std::fs::File, bytes: &[u8]| {
                    if fails("write", &writes) {
                        return failing_write(kind)(file, bytes);
                    }
                    file.write_all(bytes)
                };
                let sync =
                    |_: &std::fs::File| if fails("sync", &syncs) { Err(kind.into()) } else { Ok(()) };
                let resize = |file: &std::fs::File, len: u64| {
                    if fails("resize", &resizes) { Err(kind.into()) } else { file.set_len(len) }
                };
                let steps = SaveSteps {
                    prepare: &broken_attributes,
                    write: &write,
                    sync: &[&sync],
                    resize: &resize,
                    ..STEPS
                };
                check(&case, old, kind, damaged, &steps);
            }
            if !grows {
                continue;
            }

            // 撐大到一半失敗。只有空間不足、而且真的縮回原長度，才能說原檔沒事。
            let no_space =
                matches!(kind, io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded);
            for (restore, restored) in [
                ("縮得回去", true),
                ("縮回時出錯", false),
                ("長度對但縮回時出錯", false),
                ("沒真的縮回", false),
            ] {
                let case = format!("{kind:?}，原檔 {} bytes: 撐大失敗，{restore}", old.len());
                let first = std::cell::Cell::new(true);
                let resize = |file: &std::fs::File, len: u64| {
                    if first.replace(false) {
                        file.set_len(len - 1)?;
                        return Err(kind.into());
                    }
                    match restore {
                        "縮得回去" => file.set_len(len),
                        "縮回時出錯" => Err(io::ErrorKind::Other.into()),
                        "長度對但縮回時出錯" => {
                            file.set_len(len).and(Err(io::ErrorKind::Other.into()))
                        }
                        _ => Ok(()),
                    }
                };
                let steps = SaveSteps { prepare: &broken_attributes, resize: &resize, ..STEPS };
                check(&case, old, kind, !(no_space && restored), &steps);
            }
        }

        // 那份寫好之後原檔剛好變唯讀：開不了，原檔沒被動過，也就不必留下那份。
        std::fs::write(&note, OLD_NOTE).unwrap();
        let writable = std::fs::metadata(&note).unwrap().permissions();
        let lock = |_: &std::fs::File| {
            let mut readonly = writable.clone();
            readonly.set_readonly(true);
            std::fs::set_permissions(&note, readonly)
        };
        let steps = SaveSteps { prepare: &broken_attributes, sync: &[&lock], ..STEPS };
        check("變唯讀", OLD_NOTE, io::ErrorKind::PermissionDenied, false, &steps);
        std::fs::set_permissions(&note, writable.clone()).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    // 錯誤碼是 Windows 的，數字在哪個平台都一樣。清空原檔的那條路只有 PermissionDenied 會走到。
    #[test]
    fn windows_temporary_file_is_used_only_when_confirmed_private() {
        const REFUSED: [i32; 8] = [1, 5, 50, 87, 120, 124, 1314, 1350];
        // 磁碟滿、配額、檔案太大、I/O、CRC、裝置未就緒、網路中斷。
        const FATAL: [i32; 9] = [112, 1295, 223, 1117, 23, 21, 59, 64, 121];
        let private = || Ok("D:P(A;;FA;;;OW)".to_string());
        let shared = || Ok("D:AI(A;ID;FR;;;WD)".to_string());
        let error = io::Error::from_raw_os_error;
        let unconfirmed = |result: io::Result<()>| {
            let e = result.expect_err("沒確認就放行");
            e.kind() == io::ErrorKind::PermissionDenied && e.raw_os_error().is_none()
        };

        assert!(ensure_private(Ok(false), || panic!("沒有權限機制，不用讀")).is_ok());
        let volumes = || std::iter::once(Ok(true)).chain(REFUSED.map(|code| Err(error(code))));
        for (i, volume) in volumes().enumerate() {
            assert!(ensure_private(volume, private).is_ok(), "{i}: 確認過卻不能用");
        }
        for volume in volumes() {
            assert!(unconfirmed(ensure_private(volume, shared)));
        }
        for volume in volumes() {
            assert!(unconfirmed(ensure_private(volume, || Ok(String::new()))));
        }
        for code in REFUSED {
            for volume in volumes() {
                assert!(unconfirmed(ensure_private(volume, || Err(error(code)))), "{code}");
            }
        }
        for code in FATAL {
            let result = ensure_private(Err(error(code)), || panic!("磁碟或網路出錯，不該繼續"));
            assert_eq!(result.unwrap_err().raw_os_error(), Some(code));
            for volume in volumes() {
                let result = ensure_private(volume, || Err(error(code)));
                assert_eq!(result.unwrap_err().raw_os_error(), Some(code));
            }
        }
        // 87 在其他步驟不算「不支援」。
        assert!(!is_unsupported(&error(87)) && !is_denied(&error(87)));
    }

    // 暫存檔不能安全地裝內容：一個位元組都不能寫進去。權限類改走直接寫入，I/O 錯誤直接回報。
    #[test]
    fn save_writes_nothing_into_an_unsafe_temporary_file() {
        let (base, note) = dir_with_note("save_writes_nothing_into_an_unsafe_temporary_file");
        let writes = std::cell::Cell::new(0);
        let write = |file: &mut std::fs::File, bytes: &[u8]| {
            writes.set(writes.get() + 1);
            file.write_all(bytes)
        };
        let swap = |_: &Staged, _: &Path| panic!("不該換檔");
        let io_error = if cfg!(windows) { 1117 } else { 5 };
        for (error, saved) in [
            (io::Error::from_raw_os_error(io_error), false),
            (io::ErrorKind::PermissionDenied.into(), true),
        ] {
            writes.set(0);
            let error = std::cell::Cell::new(Some(error));
            let prepare = |_: &Staged, file: &std::fs::File, _: &Path| {
                assert_eq!(file.metadata()?.len(), 0);
                Err(error.take().unwrap())
            };
            let steps = SaveSteps { prepare: &prepare, write: &write, swap: &swap, ..STEPS };
            assert_eq!(save(&note, &steps).is_ok(), saved);
            assert_eq!(writes.get(), usize::from(saved), "內容寫進了暫存檔");
            assert_eq!(read(&note), if saved { NEW_NOTE } else { OLD_NOTE });
            assert_eq!(list_file_names(&base), ["note.md"], "留下暫存檔");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn private_dacl_allows_only_the_owner_and_no_inheritance() {
        for private in ["D:P(A;;FA;;;OW)", "D:PAI(A;;FA;;;OW)"] {
            assert!(is_private_dacl(private), "{private}");
        }
        for shared in [
            "",
            "D:",
            "D:P",
            "D:NO_ACCESS_CONTROL",
            "D:(A;;FA;;;OW)",
            "D:AI(A;;FA;;;OW)",
            "D:P(A;;FA;;;WD)",
            "D:P(A;;FA;;;OW)(A;;FR;;;WD)",
            "D:AI(A;ID;FR;;;WD)(A;;FA;;;OW)",
        ] {
            assert!(!is_private_dacl(shared), "{shared}");
        }
    }

    // 放回舊檔或放上新檔的那一刻，名字底下剛好出現別人的檔：不能蓋掉，手上的都要留著。
    #[test]
    fn save_recovery_never_overwrites_a_file_that_appeared() {
        let (base, note) = dir_with_note("save_recovery_never_overwrites_a_file_that_appeared");
        for original_survives in [true, false] {
            let _ = std::fs::remove_file(&note);
            std::fs::write(&note, OLD_NOTE).unwrap();
            let kept = std::cell::RefCell::new(Vec::new());
            let swap = |staged: &Staged, target: &Path| {
                let failure = displace(staged, target);
                let away = failure.original_at.clone().or(staged.backup.clone()).unwrap();
                kept.borrow_mut().push((staged.tmp.clone(), NEW_NOTE));
                if original_survives {
                    kept.borrow_mut().push((away, OLD_NOTE));
                } else {
                    std::fs::remove_file(away).unwrap();
                }
                Err(failure)
            };
            let place = |from: &Path, to: &Path| {
                std::fs::write(to, "別人的檔").unwrap();
                (STEPS.place)(from, to)
            };
            let steps = SaveSteps { swap: &swap, place: &place, ..STEPS };
            let message = save(&note, &steps).expect_err("應回 Err").error.to_string();
            assert_eq!(read(&note), "別人的檔", "剛出現的檔被蓋掉");
            for (path, content) in kept.take() {
                assert!(message.contains(&path.display().to_string()), "沒說在哪: {message}");
                assert_eq!(read(&path), content);
                std::fs::remove_file(&path).unwrap();
                #[cfg(target_os = "macos")]
                if content == NEW_NOTE {
                    std::fs::remove_dir(path.parent().unwrap()).unwrap();
                }
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    // 系統回報的原檔位置就是原位，只是寫法不同：照一般失敗處理，不能說原檔跑掉了。
    #[cfg(unix)]
    #[test]
    fn save_recognises_the_original_place_written_differently() {
        let (base, note) = dir_with_note("save_recognises_the_original_place_written_differently");
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&base, &alias).unwrap();
        let swap = |_: &Staged, _: &Path| {
            Err(SwapFailure {
                error: io::Error::from_raw_os_error(5),
                original_at: Some(alias.join("note.md")),
            })
        };
        let error = save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect_err("應回 Err").error;
        assert_eq!(error.raw_os_error(), Some(5), "把原位當成別處: {error}");
        assert_eq!(read(&note), OLD_NOTE);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 系統說原檔在別處，那裡也真的有東西，但查不出是不是同一個檔（這裡用斷掉的連結模擬）：
    // 不能當成沒移走，否則會清掉新內容，甚至改用直接寫入。
    #[cfg(unix)]
    #[test]
    fn save_keeps_both_when_it_cannot_tell_if_the_original_moved() {
        let (base, note) = dir_with_note("save_keeps_both_when_it_cannot_tell_if_moved");
        let away = base.join("away.md");
        std::os::unix::fs::symlink(base.join("nowhere"), &away).unwrap();
        let tmp = std::cell::RefCell::new(PathBuf::new());
        let swap = |staged: &Staged, _: &Path| {
            tmp.replace(staged.tmp.clone());
            Err(SwapFailure {
                error: io::ErrorKind::PermissionDenied.into(),
                original_at: Some(away.clone()),
            })
        };
        let result = save(&note, &SaveSteps { swap: &swap, ..STEPS });
        let tmp = tmp.into_inner();
        let message = result.expect_err("查不出來卻說存好了").error.to_string();
        for path in [&note, &away, &tmp] {
            assert!(message.contains(&path.display().to_string()), "沒說在哪: {message}");
        }
        assert_eq!(read(&note), OLD_NOTE);
        assert_eq!(read(&tmp), NEW_NOTE, "新內容被刪");
        let _ = std::fs::remove_dir_all(tmp.parent().unwrap());
        let _ = std::fs::remove_dir_all(&base);
    }

    // 查不出來不等於同一個，也不等於不同。
    #[test]
    fn same_place_is_unknown_when_neither_path_resolves() {
        let (base, note) = dir_with_note("same_place_is_unknown_when_neither_path_resolves");
        assert_eq!(is_same_place(&base.join("a"), &base.join("b")), None);
        assert_eq!(is_same_place(&note, &base.join("b")), None);
        assert_eq!(is_same_place(&note, &base), Some(false));
        assert_eq!(is_same_place(&note, &base.join(".").join("note.md")), Some(true));
        let _ = std::fs::remove_dir_all(&base);
    }

    // 磁碟不支援「不覆蓋改名」時的兩種替代做法，都不能蓋掉已有的檔。
    #[cfg(unix)]
    #[test]
    fn place_without_exclusive_rename_never_overwrites() {
        use std::os::unix::fs::MetadataExt;
        let (base, note) = dir_with_note("place_without_exclusive_rename_never_overwrites");
        let taken = base.join("taken.md");
        std::fs::write(&taken, "別人的檔").unwrap();
        for place in [link_or_copy_new, copy_new, native::place] {
            let error = place(&note, &taken).expect_err("名字有檔應失敗");
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(read(&taken), "別人的檔");
            assert_eq!(read(&note), OLD_NOTE, "沒放成卻動了來源");
        }

        let ino = std::fs::metadata(&note).unwrap().ino();
        let linked = base.join("linked.md");
        link_or_copy_new(&note, &linked).unwrap();
        assert_eq!(std::fs::metadata(&linked).unwrap().ino(), ino, "能用硬連結就不該複製");
        assert!(!note.exists(), "舊名字還在");

        copy_new(&linked, &note).unwrap();
        assert_eq!(read(&note), OLD_NOTE);
        assert_eq!(std::fs::metadata(&note).unwrap().mode() & 0o777, 0o600, "複製品權限變寬");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn save_falls_back_when_directory_refuses_new_files() {
        use std::os::unix::fs::PermissionsExt;
        let (base, note) = dir_with_note("save_falls_back_when_directory_refuses_new_files");
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o555)).unwrap();

        let result = save(&note, &STEPS);
        let new_file = save(&base.join("new.md"), &STEPS);

        // 先還原權限再斷言，失敗時才不會留下刪不掉的唯讀目錄。
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).unwrap();
        let after = read(&note);
        let names = list_file_names(&base);
        let _ = std::fs::remove_dir_all(&base);

        result.expect("資料夾唯讀但檔案可寫，應仍存得了");
        assert_eq!(after, NEW_NOTE);
        assert!(new_file.is_err(), "唯讀資料夾裡建不了新檔");
        assert_eq!(names, ["note.md"]);
    }

    // 換檔只看資料夾權限，不擋的話唯讀檔會被悄悄換掉。
    #[test]
    fn save_refuses_readonly_file() {
        let (base, note) = dir_with_note("save_refuses_readonly_file");
        let writable = std::fs::metadata(&note).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&note, readonly).unwrap();
        // 換檔這一步假裝什麼都肯換，確認擋下來的是我們自己的檢查。
        let swap = |staged: &Staged, target: &Path| {
            std::fs::rename(&staged.tmp, target)
                .map_err(|error| SwapFailure { error, original_at: None })
        };

        let result = save(&note, &SaveSteps { swap: &swap, ..STEPS });
        let after = read(&note);
        let still_readonly = std::fs::metadata(&note).unwrap().permissions().readonly();
        let names = list_file_names(&base);
        // Windows 刪不掉唯讀檔，先還原再清理。
        let _ = std::fs::set_permissions(&note, writable);
        let _ = std::fs::remove_dir_all(&base);

        let failure = result.expect_err("唯讀檔應拒絕");
        assert_eq!(failure.error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!failure.original_damaged);
        assert_eq!(after, OLD_NOTE, "唯讀檔被改動");
        assert!(still_readonly, "唯讀屬性被拿掉");
        assert_eq!(names, ["note.md"]);
    }

    // 檔名上限多半是 255 bytes（這個檔名 243），macOS 的路徑上限是 1024 bytes：
    // 暫存檔名若比原檔名長，加上去就會超過。
    #[test]
    fn save_handles_long_names_and_paths() {
        let (base, _) = dir_with_note("save_handles_long_names_and_paths");
        let mut deep = base.clone();
        while deep.as_os_str().len() < 950 {
            deep.push("d".repeat(40));
        }
        deep.push("d".repeat(1015 - deep.as_os_str().len()));
        std::fs::create_dir_all(&deep).unwrap();
        let swaps = std::cell::Cell::new(0);
        let swap = |staged: &Staged, target: &Path| {
            swaps.set(swaps.get() + 1);
            native::swap(staged, target)
        };
        let steps = SaveSteps { swap: &swap, ..STEPS };

        for long in [base.join(format!("{}.md", "字".repeat(80))), deep.join("a.md")] {
            save_file(&long, OLD_NOTE.as_bytes(), &steps).expect("建立失敗");
            save(&long, &steps).expect("覆寫失敗");
            assert_eq!(read(&long), NEW_NOTE);
        }
        assert_eq!(swaps.get(), 2, "沒有走換檔");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 相對連結、多層連結、指向還不存在的檔：連結都要留著，寫到它最後指向的檔。
    #[cfg(unix)]
    #[test]
    fn save_writes_through_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let (base, note) = dir_with_note("save_writes_through_symlinks");
        let links = base.join("links");
        std::fs::create_dir(&links).unwrap();
        let cases = [
            ("absolute.md", note.clone(), note.clone()),
            ("relative.md", PathBuf::from("../note.md"), note.clone()),
            ("chain.md", PathBuf::from("relative.md"), note.clone()),
            ("dangling.md", PathBuf::from("../created.md"), base.join("created.md")),
        ];
        for (name, points_to, real) in cases {
            let link = links.join(name);
            symlink(&points_to, &link).unwrap();
            if real == note {
                std::fs::write(&note, OLD_NOTE).unwrap();
            }

            let target = resolve_save_target(&link).unwrap();
            assert_eq!(target.path, real, "{name}: 解析到錯的檔");
            save_to(&target, NEW_NOTE.as_bytes(), &STEPS).unwrap();

            assert_eq!(std::fs::read_link(&link).expect("連結不見了"), points_to, "{name}");
            assert_eq!(read(&real), NEW_NOTE, "{name}: 沒寫到連結指向的檔");
        }
        symlink("loop.md", links.join("loop.md")).unwrap();
        assert!(resolve_save_target(&links.join("loop.md")).is_err(), "繞圈的連結應拒絕");

        // 資料夾進不去，看不出裡面的 link.md 是不是連結：不能當成一般檔。
        let locked = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(&links, locked).unwrap();
        let resolved = resolve_save_target(&links.join("absolute.md"));
        std::fs::set_permissions(&links, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&base);
        assert!(resolved.is_err(), "看不出是不是連結時應拒絕");
    }

    // 管道測試每一步最多等這麼久。沒有時限的話，出錯時整個 CI job 會一直等。
    #[cfg(unix)]
    const PIPE_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

    #[cfg(unix)]
    fn make_pipe(dir: &Path) -> PathBuf {
        let pipe = dir.join("pipe.md");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        pipe
    }

    // 打開讀取端（卡住的寫入才會繼續），等 saved 送來存檔結果，回傳讀到的內容。
    // 不能用會等待的開法：macOS 偶爾會漏掉「寫入端已關閉」的通知，讀取端就永遠等下去
    // （實測約數萬次一次，跟我們的程式無關）。
    #[cfg(unix)]
    fn read_pipe_until_saved<E: std::fmt::Debug>(
        pipe: &Path,
        saved: &std::sync::mpsc::Receiver<Result<(), E>>,
    ) -> String {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        const O_NONBLOCK: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 0x4 };
        let mut reader = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(pipe)
            .unwrap_or_else(|e| panic!("讀管道：讀取端開不了: {e}，存檔: {:?}", saved.try_recv()));
        let result = saved.recv_timeout(PIPE_LIMIT);
        let mut content = Vec::new();
        let read = reader.read_to_end(&mut content);
        let content = String::from_utf8_lossy(&content).into_owned();
        match result {
            Ok(Ok(())) => content,
            Ok(Err(e)) => panic!("讀管道：存檔失敗: {e:?}，已讀到 {content:?}（{read:?}）"),
            Err(e) => panic!("讀管道：存檔沒有回應: {e}，已讀到 {content:?}（{read:?}）"),
        }
    }

    // 具名管道不能換檔：換了它就變成一般檔，等在另一頭的程式永遠收不到內容。
    #[cfg(unix)]
    #[test]
    fn save_writes_into_named_pipe() {
        use std::os::unix::fs::FileTypeExt;
        let (base, _) = dir_with_note("save_writes_into_named_pipe");
        let pipe = make_pipe(&base);
        let (saved, wait_saved) = std::sync::mpsc::channel();
        std::thread::spawn({
            let pipe = pipe.clone();
            move || saved.send(save(&pipe, &STEPS))
        });
        let content = read_pipe_until_saved(&pipe, &wait_saved);
        let still_pipe = std::fs::symlink_metadata(&pipe).unwrap().file_type().is_fifo();
        assert!(still_pipe, "管道被換成一般檔");
        assert_eq!(content, NEW_NOTE);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "macos")]
    const TAGS: &str = "com.apple.metadata:_kMDItemUserTags";

    #[cfg(target_os = "macos")]
    fn run(cmd: &str, args: &[&str], path: &Path) -> String {
        let out = std::process::Command::new(cmd).args(args).arg(path).output().unwrap();
        assert!(out.status.success(), "{cmd} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    // ls -le 的第一行是檔案本身，其餘每行一條 ACL。
    #[cfg(target_os = "macos")]
    fn acl(path: &Path) -> Vec<String> {
        run("/bin/ls", &["-le"], path).lines().skip(1).map(|line| line.trim().into()).collect()
    }

    #[cfg(target_os = "macos")]
    fn chmod(args: &[&str], path: &Path) {
        run("/bin/chmod", args, path);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn save_keeps_permissions_and_extended_attributes() {
        use std::os::{macos::fs::FileTimesExt, unix::fs::MetadataExt};
        let (base, note) = dir_with_note("save_keeps_permissions_and_extended_attributes");
        run("/usr/bin/xattr", &["-w", TAGS, "紅色"], &note);
        chmod(&["+a", "group:everyone allow read"], &note);
        // everyone（gid 12）人人都在裡面，跟暫存目錄的預設群組不同。
        std::os::unix::fs::chown(&note, None, Some(12)).unwrap();
        chmod(&["640"], &note);
        // 建立日期早於修改日期：兩者相同的話，系統會自動把建立日期往前拉，測不出有沒有保留。
        let day = |n: u64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400 * n);
        let times = std::fs::FileTimes::new().set_created(day(18_000)).set_modified(day(19_000));
        std::fs::File::options().write(true).open(&note).unwrap().set_times(times).unwrap();
        let (before, acl_before) = (std::fs::metadata(&note).unwrap(), acl(&note));

        save(&note, &STEPS).unwrap();

        let (after, acl_after) = (std::fs::metadata(&note).unwrap(), acl(&note));
        let tags = run("/usr/bin/xattr", &["-p", TAGS], &note);
        let _ = std::fs::remove_dir_all(&base);
        assert_ne!(after.ino(), before.ino(), "沒有走換檔，這條測不到東西");
        assert_eq!(after.mode(), before.mode(), "權限變了");
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()), "擁有者或群組變了");
        assert_eq!(after.created().unwrap(), before.created().unwrap(), "建立日期變了");
        assert!(after.modified().unwrap() > before.modified().unwrap(), "修改日期沒更新");
        assert_eq!(tags.trim_end(), "紅色", "Finder 標籤不見了");
        assert_eq!(acl_before.len(), 1);
        assert_eq!(acl_after, acl_before, "ACL 變了");
    }

    // 私人檔案移進「新檔人人可讀寫」的共用資料夾：存檔後不能多出那條權限，暫存檔也不能讓人看。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_does_not_pick_up_permissions_from_the_folder() {
        use std::os::unix::fs::MetadataExt;
        let (base, note) = dir_with_note("save_does_not_pick_up_permissions_from_the_folder");
        chmod(&["600"], &note);
        chmod(&["+a", "group:everyone allow read,write,file_inherit"], &base);
        let ino = std::fs::metadata(&note).unwrap().ino();
        let swap = |staged: &Staged, target: &Path| {
            assert_eq!(std::fs::metadata(&staged.tmp).unwrap().mode() & 0o777, 0o600);
            assert_eq!(acl(&staged.tmp), [""; 0], "暫存檔繼承了資料夾的權限");
            native::swap(staged, target)
        };

        save(&note, &SaveSteps { swap: &swap, ..STEPS }).unwrap();

        let (after, acl) = (std::fs::metadata(&note).unwrap(), acl(&note));
        let _ = std::fs::remove_dir_all(&base);
        assert_ne!(after.ino(), ino, "沒有走換檔，這條測不到東西");
        assert_eq!(after.mode() & 0o777, 0o600);
        assert_eq!(acl, [""; 0], "多出資料夾的權限");
    }

    // 系統讀不到延伸屬性就搬不過去：不能換檔，否則標籤與 ACL 會不見。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_keeps_attributes_it_is_not_allowed_to_read() {
        let (base, note) = dir_with_note("save_keeps_attributes_it_is_not_allowed_to_read");
        run("/usr/bin/xattr", &["-w", TAGS, "紅色"], &note);
        chmod(&["+a", "group:everyone deny readextattr"], &note);
        let before = acl(&note);
        let swap = |_: &Staged, _: &Path| panic!("讀不到屬性還去換檔");

        let result = save(&note, &SaveSteps { swap: &swap, ..STEPS });

        let (after, content) = (acl(&note), read(&note));
        chmod(&["-N"], &note);
        let tags = run("/usr/bin/xattr", &["-p", TAGS], &note);
        let _ = std::fs::remove_dir_all(&base);
        result.expect("檔案可寫，應仍存得了");
        assert_eq!(content, NEW_NOTE);
        assert_eq!(after, before, "ACL 變了");
        assert_eq!(tags.trim_end(), "紅色", "Finder 標籤不見了");
    }

    // /tmp 裡建的檔群組是 wheel，一般使用者換不回去。不檢查的話系統照樣回報換檔成功，
    // 但群組變了，0660 也縮成 0600，原本能讀的人就讀不到了。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_keeps_a_group_it_cannot_assign() {
        use std::os::unix::fs::MetadataExt;
        let (base, note) = dir_with_note("save_keeps_a_group_it_cannot_assign");
        let from_tmp = PathBuf::from(format!("/private/tmp/plume-test-{}.md", std::process::id()));
        std::fs::write(&from_tmp, OLD_NOTE).unwrap();
        chmod(&["660"], &from_tmp);
        std::fs::rename(&from_tmp, &note).unwrap();
        let before = std::fs::metadata(&note).unwrap();
        assert_ne!(before.gid(), std::fs::metadata(&base).unwrap().gid(), "前提不成立");

        save(&note, &STEPS).expect("應仍存得了");

        let after = std::fs::metadata(&note).unwrap();
        assert_eq!(read(&note), NEW_NOTE);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!((after.mode(), after.gid()), (before.mode(), before.gid()));
    }

    // 禁止刪除：設在原檔上時換不掉，而且系統會把那條 ACL 搬到暫存檔，連暫存檔都刪不掉；
    // 設成由新檔繼承時，寫到一半失敗的新檔會刪不掉。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_leaves_nothing_behind_when_deleting_is_denied() {
        let (base, note) = dir_with_note("save_leaves_nothing_behind_when_deleting_is_denied");
        let failing = SaveSteps { write: &failing_write(io::ErrorKind::StorageFull), ..STEPS };
        let staged_dir = std::cell::RefCell::new(None);
        let swap = |staged: &Staged, target: &Path| {
            staged_dir.replace(staged.dir.clone());
            native::swap(staged, target)
        };

        chmod(&["+a", "group:everyone deny delete"], &note);
        save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect("檔案可寫，應仍存得了");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(*staged_dir.borrow(), None, "明知換不掉還去換");
        chmod(&["-N"], &note);

        chmod(&["+a", "group:everyone deny delete,file_inherit,only_inherit"], &base);
        std::fs::write(&note, OLD_NOTE).unwrap();
        save(&note, &failing).expect_err("應回 Err");
        assert_eq!(read(&note), OLD_NOTE);
        save(&base.join("new.md"), &failing).expect_err("應回 Err");
        save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect("應存得了");
        assert_eq!(read(&note), NEW_NOTE);
        assert!(!staged_dir.take().expect("沒有走換檔").exists(), "留下暫存資料夾");
        let names = list_file_names(&base);
        chmod(&["-N"], &base);
        for name in &names {
            chmod(&["-N"], &base.join(name));
        }
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(names, ["note.md"], "有殘留");
    }

    // 收件資料夾：新檔繼承「禁止讀、禁止刪」，資料夾也禁止刪子項目。寫到一半失敗又刪不掉時，
    // 留下的檔要是空的，繼承來的 ACL 要還在，不然原本讀不到的人就讀得到半份內容。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_leaves_only_an_empty_protected_file_when_it_cannot_delete() {
        let (base, _) = dir_with_note("save_leaves_only_an_empty_protected_file");
        let new = base.join("new.md");
        chmod(&["+a", "group:everyone deny delete_child"], &base);
        for denied in ["read", "readsecurity", "readattr"] {
            let rule = format!("group:everyone deny {denied},delete,file_inherit,only_inherit");
            chmod(&["+a", &rule], &base);
            let acl_before = std::cell::RefCell::new(Vec::new());
            let write = |file: &mut std::fs::File, bytes: &[u8]| {
                if denied == "read" {
                    acl_before.replace(acl(&new));
                }
                failing_write(io::ErrorKind::StorageFull)(file, bytes)
            };
            let reported = std::cell::RefCell::new(Vec::new());
            let report = |path: &Path, _: &io::Error| reported.borrow_mut().push(path.to_owned());
            let steps = SaveSteps { write: &write, report_leftover: &report, ..STEPS };

            let result = save(&new, &steps);

            let still_denied = match denied {
                "read" => acl(&new) == *acl_before.borrow() && acl_before.borrow().len() == 1,
                _ => new.symlink_metadata().is_err(),
            };
            let unreadable = std::fs::read(&new).is_err();
            // 換掉 ACL 才看得到內容、也才清得掉。
            chmod(&["-N"], &new);
            let content = read(&new);
            chmod(&["-a", &rule], &base);
            chmod(&["-N"], &base);
            std::fs::remove_file(&new).unwrap();
            chmod(&["+a", "group:everyone deny delete_child"], &base);

            let error = result.expect_err("應回 Err").error;
            assert_eq!(error.kind(), io::ErrorKind::StorageFull);
            let left = format!("an empty file was left at {}", new.display());
            assert!(error.to_string().contains(&left), "{denied}: 訊息與實際不符: {error}");
            assert_eq!(content, "", "{denied}: 留下了內容");
            assert!(still_denied, "{denied}: 原本的 ACL 不見了");
            assert!(denied != "read" || unreadable, "變成讀得到");
            assert_eq!(*reported.borrow(), std::slice::from_ref(&new));
        }
        chmod(&["-N"], &base);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 內容已經寫完，只是查不出檔案身分：那是使用者唯一的一份，不能清空或刪掉。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_keeps_a_complete_new_file_it_cannot_identify() {
        let (base, _) = dir_with_note("save_keeps_a_complete_new_file_it_cannot_identify");
        let new = base.join("new.md");
        chmod(&["+a", "group:everyone deny readattr,file_inherit,only_inherit"], &base);
        let steps = SaveSteps { report_leftover: &|_, _| {}, ..STEPS };
        let result = save(&new, &steps);
        chmod(&["-N"], &new);
        let content = read(&new);
        chmod(&["-N"], &base);
        let _ = std::fs::remove_dir_all(&base);
        assert!(result.is_err(), "前提不成立：查得到身分");
        assert_eq!(content, NEW_NOTE);
    }

    // 換檔失敗後查不出檔案在哪：不能當成「不見了」或「還在原位」，兩份都要留著並說出位置。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_keeps_everything_when_it_cannot_tell_where_files_are() {
        let (base, _) = dir_with_note("save_keeps_everything_when_it_cannot_tell");
        let (folder, elsewhere) = (base.join("folder"), base.join("elsewhere"));
        std::fs::create_dir(&elsewhere).unwrap();
        let (note, away) = (folder.join("note.md"), elsewhere.join("away.md"));
        // 原檔移走後：(1) 原位查不到；(2) 移去的檔禁止讀屬性，exists() 會說不在；
        // (3) 原位又出現別的檔，而移去的檔查不到。
        for case in 1..=3 {
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(&note, OLD_NOTE).unwrap();
            let tmp = std::cell::RefCell::new(PathBuf::new());
            let swap = |staged: &Staged, target: &Path| {
                tmp.replace(staged.tmp.clone());
                std::fs::rename(target, &away).unwrap();
                match case {
                    1 => chmod(&["000"], &folder),
                    _ => chmod(&["+a", "group:everyone deny readattr"], &away),
                }
                if case == 3 {
                    std::fs::write(target, "別人的檔").unwrap();
                }
                assert!(case == 1 || !away.exists(), "前提不成立");
                Err(SwapFailure {
                    error: io::ErrorKind::PermissionDenied.into(),
                    original_at: Some(away.clone()),
                })
            };

            let result = save(&note, &SaveSteps { swap: &swap, ..STEPS });

            chmod(&["755"], &folder);
            chmod(&["-N"], &away);
            let tmp = tmp.into_inner();
            let message = result.expect_err("查不到卻說存好了").error.to_string();
            for path in [&away, &tmp] {
                assert!(message.contains(&path.display().to_string()), "{case}: {message}");
            }
            assert_eq!(read(&away), OLD_NOTE, "{case}: 舊內容不見了");
            assert_eq!(read(&tmp), NEW_NOTE, "{case}: 新內容不見了");
            if case == 3 {
                assert_eq!(read(&note), "別人的檔");
            } else {
                assert!(!note.exists(), "{case}: 查不到卻動了原位");
            }
            std::fs::remove_dir_all(tmp.parent().unwrap()).unwrap();
            std::fs::remove_dir_all(&folder).unwrap();
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "macos")]
    fn attribute(path: &Path, name: &str) -> String {
        run("/usr/bin/xattr", &["-px", name], path)
    }

    // 系統換檔自己會丟掉前五種。下載來的檔、TextEdit 存過的檔都帶著它們，要保留，
    // 而且仍要走換檔，不能為了保留就改成直接寫入。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_keeps_attributes_the_system_would_drop() {
        use std::os::unix::fs::MetadataExt;
        let (base, note) = dir_with_note("save_keeps_attributes_the_system_would_drop");
        let fork: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(note.join("..namedfork/rsrc"), &fork).unwrap();
        let finder_info = format!("{:0<64}", "5445585474747874");
        run("/usr/bin/xattr", &["-wx", "com.apple.FinderInfo", &finder_info], &note);
        let texts = [
            ("com.apple.TextEncoding", "utf-8;134217984"),
            ("com.apple.quarantine", "0081;65a1b2c3;Safari;11111111-2222-3333-4444-555555555555"),
            ("plume.test#N", "x"),
            ("plume.test", "一般自訂屬性"),
            ("plume.empty", ""),
            (TAGS, "紅色"),
        ];
        for (name, value) in texts {
            run("/usr/bin/xattr", &["-w", name, value], &note);
        }
        chmod(&["+a", "group:everyone deny writeextattr"], &note);
        chmod(&["640"], &note);
        let names = ["com.apple.FinderInfo"].into_iter().chain(texts.map(|(name, _)| name));
        let snapshot = || names.clone().map(|name| attribute(&note, name)).collect::<Vec<_>>();
        let (before, meta, acl_before) = (snapshot(), std::fs::metadata(&note).unwrap(), acl(&note));

        for round in 1..=2 {
            let ino = std::fs::metadata(&note).unwrap().ino();
            save(&note, &STEPS).unwrap();
            let after = std::fs::metadata(&note).unwrap();
            assert_ne!(after.ino(), ino, "第 {round} 次沒有走換檔");
            assert_eq!(read(&note), NEW_NOTE);
            assert_eq!(snapshot(), before, "第 {round} 次存檔後屬性變了");
            let kept = std::fs::read(note.join("..namedfork/rsrc")).unwrap();
            assert!(kept == fork, "第 {round} 次存檔後資源分支變了");
            assert_eq!(after.mode(), meta.mode(), "權限變了");
            assert_eq!(acl(&note), acl_before, "ACL 變了");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    // 系統說設好了，其實沒存進去（HFS+ 空間不夠放資源分支時就是這樣）：要當成空間不足。
    // 系統管理的屬性例外，它們本來就可能被改寫或略過。
    #[cfg(target_os = "macos")]
    #[test]
    fn attributes_that_were_not_really_stored_count_as_no_space() {
        let (base, note) = dir_with_note("attributes_that_were_not_really_stored");
        let fork = "com.apple.ResourceFork";
        let finder_info = format!("{:0<64}", "5445585474747874");
        let copy = std::fs::File::create(base.join("copy")).unwrap();
        let skip = |_: &std::fs::File, _: &std::ffi::CStr, _: &[u8]| Ok(true);
        for name in [fork, "com.apple.FinderInfo", "com.apple.TextEncoding", TAGS, "plume.test"] {
            let hex = if name.ends_with("FinderInfo") { &finder_info } else { "414243" };
            run("/usr/bin/xattr", &["-wx", name, hex], &note);
            let error = native::carry_with(&note, &copy, native::list_names, skip).expect_err(name);
            assert_eq!(error.kind(), io::ErrorKind::StorageFull, "{name}");
            assert!(matches!(ReplaceError::classify(error), ReplaceError::Failed(_)));
            run("/usr/bin/xattr", &["-d", name], &note);
        }

        run("/usr/bin/xattr", &["-w", "plume.test", "0123456789"], &note);
        let partly = |file: &std::fs::File, name: &std::ffi::CStr, value: &[u8]| {
            native::set_attribute(file, name, &value[..value.len() / 2])
        };
        let error = native::carry_with(&note, &copy, native::list_names, partly).expect_err("只存了一半");
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);

        // 設的時候就說失敗的，錯誤要原樣傳出來。
        let fails = |_: &std::fs::File, _: &std::ffi::CStr, _: &[u8]| {
            Err(io::Error::from_raw_os_error(5))
        };
        let error = native::carry_with(&note, &copy, native::list_names, fails).expect_err("錯誤被吞掉");
        assert_eq!(error.raw_os_error(), Some(5));
        run("/usr/bin/xattr", &["-d", "plume.test"], &note);

        for name in ["com.apple.quarantine", "com.apple.macl"] {
            run("/usr/bin/xattr", &["-w", name, "0081;65a1b2c3;Safari;X"], &note);
        }
        let rewritten = |file: &std::fs::File, name: &std::ffi::CStr, _: &[u8]| {
            if name.to_bytes().ends_with(b"quarantine") {
                native::set_attribute(file, name, b"0001;;;")?;
            }
            Ok(true)
        };
        native::carry_with(&note, &copy, native::list_names, rewritten).expect("系統改寫或略過的屬性擋下了存檔");

        // 系統不准設而略過的，不能說成空間不足。
        run("/usr/bin/xattr", &["-w", TAGS, "x"], &note);
        let not_allowed = |_: &std::fs::File, _: &std::ffi::CStr, _: &[u8]| Ok(false);
        native::carry_with(&note, &copy, native::list_names, not_allowed)
            .expect("系統不准設的屬性擋下了存檔");

        // 核對時出了別的錯（這裡是「檔」根本不是檔），也不能說成空間不足。
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let not_a_file = std::fs::File::from(std::os::fd::OwnedFd::from(socket));
        let error =
            native::carry_with(&note, &not_a_file, native::list_names, skip).expect_err("沒有核對");
        assert_ne!(error.kind(), io::ErrorKind::StorageFull, "{error}");
        assert!(error.raw_os_error().is_some(), "原本的錯誤不見了: {error}");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 只有「列不出屬性」走這條路；沒有屬性機制的磁碟、I/O 錯誤各走各的。
    #[cfg(target_os = "macos")]
    #[test]
    fn only_unlistable_attributes_count_as_broken() {
        let list = |code| native::list_result(Err(io::Error::from_raw_os_error(code)));
        let broken = list(93).expect_err("列不出屬性卻當成沒有");
        assert!(matches!(ReplaceError::classify(broken), ReplaceError::Broken));
        let (base, note) = dir_with_note("only_unlistable_attributes_count_as_broken");
        let copy = std::fs::File::create(base.join("copy")).unwrap();
        let unlistable = |_: &std::ffi::CStr| Err(io::Error::from_raw_os_error(93));
        let error = native::carry_with(&note, &copy, unlistable, native::set_attribute)
            .expect_err("列不出屬性卻繼續換檔");
        assert!(matches!(ReplaceError::classify(error), ReplaceError::Broken));
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(list(45).unwrap(), b"");
        assert!(matches!(ReplaceError::classify(list(5).unwrap_err()), ReplaceError::Failed(_)));
        assert!(matches!(ReplaceError::classify(list(13).unwrap_err()), ReplaceError::Refused));
        // 別的步驟回同一個錯誤碼（例如屬性剛好被別的程式刪掉）不算。
        let elsewhere = io::Error::from_raw_os_error(93);
        assert!(matches!(ReplaceError::classify(elsewhere), ReplaceError::Failed(_)));
    }

    // 系統管理的屬性設不了不算失敗；使用者的屬性放不進去就要讓呼叫端知道，才會改走直接寫入。
    #[cfg(target_os = "macos")]
    #[test]
    fn only_system_managed_attributes_may_be_left_behind() {
        let (base, note) = dir_with_note("only_system_managed_attributes_may_be_left_behind");
        let file = std::fs::File::options().write(true).open(&note).unwrap();
        let stored = native::set_attribute(&file, c"com.apple.root.installed", b"x");
        assert!(!stored.expect("不該算失敗"), "略過了卻說有設");
        assert!(native::set_attribute(&file, c"plume.test", b"x").unwrap(), "設了卻說略過");
        let listed = run("/usr/bin/xattr", &[], &note);
        assert!(!listed.contains("root.installed"), "前提不成立：系統讓一般程式設了它");

        let too_long = std::ffi::CString::new("n".repeat(200)).unwrap();
        let error = native::set_attribute(&file, &too_long, b"x").expect_err("放不進去卻沒說");
        assert!(is_unsupported(&error), "應改走直接寫入: {error:?}");

        // 同樣是 EPERM，但不是系統管理的屬性：不能略過。
        run("/usr/bin/chflags", &["uchg"], &note);
        let result = native::set_attribute(&file, c"plume.test", b"x");
        run("/usr/bin/chflags", &["nouchg"], &note);
        assert!(is_denied(&result.expect_err("使用者的屬性沒放進去卻沒說")));
        let _ = std::fs::remove_dir_all(&base);
    }

    // 錯誤碼與原檔位置都藏在 NSError 裡，讀錯就會誤判成可以退回，或找不到原檔。
    #[cfg(target_os = "macos")]
    #[test]
    fn swap_failure_reads_cause_and_original_location() {
        use objc2_foundation::{NSDictionary, NSError, NSString, NSURL};
        let error = |domain: &str, code, key: &str, value: &objc2::runtime::AnyObject| {
            let info = NSDictionary::from_slices(&[&*NSString::from_str(key)], &[value]);
            let domain = NSString::from_str(domain);
            // SAFETY：userInfo 的值型別符合各個 key 的規定。
            unsafe { NSError::errorWithDomain_code_userInfo(&domain, code, Some(&info)) }
        };
        let text = NSString::from_str("x");
        let posix = error("NSPOSIXErrorDomain", 28, "NSLocalizedDescription", &text);
        let cocoa = error("NSCocoaErrorDomain", 640, "NSUnderlyingError", &posix);
        assert_eq!(native::swap_failure(&cocoa).error.raw_os_error(), Some(28));

        let url = NSURL::from_file_path("/somewhere/note.md").unwrap();
        let moved = error("NSCocoaErrorDomain", 512, "NSFileOriginalItemLocationKey", &url);
        let failure = native::swap_failure(&moved);
        assert_eq!(failure.original_at.as_deref(), Some(Path::new("/somewhere/note.md")));
        assert!(!is_denied(&failure.error) && !is_unsupported(&failure.error), "不明錯誤不能退回");
    }

    // ----- Windows 專屬：只有 CI 跑得到 -----

    #[cfg(windows)]
    fn icacls(path: &Path, args: &[&str]) -> String {
        // icacls 不收 \\?\ 開頭的路徑。
        let plain = path.to_str().unwrap().trim_start_matches(r"\\?\");
        let out = std::process::Command::new("icacls").arg(plain).args(args).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "icacls {args:?}: {text}");
        text
    }

    // 個別設定的權限與替代資料流都要在，資料夾給所有人的權限不能跑進來，也不能留下備份。
    #[cfg(windows)]
    #[test]
    fn save_keeps_windows_acl_and_streams() {
        let (base, note) = dir_with_note("save_keeps_windows_acl_and_streams");
        icacls(&base, &["/grant", "*S-1-1-0:(OI)(CI)F"]);
        let me = format!("{}:F", std::env::var("USERNAME").unwrap());
        icacls(&note, &["/inheritance:r", "/grant:r", &me]);
        let stream = PathBuf::from(format!("{}:tag", note.display()));
        std::fs::write(&stream, "紅色").unwrap();
        let before = icacls(&note, &[]);
        assert!(!before.contains("(I)"), "前提不成立：還有繼承來的權限: {before}");
        let swapped = std::cell::Cell::new(false);
        let swap = |staged: &Staged, target: &Path| {
            let acl = icacls(&staged.tmp, &[]);
            assert!(!acl.contains("(I)"), "暫存檔帶著資料夾的權限: {acl}");
            native::swap(staged, target)?;
            swapped.set(true);
            Ok(())
        };

        save(&note, &SaveSteps { swap: &swap, ..STEPS }).unwrap();

        assert!(swapped.get(), "沒有走換檔，這條測不到東西");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(icacls(&note, &[]), before, "權限變了");
        assert_eq!(read(&stream), "紅色", "替代資料流不見了");
        assert_eq!(list_file_names(&base), ["note.md"], "留下備份或暫存檔");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 別的程式開著檔而且不准刪除：換不了檔，但直接寫入可以。
    #[cfg(windows)]
    #[test]
    fn save_works_while_another_handle_blocks_deletion() {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        let (base, note) = dir_with_note("save_works_while_another_handle_blocks_deletion");
        let other =
            std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(&note).unwrap();
        let refused = std::cell::Cell::new(false);
        let swap = |staged: &Staged, target: &Path| {
            let result = native::swap(staged, target);
            refused.set(result.is_err());
            result
        };

        save(&note, &SaveSteps { swap: &swap, ..STEPS }).expect("應退回直接寫入");

        assert!(refused.get(), "前提不成立：換檔沒有被擋");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(list_file_names(&base), ["note.md"], "留下備份或暫存檔");
        drop(other);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 資料夾讓新檔繼承「禁止刪除」：寫到一半失敗的新檔與暫存檔仍要清得掉。
    #[cfg(windows)]
    #[test]
    fn save_cleans_up_when_windows_folder_denies_deletion() {
        let (base, note) = dir_with_note("save_cleans_up_when_windows_folder_denies_deletion");
        icacls(&base, &["/deny", "*S-1-1-0:(DC)"]);
        icacls(&base, &["/deny", "*S-1-1-0:(OI)(IO)(DE)"]);
        let steps = SaveSteps { write: &failing_write(io::ErrorKind::StorageFull), ..STEPS };

        let results = [save(&note, &steps), save(&base.join("new.md"), &steps)];

        let (after, names) = (read(&note), list_file_names(&base));
        icacls(&base, &["/remove:d", "*S-1-1-0", "/T"]);
        let _ = std::fs::remove_dir_all(&base);
        for result in results {
            // 建檔就失敗的話是別的錯誤，那樣測不到清理。
            assert_eq!(result.expect_err("應回 Err").error.kind(), io::ErrorKind::StorageFull);
        }
        assert_eq!(after, OLD_NOTE);
        assert_eq!(names, ["note.md"], "有殘留");
    }

    // 一般筆記：權限全部繼承自資料夾，存檔前後要一模一樣。
    #[cfg(windows)]
    #[test]
    fn save_keeps_inherited_windows_acl() {
        let (base, note) = dir_with_note("save_keeps_inherited_windows_acl");
        icacls(&base, &["/grant", "*S-1-1-0:(OI)(CI)R"]);
        let before = icacls(&note, &[]);
        assert!(before.contains("(I)"), "前提不成立：沒有繼承來的權限: {before}");
        let swapped = std::cell::Cell::new(false);
        let swap = |staged: &Staged, target: &Path| {
            native::swap(staged, target)?;
            swapped.set(true);
            Ok(())
        };
        save(&note, &SaveSteps { swap: &swap, ..STEPS }).unwrap();
        assert!(swapped.get(), "沒有走換檔，這條測不到東西");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(icacls(&note, &[]), before, "權限變了");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 資料夾讓新檔繼承「Everyone 可讀」：暫存檔從建立那一刻到寫入內容時都不能有那條。
    #[cfg(windows)]
    #[test]
    fn save_temporary_file_is_private_from_the_start() {
        let (base, note) = dir_with_note("save_temporary_file_is_private_from_the_start");
        icacls(&base, &["/grant", "*S-1-1-0:(OI)(CI)R"]);
        let (staged, file) = native::stage(&note).unwrap();
        let created = native::dacl(&file).unwrap();
        drop(file);
        std::fs::remove_file(&staged.tmp).unwrap();
        assert!(is_private_dacl(&created), "建立當下就讓別人讀得到: {created}");

        let writes = std::cell::Cell::new(0);
        let write = |file: &mut std::fs::File, bytes: &[u8]| {
            let dacl = native::dacl(file)?;
            assert!(!dacl.contains(";WD)"), "寫入內容時 Everyone 讀得到: {dacl}");
            writes.set(writes.get() + 1);
            file.write_all(bytes)
        };
        let swap = |staged: &Staged, target: &Path| {
            assert_eq!(writes.get(), 1);
            native::swap(staged, target)
        };
        save(&note, &SaveSteps { write: &write, swap: &swap, ..STEPS }).unwrap();
        assert_eq!(writes.get(), 1, "退回了直接寫入");
        assert_eq!(read(&note), NEW_NOTE);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 權限沒有照要求限制住（這裡先把暫存檔開放給 Everyone 來模擬）：內容不能寫進去。
    #[cfg(windows)]
    #[test]
    fn save_does_not_trust_a_temporary_file_others_can_read() {
        let (base, note) = dir_with_note("save_does_not_trust_a_temporary_file_others_can_read");
        let prepare = |staged: &Staged, file: &std::fs::File, target: &Path| {
            icacls(&staged.tmp, &["/grant", "*S-1-1-0:R"]);
            let result = native::prepare(staged, file, target);
            assert_eq!(result.as_ref().unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(file.metadata()?.len(), 0);
            result
        };
        let writes = std::cell::Cell::new(0);
        let write = |file: &mut std::fs::File, bytes: &[u8]| {
            writes.set(writes.get() + 1);
            file.write_all(bytes)
        };
        let swap = |_: &Staged, _: &Path| panic!("不該換檔");
        let steps = SaveSteps { prepare: &prepare, write: &write, swap: &swap, ..STEPS };
        save(&note, &steps).expect("應改走直接寫入");
        assert_eq!(writes.get(), 1, "內容寫進了暫存檔");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(list_file_names(&base), ["note.md"], "留下暫存檔");
        let _ = std::fs::remove_dir_all(&base);
    }

    // ----- 存檔的權限邊界：直接呼叫 command 本體，scope 是 plugin-fs 建的真貨 -----
    //
    // Windows 不跑：mock app 會讓 Windows 的測試執行檔載入失敗，見 Cargo.toml 的說明。

    #[cfg(not(windows))]
    fn app_with_fs_scope() -> tauri::App<tauri::test::MockRuntime> {
        tauri::test::mock_builder()
            .plugin(tauri_plugin_fs::init())
            .invoke_handler(tauri::generate_handler![save_markdown_file])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap()
    }

    #[cfg(not(windows))]
    fn save_via_command(
        app: &tauri::App<tauri::test::MockRuntime>,
        path: &Path,
    ) -> Result<(), SaveError> {
        let path = tauri::path::SafePathBuf::new(path.to_path_buf())
            .map_err(|e| SaveError { message: e.into(), original_damaged: false })?;
        save_markdown_file(app.handle().clone(), path, NEW_NOTE.into())
    }

    #[cfg(not(windows))]
    #[test]
    fn save_command_writes_only_allowed_paths() {
        let (base, note) = dir_with_note("save_command_writes_only_allowed_paths");
        let app = app_with_fs_scope();
        let secret = base.join("secret.md");
        std::fs::write(&secret, OLD_NOTE).unwrap();
        let new = base.join("new.md");
        app.fs_scope().allow_file(&note).unwrap();

        for path in [&secret, &new] {
            let err = save_via_command(&app, path).expect_err("範圍外應拒絕");
            assert!(err.message.contains("forbidden path"), "拒絕的理由不對: {err:?}");
            assert!(!err.original_damaged);
        }
        assert!(save_via_command(&app, &base.join("x/../note.md")).is_err(), "含 .. 的路徑應拒絕");
        assert_eq!(read(&secret), OLD_NOTE, "範圍外的檔被改動");
        assert_eq!(read(&note), OLD_NOTE);
        assert_eq!(list_file_names(&base), ["note.md", "secret.md"], "拒絕之後仍寫了東西");

        save_via_command(&app, &note).expect("範圍內應存得了");
        assert_eq!(read(&note), NEW_NOTE);
        app.fs_scope().allow_file(&new).unwrap(); // 另存新檔：dialog 授權時檔還不存在
        save_via_command(&app, &new).expect("授權過的新檔應存得了");
        assert_eq!(read(&new), NEW_NOTE);

        app.fs_scope().forbid_file(&note).unwrap();
        assert!(save_via_command(&app, &note).is_err(), "明確禁止的路徑應拒絕");
        let _ = std::fs::remove_dir_all(&base);
    }

    // hop.md → middle.md → 範圍外還不存在的檔：scope 只追一層連結，看到的 middle.md 在範圍內就放行；
    // linkdir/new.md：檔還不存在時 scope 只比字面路徑，不會發現資料夾是連結。兩者都要靠解析後再驗一次。
    #[cfg(unix)]
    #[test]
    fn save_command_does_not_follow_symlinks_out_of_scope() {
        use std::os::unix::fs::symlink;
        let (base, secret) = dir_with_note("save_command_does_not_follow_symlinks_out_of_scope");
        let app = app_with_fs_scope();
        let outside = base.join("outside");
        let inside = base.join("inside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir(&inside).unwrap();
        app.fs_scope().allow_directory(&inside, true).unwrap();
        symlink(&secret, inside.join("existing.md")).unwrap();
        symlink(outside.join("a.md"), inside.join("dangling.md")).unwrap();
        symlink(outside.join("b.md"), inside.join("middle.md")).unwrap();
        symlink(inside.join("middle.md"), inside.join("hop.md")).unwrap();
        symlink(&outside, inside.join("linkdir")).unwrap();

        for name in ["existing.md", "dangling.md", "hop.md", "linkdir/new.md"] {
            assert!(save_via_command(&app, &inside.join(name)).is_err(), "{name} 應拒絕");
        }
        assert!(
            app.fs_scope().is_allowed(inside.join("hop.md"))
                && app.fs_scope().is_allowed(inside.join("linkdir/new.md")),
            "前提不成立：scope 自己就擋下了，這條測不到第二次檢查"
        );
        assert_eq!(read(&secret), OLD_NOTE, "範圍外的檔被改動");
        assert!(list_file_names(&outside).is_empty(), "寫到範圍外");

        let real = inside.join("real.md");
        std::fs::write(&real, OLD_NOTE).unwrap();
        let link = inside.join("link.md");
        symlink(&real, &link).unwrap();
        save_via_command(&app, &link).expect("連結與目標都在範圍內，應存得了");
        assert_eq!(read(&real), NEW_NOTE);
        assert!(link.is_symlink(), "連結被換成一般檔");

        // scope 看不懂相對連結（拿行程的工作目錄去解），writeTextFile 因此會拒絕。
        // 解析後的檔雖然在範圍內，也要一起拒絕：新 command 不能比 writeTextFile 寬。
        std::fs::write(&real, OLD_NOTE).unwrap();
        let relative = inside.join("relative.md");
        symlink("real.md", &relative).unwrap();
        assert!(!app.fs_scope().is_allowed(&relative), "前提不成立：scope 放行了相對連結");
        assert!(save_via_command(&app, &relative).is_err(), "writeTextFile 會拒絕的路徑被放行");
        assert_eq!(read(&real), OLD_NOTE);
        let _ = std::fs::remove_dir_all(&base);
    }

    // ACL 禁止讀屬性或讀權限的檔，查不到真實路徑，但寫得進去。scope 照樣要管得到它。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_command_handles_files_whose_attributes_are_unreadable() {
        let (base, note) = dir_with_note("save_command_handles_unreadable_attributes");
        let secret = base.join("secret.md");
        for rule in ["group:everyone deny readattr", "group:everyone deny readsecurity"] {
            let app = app_with_fs_scope();
            app.fs_scope().allow_file(&note).unwrap();
            for path in [&note, &secret] {
                std::fs::write(path, OLD_NOTE).unwrap();
                chmod(&["+a", rule], path);
            }

            let allowed = save_via_command(&app, &note);
            let forbidden = save_via_command(&app, &secret);

            for path in [&note, &secret] {
                chmod(&["-N"], path);
            }
            allowed.unwrap_or_else(|e| panic!("{rule}: 應存得了: {e:?}"));
            assert!(forbidden.is_err(), "{rule}: 範圍外的檔被放行");
            assert_eq!(read(&note), NEW_NOTE, "{rule}");
            assert_eq!(read(&secret), OLD_NOTE, "{rule}: 範圍外的檔被改動");
        }
        assert_eq!(list_file_names(&base), ["note.md", "secret.md"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 走真正的 IPC：參數名稱、錯誤的樣子要跟 src/file.ts 對得上，而且不能占住呼叫它的執行緒
    // （正式環境那是主執行緒，占住了整個視窗會卡住）。
    #[cfg(unix)]
    #[test]
    fn save_command_over_ipc_does_not_block_the_caller() {
        use std::sync::mpsc::channel;
        let (base, note) = dir_with_note("save_command_over_ipc_does_not_block_the_caller");
        let app = app_with_fs_scope();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default());
        let window = window.build().unwrap();
        // 在另一條執行緒送出，回傳兩個通知：呼叫端返回了、指令回應了。每一步都用 PIPE_LIMIT
        // 等，不用 join 或 get_ipc_response：它們沒有時限。
        let invoke = |path: &Path| {
            let request = tauri::webview::InvokeRequest {
                cmd: "save_markdown_file".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "tauri://localhost".parse().unwrap(),
                body: serde_json::json!({ "path": path, "contents": NEW_NOTE }).into(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            };
            let (returned, wait_returned) = channel();
            let (responded, wait_response) = channel();
            let window = window.clone();
            std::thread::spawn(move || {
                let webview: &tauri::Webview<_> = window.as_ref();
                let respond = move |_: _, _: _, response: _, _: _, _: _| {
                    let _ = responded.send(match response {
                        tauri::ipc::InvokeResponse::Ok(_) => Ok(()),
                        tauri::ipc::InvokeResponse::Err(e) => Err(e.0),
                    });
                };
                webview.clone().on_message(request, Box::new(respond));
                let _ = returned.send(());
            });
            (wait_returned, wait_response)
        };

        let (_, response) = invoke(&note);
        let response = response.recv_timeout(PIPE_LIMIT);
        let err = response.expect("第一步（未授權）：指令沒有回應").expect_err("未授權應拒絕");
        assert_eq!(err["originalDamaged"], false, "{err}");
        assert!(err["message"].as_str().unwrap().contains("forbidden path"), "{err}");

        // 沒有人讀的具名管道會讓寫入一直等，藉此看呼叫端有沒有跟著等。
        let pipe = make_pipe(&base);
        app.fs_scope().allow_file(&pipe).unwrap();
        let (returned, response) = invoke(&pipe);
        if let Err(e) = returned.recv_timeout(PIPE_LIMIT) {
            panic!("第二步：存檔占住了呼叫它的執行緒: {e}，指令回應: {:?}", response.try_recv());
        }
        if let Ok(early) = response.try_recv() {
            panic!("第二步：還沒有人讀，指令就結束了: {early:?}");
        }

        let content = read_pipe_until_saved(&pipe, &response);
        assert_eq!(content, NEW_NOTE, "第三步：內容不對");
        let _ = std::fs::remove_dir_all(&base);
    }
}
