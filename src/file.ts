// 檔案操作與文件狀態（SPEC「模組職責」「資料模型」「錯誤處理標準」）。
// 內容唯一真相來源是 CM6 EditorState，每個 tab 各自持有獨立的 EditorState（含 undo history）。
// 此處只維護 path/dirty。匯出 HTML 於 Task 7 加入。
import { invoke } from "@tauri-apps/api/core";
import { ask, message, open, save } from "@tauri-apps/plugin-dialog";
import { readTextFile, writeTextFile } from "@tauri-apps/plugin-fs";
import { getCurrentWindow } from "@tauri-apps/api/window";
import DOMPurify from "dompurify";
import hljsThemeCss from "highlight.js/styles/github.css?raw";
import type { EditorState } from "@codemirror/state";
import { getContent, getScrollDOM, getEditorState, restoreEditorState, createEditorState } from "./editor";
import { escapeHtml, render } from "./renderer";
import { addRecent, removeRecent } from "./recent";
import { invalidateMermaidTheme, KATEX_MAX_SIZE } from "./preview";
import { t } from "./i18n";
import { baseName, MD_EXT } from "./path-utils";

export interface Tab {
  id: string;
  path: string | null;
  dirty: boolean;
  content: string;
  scrollPos: number;
  editorState: EditorState | null;
}

const MD_FILTERS = [{ name: "Markdown", extensions: ["md", "markdown"] }];

// Initialize with a single blank tab
let tabs: Tab[] = [createTab()];
let activeTabId: string = tabs[0].id;
let suppressDirty = false;

function createTab(path: string | null = null, content: string = "", dirty: boolean = false): Tab {
  return {
    id: Math.random().toString(36).substring(2, 9),
    path,
    dirty,
    content,
    scrollPos: 0,
    editorState: null,
  };
}

export function getTabs(): Tab[] {
  return tabs;
}

export function getActiveTabId(): string {
  return activeTabId;
}

export function getActiveTab(): Tab {
  return tabs.find((t) => t.id === activeTabId) ?? tabs[0];
}

// dirty 變化與 tab 改變通知
let dirtyListener: ((dirty: boolean) => void) | null = null;
let tabsChangeListener: (() => void) | null = null;

export function onDirtyChange(cb: (dirty: boolean) => void): void {
  dirtyListener = cb;
}

export function onTabsChange(cb: () => void): void {
  tabsChangeListener = cb;
}

function notifyTabsChange(): void {
  tabsChangeListener?.();
}

export type LoadKind = "new" | "open" | "codex";
let loadListener: ((kind: LoadKind) => void) | null = null;

export function onLoad(cb: (kind: LoadKind) => void): void {
  loadListener = cb;
}

function fileName(): string {
  return fileNameForTab(getActiveTab());
}

function fileNameForTab(tab: Tab): string {
  if (tab.path === null) return t("ui.untitled");
  return baseName(tab.path);
}

async function updateTitle(): Promise<void> {
  const active = getActiveTab();
  dirtyListener?.(active.dirty);
  const name = fileName().replace(MD_EXT, "");
  document.title = name;
  await getCurrentWindow().setTitle(`${fileName()}${active.dirty ? " ●" : ""}`);
}

export function markDirty(): void {
  const active = getActiveTab();
  if (suppressDirty || active.dirty) return;
  active.dirty = true;
  void updateTitle();
  notifyTabsChange();
}

// 前景分頁的最新內容在編輯器裡，tab.content 只有切走時才更新
function currentContent(tab: Tab): string {
  return tab.id === activeTabId ? getContent() : tab.content;
}

function saveCurrentTabState(): void {
  const current = getActiveTab();
  current.editorState = getEditorState();
  current.content = getContent();
  current.scrollPos = getScrollDOM().scrollTop;
}

function restoreTabEditorState(state: EditorState): void {
  suppressDirty = true;
  try {
    restoreEditorState(state);
  } finally {
    suppressDirty = false;
  }
}

export async function selectTab(id: string): Promise<void> {
  if (id === activeTabId || !tabs.some((x) => x.id === id)) return;
  saveCurrentTabState();

  activeTabId = id;
  const target = getActiveTab();
  if (target) {
    restoreTabEditorState(target.editorState ?? createEditorState(target.content));
    requestAnimationFrame(() => {
      getScrollDOM().scrollTop = target.scrollPos;
    });
    await updateTitle();
  }
  notifyTabsChange();
}

// 環狀切換相鄰分頁（⌘⇧[ / ⌘⇧]）。單一分頁時 wrap 回自己，selectTab 的同 id 早退讓它成為 no-op。
export async function selectAdjacentTab(delta: 1 | -1): Promise<void> {
  const index = tabs.findIndex((t) => t.id === activeTabId);
  if (index === -1) return;
  const next = (index + delta + tabs.length) % tabs.length;
  await selectTab(tabs[next].id);
}

// Close a tab
export async function closeTab(id: string): Promise<boolean> {
  const index = tabs.findIndex((t) => t.id === id);
  if (index === -1) return false;

  const tabToClose = tabs[index];
  if (id === activeTabId) {
    tabToClose.content = getContent();
  }

  if ((await confirmLoseChangesForTab(tabToClose)) === "cancelled") return false;

  // 未存檔 dialog 期間陣列可能已被其他關閉動作挪動，不信 await 之前取的 index
  const removeAt = tabs.findIndex((t) => t.id === id);
  if (removeAt === -1) return false;
  tabs.splice(removeAt, 1);

  if (tabs.length === 0) {
    const newTab = createTab();
    tabs.push(newTab);
    activeTabId = newTab.id;
    restoreTabEditorState(createEditorState(""));
    await updateTitle();
    loadListener?.("new");
  } else if (id === activeTabId) {
    const nextActiveIndex = Math.min(removeAt, tabs.length - 1);
    const targetTab = tabs[nextActiveIndex];
    activeTabId = targetTab.id;
    restoreTabEditorState(targetTab.editorState ?? createEditorState(targetTab.content));
    requestAnimationFrame(() => {
      getScrollDOM().scrollTop = targetTab.scrollPos;
    });
    await updateTitle();
    loadListener?.("open");
  }

  notifyTabsChange();
  return true;
}

async function saveTab(tab: Tab): Promise<boolean> {
  // 問要不要儲存的期間，分頁可能已從別處放棄並關掉
  if (!tabs.includes(tab)) return false;
  if (tab.id === activeTabId) {
    tab.content = getContent();
  }
  if (tab.path === null) {
    const target = await save({
      filters: MD_FILTERS,
      defaultPath: `${t("ui.untitled")}.md`,
    });
    if (target === null) return false;
    const ok = await writeToPath(tab, target);
    if (ok) await addRecent(target);
    return ok;
  } else {
    return writeToPath(tab, tab.path);
  }
}

// 存檔失敗後，磁碟上的內容不一定還跟分頁一致（最壞是退回直接寫入時寫到一半），分頁不能再當成已存
function markWriteFailed(tab: Tab): void {
  tab.dirty = true;
  if (tab.id === activeTabId) {
    // 不等標題更新，它失敗或卡住都不能擋住後面的錯誤訊息
    updateTitle().catch((e) => console.warn("updateTitle failed in markWriteFailed:", e));
  }
  notifyTabsChange();
}

// save_markdown_file 的錯誤（src-tauri/src/lib.rs 的 SaveError）。
// command 還沒執行就失敗時（例如參數不合），Tauri 給的是字串，那時原檔一定沒動過。
interface SaveError {
  message: string;
  originalDamaged: boolean;
}

function isSaveError(e: unknown): e is SaveError {
  return typeof e === "object" && e !== null && "originalDamaged" in e;
}

async function writeMarkdown(path: string, content: string): Promise<void> {
  // 落單的 surrogate（例如被切成一半的 emoji）會讓 IPC 的 JSON 解析失敗，換成 U+FFFD，與 TextEncoder 一致
  await invoke("save_markdown_file", { path, contents: content.replace(/\p{Surrogate}/gu, "\uFFFD") });
}

async function writeToPath(tab: Tab, path: string): Promise<boolean> {
  // 選存檔位置的期間，分頁可能已被關掉
  if (!tabs.includes(tab)) return false;
  const collision = tabs.find((x) => x.id !== tab.id && x.path === path);
  if (collision) {
    await message(t("dialogs.pathCollisionMessage", { path: baseName(path) }), { title: t("dialogs.pathCollisionTitle"), kind: "error" });
    return false;
  }
  let damagedHint = "";
  try {
    const contentToSave = currentContent(tab);
    try {
      await writeMarkdown(path, contentToSave);
    } catch (e) {
      if (path === tab.path) markWriteFailed(tab);
      if (isSaveError(e) && e.originalDamaged) {
        damagedHint = `\n\n${t("dialogs.saveFailedDamagedHint")}`;
      }
      throw e;
    }
    try {
      await invoke("grant_scope", { path });
    } catch (e) {
      console.warn("grant_scope failed in writeToPath:", e);
    }
    tab.path = path;
    // 寫檔途中使用者仍能打字，寫進檔案的不一定是最新內容
    tab.dirty = currentContent(tab) !== contentToSave;
    if (tab.id === activeTabId) await updateTitle();
    notifyTabsChange();
    return true;
  } catch (e) {
    const reason = isSaveError(e) ? e.message : String(e);
    await message(t("dialogs.saveFailedMessage", { error: reason }) + damagedHint, { title: t("dialogs.saveFailedTitle"), kind: "error" });
    return false;
  }
}

type CloseDecision = "clean" | "discarded" | "cancelled";

async function confirmLoseChangesForTab(tab: Tab): Promise<CloseDecision> {
  if (!tab.dirty) return "clean";
  const wantSave = await ask(t("dialogs.unsavedChangesMessage", { file: fileNameForTab(tab) }), {
    title: t("dialogs.unsavedChangesTitle"),
    okLabel: t("dialogs.saveLabel"),
    cancelLabel: t("dialogs.dontSaveLabel"),
  });
  // 存檔途中又被改就停下這次關閉，再關一次時重新問
  if (wantSave) return (await saveTab(tab)) && !tab.dirty ? "clean" : "cancelled";
  const discard = await ask(t("dialogs.discardChangesMessage"), {
    title: t("dialogs.discardChangesTitle"),
    kind: "warning",
    okLabel: t("dialogs.discardLabel"),
    cancelLabel: t("dialogs.cancelLabel"),
  });
  return discard ? "discarded" : "cancelled";
}

export async function newFile(): Promise<void> {
  saveCurrentTabState();

  const newTab = createTab();
  tabs.push(newTab);
  activeTabId = newTab.id;

  restoreTabEditorState(createEditorState(""));
  await updateTitle();
  loadListener?.("new");
  notifyTabsChange();
}

export async function openFile(): Promise<void> {
  const selected = await open({ multiple: false, filters: MD_FILTERS });
  if (selected === null) return;
  await openFileInTab(selected);
}

export async function openRecent(path: string): Promise<void> {
  await openFileInTab(path);
}

export async function openFileInTab(path: string, kind: LoadKind = "open"): Promise<void> {
  const existingTab = tabs.find((t) => t.path === path);
  if (existingTab) {
    await selectTab(existingTab.id);
    return;
  }

  try {
    await invoke("grant_scope", { path });
  } catch (e) {
    console.warn("grant_scope failed in openFileInTab:", e);
  }

  try {
    const content = await readTextFile(path);
    const current = getActiveTab();
    const currentContent = getContent();

    if (current && current.path === null && !current.dirty && current.content === "" && currentContent === "") {
      current.path = path;
      current.content = content;
      current.dirty = false;
      current.editorState = null;
      restoreTabEditorState(createEditorState(content));
      await updateTitle();
      await addRecent(path);
      loadListener?.(kind);
    } else {
      saveCurrentTabState();
      const newTab = createTab(path, content, false);
      tabs.push(newTab);
      activeTabId = newTab.id;
      restoreTabEditorState(createEditorState(content));
      await updateTitle();
      await addRecent(path);
      loadListener?.(kind);
    }
    notifyTabsChange();
  } catch (e) {
    await message(t("dialogs.openFailedMessage", { error: String(e) }), { title: t("dialogs.openFailedTitle"), kind: "error" });
    await removeRecent(path);
  }
}

export async function saveFile(): Promise<boolean> {
  const active = getActiveTab();
  return saveTab(active);
}

export async function saveAs(): Promise<boolean> {
  const active = getActiveTab();
  const target = await save({
    filters: MD_FILTERS,
    defaultPath: active.path ?? `${t("ui.untitled")}.md`,
  });
  if (target === null) return false;
  const ok = await writeToPath(active, target);
  if (ok) {
    await addRecent(target);
    notifyTabsChange();
  }
  return ok;
}

// ----- 匯出 HTML（Task 7）-----
// SPEC 格式契約：單一獨立檔 = doctype + 內嵌 <style>（預覽同款 typography + hljs 主題）+
// 渲染後 body，無外部資源引用，離線可開。typography 與 src/style.css 的 #preview 規則
// 對應（selector 改為 body scope）。模板為字串常數，不另開檔案（PLAN 注記）。
const EXPORT_TYPOGRAPHY_CSS = `
body { max-width: 800px; margin: 0 auto; padding: 24px 32px;
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  font-size: 16px; line-height: 1.6; color: #1f2328; word-wrap: break-word; }
h1, h2, h3, h4, h5, h6 { margin-top: 24px; margin-bottom: 16px; font-weight: 600; line-height: 1.25; }
h1 { font-size: 2em; padding-bottom: 0.3em; border-bottom: 1px solid #d1d9e0; }
h2 { font-size: 1.5em; padding-bottom: 0.3em; border-bottom: 1px solid #d1d9e0; }
h3 { font-size: 1.25em; }
h4 { font-size: 1em; }
h5 { font-size: 0.875em; }
h6 { font-size: 0.85em; color: #59636e; }
p, blockquote, ul, ol, dl, table, pre { margin-top: 0; margin-bottom: 16px; }
a { color: #0969da; text-decoration: none; }
a:hover { text-decoration: underline; }
blockquote { padding: 0 1em; color: #59636e; border-left: 0.25em solid #d1d9e0; }
ul, ol { padding-left: 2em; }
li + li { margin-top: 0.25em; }
img { max-width: 100%; }
hr { height: 0.25em; margin: 24px 0; padding: 0; background: #d1d9e0; border: 0; }
code, pre { font-family: ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas, "Liberation Mono", monospace; }
code { padding: 0.2em 0.4em; font-size: 85%; background: rgba(175, 184, 193, 0.2); border-radius: 6px; }
pre { padding: 16px; overflow: auto; font-size: 85%; line-height: 1.45; background: #f6f8fa; border-radius: 6px; }
pre code { padding: 0; font-size: 100%; background: transparent; border-radius: 0; }
table { display: block; max-width: 100%; overflow: auto; border-collapse: collapse; border-spacing: 0; }
th, td { padding: 6px 13px; border: 1px solid #d1d9e0; }
th { font-weight: 600; }
tbody tr:nth-child(2n) { background: #f6f8fa; }
.task-list-item { list-style-type: none; }
.task-list-item-checkbox { margin: 0 0.2em 0.25em -1.4em; vertical-align: middle; }
.footnote-ref a { text-decoration: none; color: #0969da; vertical-align: super; font-size: 0.85em; }
.footnotes-sep { margin: 2em 0 1em; border: none; border-top: 1px solid #d1d9e0; }
.footnotes { font-size: 0.9em; color: #59636e; }
.footnote-backref { text-decoration: none; margin-left: 0.25em; }
`;

// 匯出用：把 data-math-* placeholder 替換為 MathML（瀏覽器原生渲染，不需 KaTeX CSS/字型）
async function renderMathForExport(html: string): Promise<string> {
  const container = document.createElement("div");
  container.innerHTML = html;
  const els = container.querySelectorAll("[data-math-inline],[data-math-block]");
  if (els.length === 0) return html;

  const katex = (await import("katex")).default;
  for (const el of els) {
    const displayMode = el.hasAttribute("data-math-block");
    el.innerHTML = DOMPurify.sanitize(
      katex.renderToString(el.textContent!, {
        displayMode,
        throwOnError: false,
        trust: false,
        maxSize: KATEX_MAX_SIZE,
        output: "mathml",
      }),
    );
    el.removeAttribute("data-math-inline");
    el.removeAttribute("data-math-block");
  }
  return container.innerHTML;
}

// 純函式，供測試直接驗證模板結構。bodyHtml 必須是 render() 的輸出（已過 DOMPurify）。
export function buildExportHtml(title: string, bodyHtml: string): string {
  return `<!doctype html>
<html lang="zh-Hant">
<head>
<meta charset="UTF-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<title>${escapeHtml(title)}</title>
<style>
${EXPORT_TYPOGRAPHY_CSS}
${hljsThemeCss}
</style>
</head>
<body>
${bodyHtml}
</body>
</html>
`;
}

export async function copyHtml(): Promise<void> {
  const html = await renderMathForExport(render(getContent(), getActiveTab().path, false));
  try {
    await navigator.clipboard.writeText(html);
  } catch (e) {
    await message(t("dialogs.copyFailedMessage", { error: String(e) }), { title: t("dialogs.copyFailedTitle"), kind: "error" });
  }
}

export async function exportHtml(): Promise<void> {
  const target = await save({
    filters: [{ name: "HTML", extensions: ["html"] }],
    defaultPath: fileName().replace(MD_EXT, "") + ".html",
  });
  if (target === null) return;
  // 經 render() 輸出 = 已過 DOMPurify，sanitize 不可被匯出繞過（SPEC 安全規格）
  const bodyHtml = await renderMathForExport(render(getContent(), getActiveTab().path, false));
  const html = buildExportHtml(fileName(), bodyHtml);
  try {
    await writeTextFile(target, html);
  } catch (e) {
    // 匯出是副本輸出，不碰 DocState；失敗同寫檔標準：阻斷 dialog 顯示原因
    await message(t("dialogs.exportFailedMessage", { error: String(e) }), { title: t("dialogs.exportFailedTitle"), kind: "error" });
  }
}

async function renderMermaidForExport(container: HTMLElement): Promise<void> {
  const nodes = container.querySelectorAll<HTMLElement>("pre.mermaid");
  if (nodes.length === 0) return;

  const mermaid = (await import("mermaid")).default;
  mermaid.initialize({ startOnLoad: false, securityLevel: "strict", theme: "default" });
  try {
    await mermaid.run({ nodes });
  } catch (err) {
    console.warn("[mermaid export]", err);
  }
  invalidateMermaidTheme();

  for (const el of container.querySelectorAll<HTMLElement>("pre.mermaid")) {
    const clean = el.cloneNode(true) as HTMLElement;
    el.replaceChildren(...clean.childNodes);
  }
}

let printing = false;

export async function exportPdf(): Promise<void> {
  if (printing) return;
  printing = true;
  try {
    document.getElementById("print-container")?.remove();
    const bodyHtml = await renderMathForExport(render(getContent(), getActiveTab().path, true));
    const container = document.createElement("div");
    container.id = "print-container";
    container.innerHTML =
      `<style>@media print {\n${EXPORT_TYPOGRAPHY_CSS}\n${hljsThemeCss}\n}</style>${bodyHtml}`;
    document.body.appendChild(container);
    await renderMermaidForExport(container);
    await invoke("plugin:webview|print");
  } catch (e) {
    document.getElementById("print-container")?.remove();
    await message(t("dialogs.exportPdfFailedMessage", { error: String(e) }), { title: t("dialogs.exportFailedTitle"), kind: "error" });
  } finally {
    printing = false;
  }
}

let opening = false;

export async function openExternal(path: string, kind: LoadKind = "open"): Promise<void> {
  if (opening) return;
  opening = true;
  try {
    const resolved = await invoke<string>("grant_scope", { path });
    await openFileInTab(resolved, kind);
  } catch (e) {
    await message(t("dialogs.openFailedMessage", { error: String(e) }), {
      title: t("dialogs.openFailedTitle"),
      kind: "error",
    });
  } finally {
    opening = false;
  }
}

// 逐一處理未存的分頁，回傳視窗能不能關
async function confirmCloseWindow(dirtyTabs: Tab[]): Promise<boolean> {
  const discarded = new Map<Tab, string>();
  for (const tab of dirtyTabs) {
    await selectTab(tab.id);
    if (!tabs.includes(tab)) continue; // 問前面的分頁時已被關掉
    const decision = await confirmLoseChangesForTab(tab);
    if (decision === "cancelled") return false;
    if (decision === "discarded") discarded.set(tab, currentContent(tab));
  }
  // 詢問期間任何分頁都可能又被改；只有放棄後內容沒再變的可以不存
  return tabs.every((tab) => !tab.dirty || discarded.get(tab) === currentContent(tab));
}

const RESTORE_LIMIT_MS = 1000;
const RESTORE_POLL_MS = 50;
const RESTORE_SETTLE_MS = 500;

const delay = (ms: number) => new Promise<void>((resolve) => { setTimeout(resolve, ms); });

// 詢問是掛在主視窗上的 sheet，視窗縮在 Dock 裡時按鈕點了沒作用，所以先叫回來。
// 只是為了讓詢問能按：失敗或等太久都照樣返回，由呼叫端繼續問。
async function restoreMinimizedWindow(): Promise<void> {
  const win = getCurrentWindow();
  let expired = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const limit = new Promise<void>((resolve) => {
    timer = setTimeout(() => {
      expired = true;
      resolve();
    }, RESTORE_LIMIT_MS);
  });
  const restore = async () => {
    // 過了上限才回答就別再動視窗，那時詢問已經開著
    if (!(await win.isMinimized()) || expired) return;
    await win.unminimize();
    while (!expired && (await win.isMinimized())) await delay(RESTORE_POLL_MS);
    // tao 沒有轉送「還原完成」的通知，isMinimized 可能在動畫途中就變 false，多等一下
    await delay(RESTORE_SETTLE_MS);
  };
  try {
    await Promise.race([restore(), limit]);
  } catch (e) {
    console.warn("restoring the minimized window failed:", e);
  } finally {
    clearTimeout(timer);
  }
}

let closingWindow = false;

// 關閉鈕與選單的「結束」共用。沒呼叫 preventDefault 就返回 = 不必問，由呼叫端直接關
async function handleCloseRequest(event: { preventDefault: () => void }): Promise<void> {
  if (closingWindow) {
    event.preventDefault();
    return;
  }
  const active = getActiveTab();
  if (active) {
    active.content = getContent();
    active.editorState = getEditorState();
  }
  if (!tabs.some((t) => t.dirty)) return;
  event.preventDefault();
  closingWindow = true;
  try {
    await restoreMinimizedWindow();
    // 等待期間分頁可能又被改、存檔或關掉，等完才列要問哪些
    if (await confirmCloseWindow(tabs.filter((t) => t.dirty))) await getCurrentWindow().destroy();
  } finally {
    closingWindow = false;
  }
}

// 只有一個視窗，destroy 之後 app 就會退出
export async function requestQuit(): Promise<void> {
  let prevented = false;
  await handleCloseRequest({ preventDefault: () => { prevented = true; } });
  if (!prevented) await getCurrentWindow().destroy();
}

export async function initFileModule(): Promise<void> {
  await getCurrentWindow().onCloseRequested(handleCloseRequest);
  await updateTitle();
}
