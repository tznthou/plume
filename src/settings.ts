import { getVersion } from "@tauri-apps/api/app";
import { openUrl } from "@tauri-apps/plugin-opener";
import { t } from "./i18n";
import { trapFocus } from "./dialog-focus";

const GITHUB_LATEST_RELEASE_API = "https://api.github.com/repos/tznthou/plume/releases/latest";
const GITHUB_LATEST_RELEASE_URL = "https://github.com/tznthou/plume/releases/latest";
const UPDATE_CHECK_TIMEOUT_MS = 10_000;
// transitionend 可能不觸發，等動畫時間再加這段緩衝就強制收尾
const HIDE_FALLBACK_BUFFER_MS = 100;

let overlay: HTMLElement | null = null;
let hideAbort: AbortController | null = null;
let releaseFocus: (() => void) | null = null;

export interface ReleaseAsset {
  name: string;
  browser_download_url: string;
}

export async function getAppVersion(): Promise<string> {
  try {
    const ver = await getVersion();
    if (ver) return ver.startsWith("v") ? ver : `v${ver}`;
  } catch {
    // Fallback for non-Tauri or dev test environment
  }
  const fallback = typeof __APP_VERSION__ !== "undefined" ? __APP_VERSION__ : "0.0.0";
  return fallback.startsWith("v") ? fallback : `v${fallback}`;
}

export function compareVersions(v1: string, v2: string): number {
  const parse = (v: string) =>
    v
      .replace(/^v/i, "")
      .split("-")[0]
      .split(".")
      .map((n) => parseInt(n, 10) || 0);

  const parts1 = parse(v1);
  const parts2 = parse(v2);

  const maxLen = Math.max(parts1.length, parts2.length);
  for (let i = 0; i < maxLen; i++) {
    const p1 = parts1[i] ?? 0;
    const p2 = parts2[i] ?? 0;
    if (p2 > p1) return 1;
    if (p2 < p1) return -1;
  }
  return 0;
}

export function getDirectDownloadUrl(
  assets: ReleaseAsset[] = [],
  fallbackUrl: string = GITHUB_LATEST_RELEASE_URL,
  customUA?: string,
  customPlatform?: string
): string {
  if (!assets || assets.length === 0) return fallbackUrl;

  const ua = (customUA ?? (typeof navigator !== "undefined" && navigator.userAgent ? navigator.userAgent : "")).toLowerCase();
  const platform = (customPlatform ?? (typeof navigator !== "undefined" && navigator.platform ? navigator.platform : "")).toLowerCase();
  const buildArch = typeof __APP_ARCH__ !== "undefined" ? __APP_ARCH__.toLowerCase() : "";

  const isMac = platform.includes("mac") || ua.includes("mac");
  const isWin = platform.includes("win") || ua.includes("win");

  if (isMac) {
    const isArm = buildArch.includes("aarch64") || buildArch.includes("arm64") || buildArch.includes("arm");
    if (isArm) {
      const armMatch = assets.find(
        (a) => /\.dmg$/i.test(a.name) && (a.name.includes("aarch64") || a.name.includes("arm64"))
      );
      if (armMatch) return armMatch.browser_download_url;
    }
    const x64Match = assets.find(
      (a) => /\.dmg$/i.test(a.name) && (a.name.includes("x86_64") || a.name.includes("x64"))
    );
    if (x64Match) return x64Match.browser_download_url;
    const macMatch = assets.find((a) => /\.dmg$/i.test(a.name) || /\.pkg$/i.test(a.name));
    if (macMatch) return macMatch.browser_download_url;
  }

  if (isWin) {
    const winMatch = assets.find((a) => /\.exe$/i.test(a.name) || /\.msi$/i.test(a.name));
    if (winMatch) return winMatch.browser_download_url;
  }

  const fallbackAsset = assets.find((a) => /\.(dmg|exe|msi|pkg|appimage|deb)$/i.test(a.name));
  return fallbackAsset ? fallbackAsset.browser_download_url : fallbackUrl;
}

export async function checkForUpdates(): Promise<{
  hasUpdate: boolean;
  currentVersion: string;
  latestVersion?: string;
  downloadUrl?: string;
  error?: string;
}> {
  const currentVersion = await getAppVersion();
  try {
    const ac = new AbortController();
    const timeoutId = setTimeout(() => ac.abort(), UPDATE_CHECK_TIMEOUT_MS);
    const res = await fetch(GITHUB_LATEST_RELEASE_API, {
      headers: { Accept: "application/vnd.github.v3+json" },
      signal: ac.signal,
    });
    if (!res.ok) {
      throw new Error(`HTTP ${res.status}`);
    }
    const data = (await res.json()) as { tag_name?: string; html_url?: string; assets?: ReleaseAsset[] };
    clearTimeout(timeoutId);
    if (!data.tag_name) {
      throw new Error("No tag_name returned");
    }
    const latestVersion = data.tag_name.startsWith("v") ? data.tag_name : `v${data.tag_name}`;
    const cmp = compareVersions(currentVersion, latestVersion);
    const downloadUrl = getDirectDownloadUrl(data.assets ?? [], data.html_url ?? GITHUB_LATEST_RELEASE_URL);
    return {
      hasUpdate: cmp > 0,
      currentVersion,
      latestVersion,
      downloadUrl,
    };
  } catch (err) {
    return {
      hasUpdate: false,
      currentVersion,
      error: String(err),
    };
  }
}

type UpdateStatus =
  | { kind: "checking" }
  | { kind: "failed" }
  | { kind: "upToDate" }
  | { kind: "hasUpdate"; version: string; url: string };

// 只記狀態不記字串：切換語言時才能用新語言重畫，不會卡在檢查當下的語言
let lastUpdateStatus: UpdateStatus | null = null;

function renderUpdateStatus(statusEl: HTMLElement, status: UpdateStatus): void {
  statusEl.hidden = false;

  if (status.kind === "hasUpdate") {
    statusEl.className = "settings-update-status has-update";

    const msgSpan = document.createElement("span");
    msgSpan.textContent = t("ui.newVersionAvailable", { version: status.version });

    const downloadBtn = document.createElement("button");
    downloadBtn.type = "button";
    downloadBtn.id = "btn-download-update";
    downloadBtn.className = "btn-update-download";
    downloadBtn.textContent = t("ui.downloadUpdate");
    const targetUrl = status.url;
    downloadBtn.addEventListener("click", () => {
      openUrl(targetUrl).catch((e) => {
        window.open(targetUrl, "_blank");
        console.error(e);
      });
    });
    // 整批替換：重畫幾次都只留一顆下載鈕，舊按鈕連同 listener 一起丟掉
    statusEl.replaceChildren(msgSpan, downloadBtn);
    return;
  }

  statusEl.className = "settings-update-status";
  const key =
    status.kind === "checking"
      ? "ui.checkingUpdate"
      : status.kind === "failed"
        ? "ui.checkUpdateFailed"
        : "ui.upToDate";
  statusEl.textContent = t(key);
}

export async function runUpdateCheckUI(): Promise<void> {
  const statusEl = document.querySelector<HTMLElement>("#update-status");
  const checkBtn = document.querySelector<HTMLButtonElement>("#btn-check-update");
  if (!statusEl) return;

  lastUpdateStatus = { kind: "checking" };
  renderUpdateStatus(statusEl, lastUpdateStatus);
  if (checkBtn) checkBtn.disabled = true;

  const res = await checkForUpdates();

  if (checkBtn) checkBtn.disabled = false;

  if (res.error) {
    lastUpdateStatus = { kind: "failed" };
  } else if (res.hasUpdate && res.latestVersion) {
    lastUpdateStatus = {
      kind: "hasUpdate",
      version: res.latestVersion,
      url: res.downloadUrl || GITHUB_LATEST_RELEASE_URL,
    };
  } else {
    lastUpdateStatus = { kind: "upToDate" };
  }
  // 結果在 fetch 回來時才翻譯，檢查途中切過語言也會用切換後的語言畫
  renderUpdateStatus(statusEl, lastUpdateStatus);
}

// i18n 的 onLanguageChange 只收一個 callback（main.ts 已佔用），所以由 main.ts 呼叫這裡，
// settings 不自己註冊，免得蓋掉 main.ts 的選單重建
export function refreshUpdateStatusText(): void {
  if (!lastUpdateStatus) return;
  const statusEl = document.querySelector<HTMLElement>("#update-status");
  if (!statusEl) return;
  renderUpdateStatus(statusEl, lastUpdateStatus);
}

export function setCopyThemeTemplateEnabled(enabled: boolean): void {
  const btn = document.querySelector<HTMLButtonElement>("#btn-copy-theme-template");
  if (btn) btn.disabled = !enabled;
}

export function initSettings(options?: {
  onOpenThemesFolder?: () => void;
  onImportTheme?: () => void;
  onCopyThemeTemplate?: () => void;
}): void {
  overlay = document.querySelector<HTMLElement>("#settings-overlay");
  const btnSettings = document.querySelector<HTMLButtonElement>("#btn-settings");
  const btnClose = document.querySelector<HTMLButtonElement>("#btn-close-settings");
  const versionEl = document.querySelector<HTMLElement>("#app-version");
  const btnCheckUpdate = document.querySelector<HTMLButtonElement>("#btn-check-update");
  const btnOpenThemes = document.querySelector<HTMLButtonElement>("#btn-open-themes");
  const btnImportTheme = document.querySelector<HTMLButtonElement>("#btn-import-theme");
  const btnCopyThemeTemplate = document.querySelector<HTMLButtonElement>("#btn-copy-theme-template");

  if (versionEl) {
    void getAppVersion().then((ver) => {
      versionEl.textContent = ver;
    });
  }

  btnSettings?.addEventListener("click", () => {
    showSettings();
  });

  btnClose?.addEventListener("click", hideSettings);

  btnCheckUpdate?.addEventListener("click", () => {
    void runUpdateCheckUI();
  });

  btnOpenThemes?.addEventListener("click", () => {
    options?.onOpenThemesFolder?.();
  });

  btnImportTheme?.addEventListener("click", () => {
    options?.onImportTheme?.();
  });

  btnCopyThemeTemplate?.addEventListener("click", () => {
    options?.onCopyThemeTemplate?.();
  });

  overlay?.addEventListener("click", (e) => {
    if (e.target === overlay) hideSettings();
  });
}

export function showSettings(): void {
  if (!overlay) return;
  hideAbort?.abort();
  hideAbort = null;
  overlay.hidden = false;
  // 卡片掛著 aria-modal="true"，得真的把焦點關進來才不算對輔助技術謊報。
  // 檢查 releaseFocus 是因為關閉動畫途中可以再次開啟（hideAbort 那條路）：
  // 重複 trap 會讓前一個 keydown handler 拆不掉，開啟前的焦點也跟著丟掉
  const card = overlay.querySelector<HTMLElement>(".settings-card");
  if (card && !releaseFocus) releaseFocus = trapFocus(card);
  requestAnimationFrame(() => overlay!.classList.add("visible"));
}

export function hideSettings(): boolean {
  if (!overlay || overlay.hidden) return false;
  releaseFocus?.();
  releaseFocus = null;
  hideAbort?.abort();
  const ac = new AbortController();
  hideAbort = ac;
  overlay.classList.remove("visible");
  const done = () => {
    ac.abort();
    if (overlay) overlay.hidden = true;
    hideAbort = null;
  };
  const style = getComputedStyle(overlay);
  const dur = parseFloat(style.transitionDuration || "0");
  if (dur <= 0) {
    done();
  } else {
    overlay.addEventListener("transitionend", done, { once: true, signal: ac.signal });
    setTimeout(() => { if (hideAbort === ac) done(); }, dur * 1000 + HIDE_FALLBACK_BUFFER_MS);
  }
  return true;
}
