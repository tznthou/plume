import { invoke } from "@tauri-apps/api/core";
import { load, type Store } from "@tauri-apps/plugin-store";

export interface CustomTheme {
  id: string;
  name: string;
  cssContent: string;
  filePath: string;
}

export type ThemeChoice = string;

const STORE_FILE = "settings.json";
const KEY = "theme";
const DEFAULT_CHOICE: ThemeChoice = "vol-de-nuit";

let storePromise: Promise<Store> | null = null;
let choice: ThemeChoice = DEFAULT_CHOICE;
let customThemes: CustomTheme[] = [];
let changeCallback: (() => void) | null = null;
let mq: MediaQueryList | null = null;

function getStore(): Promise<Store> {
  storePromise ??= load(STORE_FILE, { defaults: { [KEY]: DEFAULT_CHOICE }, autoSave: false });
  return storePromise;
}

function systemIsDark(): boolean {
  return mq?.matches ?? false;
}

export function getCustomThemes(): CustomTheme[] {
  return customThemes;
}

// 順序就是選單與設定面板下拉的顯示順序。
// labelKey 寫完整字串不用組的，搜翻譯鍵才找得到這裡
export const BUILTIN_THEMES: readonly { id: ThemeChoice; labelKey: string }[] = [
  { id: "vol-de-nuit", labelKey: "menu.themeVolDeNuit" },
  { id: "inkstone", labelKey: "menu.themeInkstone" },
  { id: "office-97", labelKey: "menu.themeOffice97" },
  { id: "auto", labelKey: "menu.themeAuto" },
];

export function isBuiltinTheme(name: string): boolean {
  return BUILTIN_THEMES.some((theme) => theme.id === name);
}

export type TemplateSource = "vol-de-nuit" | "inkstone";

// resolvedTheme 要傳 currentTheme() 的值（解析後的主題，「自動」已落到 vol-de-nuit／inkstone）。
// 只有這兩個內建主題能當範本來源；office-97、auto、自訂 id、空字串都回 null。
export function templateSourceFor(resolvedTheme: string): TemplateSource | null {
  if (resolvedTheme === "vol-de-nuit" || resolvedTheme === "inkstone") return resolvedTheme;
  return null;
}

// 回傳 after 有、before 沒有的 id，順序照 after，同一個 id 只列一次。
// 呼叫端（匯入流程）依數量分流：
// - 零個：檔案已複製進主題資料夾卻沒被載入（load_custom_themes 跳過非 UTF-8 的檔案，
//   副檔名也只認小寫 css）。
// - 兩個以上：呼叫端拍 before 前已先跟磁碟同步，剩下的情境只有檔案對話框開著的時候，
//   有人丟檔進主題資料夾，分不出哪個是剛匯入的。預設範本在啟動時就重種了，
//   before 本來就含它們，不是這個情境。
export function addedThemeIds(before: readonly CustomTheme[], after: readonly CustomTheme[]): string[] {
  const known = new Set(before.map((t) => t.id));
  const added: string[] = [];
  for (const t of after) {
    if (!known.has(t.id) && !added.includes(t.id)) added.push(t.id);
  }
  return added;
}

export function injectCustomThemeStyles(themes: CustomTheme[]): void {
  if (typeof document === "undefined") return;
  let styleEl = document.getElementById("plume-custom-themes") as HTMLStyleElement | null;
  if (!styleEl) {
    styleEl = document.createElement("style");
    styleEl.id = "plume-custom-themes";
    document.head.appendChild(styleEl);
  }
  styleEl.textContent = themes.map((t) => t.cssContent).join("\n\n");
}

function resolve(c: ThemeChoice): string {
  if (c === "auto") return systemIsDark() ? "vol-de-nuit" : "inkstone";
  return c;
}

function applyToDOM(): void {
  if (typeof document === "undefined") return;
  const resolved = resolve(choice);
  document.documentElement.dataset.themeChoice = choice;
  document.documentElement.dataset.theme = resolved;
}

export function currentTheme(): string {
  if (typeof document === "undefined") return "vol-de-nuit";
  return document.documentElement.dataset.theme || "vol-de-nuit";
}

export function currentChoice(): ThemeChoice {
  return choice;
}

export function onThemeChange(cb: () => void): void {
  changeCallback = cb;
}

export async function loadCustomThemesFromBackend(): Promise<CustomTheme[]> {
  try {
    const themes = await invoke<CustomTheme[]>("load_custom_themes");
    if (Array.isArray(themes)) {
      customThemes = themes;
      injectCustomThemeStyles(customThemes);
      return customThemes;
    }
  } catch {
    // Fallback for non-tauri or test environments
  }
  return customThemes;
}

export async function openThemesFolder(): Promise<void> {
  try {
    await invoke("open_themes_dir");
  } catch (e) {
    console.error("Failed to open themes directory:", e);
  }
}

export async function importThemeFile(): Promise<CustomTheme[] | null> {
  try {
    const updated = await invoke<CustomTheme[] | null>("import_theme_file");
    if (updated) {
      customThemes = updated;
      injectCustomThemeStyles(customThemes);
      changeCallback?.();
      return customThemes;
    }
    return null;
  } catch (e) {
    console.error("Failed to import theme file:", e);
    throw e;
  }
}

export async function copyBuiltinThemeTemplate(themeId: string): Promise<CustomTheme[]> {
  try {
    const updated = await invoke<CustomTheme[]>("copy_builtin_theme_template", { themeId });
    customThemes = updated;
    injectCustomThemeStyles(customThemes);
    changeCallback?.();
    return customThemes;
  } catch (e) {
    console.error("Failed to copy built-in theme template:", e);
    throw e;
  }
}

export async function initTheme(): Promise<void> {
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    mq = window.matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", () => {
      if (choice === "auto") {
        applyToDOM();
        changeCallback?.();
      }
    });
  }

  await loadCustomThemesFromBackend();

  try {
    const saved = await (await getStore()).get(KEY);
    if (typeof saved === "string" && saved) {
      const isBuiltin = isBuiltinTheme(saved);
      const isCustom = customThemes.some((t) => t.id === saved);
      if (isBuiltin || isCustom) {
        choice = saved;
      } else {
        choice = DEFAULT_CHOICE;
      }
    }
  } catch {
    choice = DEFAULT_CHOICE;
  }

  applyToDOM();
}

export async function setTheme(next: ThemeChoice): Promise<void> {
  choice = next;
  applyToDOM();
  try {
    const store = await getStore();
    await store.set(KEY, next);
    await store.save();
  } catch {}
}

