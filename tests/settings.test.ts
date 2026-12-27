import { beforeEach, describe, expect, it, vi } from "vitest";

const tauriMocks = vi.hoisted(() => ({
  getVersion: vi.fn(() => Promise.reject(new Error("Not in Tauri"))),
  openUrl: vi.fn(() => Promise.resolve()),
}));

vi.mock("@tauri-apps/api/app", () => ({
  getVersion: () => tauriMocks.getVersion(),
}));

vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: (url: string) => tauriMocks.openUrl(url),
}));

// 「update status re-translation」要真的切語言：i18n 的 setLanguage 會把選擇存進
// plugin-store，這裡換成記憶體假 store，不碰 Tauri IPC。
// 其他測試走不到 getStore()（只有 setLanguage／initI18n 會呼叫），t() 只讀記憶體裡的語言包，不受這個 mock 影響。
const storeMocks = vi.hoisted(() => ({
  fakeStore: {
    get: vi.fn(),
    set: vi.fn(() => Promise.resolve()),
    save: vi.fn(() => Promise.resolve()),
  },
}));

vi.mock("@tauri-apps/plugin-store", () => ({
  load: vi.fn(() => Promise.resolve(storeMocks.fakeStore)),
}));

async function loadSettingsModule() {
  vi.resetModules();
  return await import("../src/settings");
}

beforeEach(() => {
  vi.clearAllMocks();
  tauriMocks.getVersion.mockImplementation(() => Promise.reject(new Error("Not in Tauri")));
  document.body.innerHTML = `
    <header id="toolbar">
      <button id="btn-settings">Gear</button>
    </header>
    <div id="settings-overlay" class="settings-overlay" hidden>
      <div class="settings-card">
        <button id="btn-close-settings">✕</button>
        <select id="theme-list">
          <option value="vol-de-nuit">暗夜飛行</option>
          <option value="inkstone">硯台</option>
          <option value="auto">自動</option>
        </select>
        <button id="btn-import-theme">匯入主題檔…</button>
        <button id="btn-copy-theme-template">複製目前主題為範本</button>
        <select id="lang-list"></select>
        <span id="app-version"></span>
        <button id="btn-check-update">檢查更新</button>
        <div id="update-status" hidden></div>
      </div>
    </div>
  `;
});

describe("settings module", () => {
  it("test_getAppVersion_fallback_formatsVersionWithV", async () => {
    const settings = await loadSettingsModule();
    const ver = await settings.getAppVersion();
    expect(ver).toMatch(/^v\d+\.\d+\.\d+/);
  });

  it("test_getAppVersion_tauriVersion_returnsTauriVersion", async () => {
    tauriMocks.getVersion.mockResolvedValue("1.5.0");
    const settings = await loadSettingsModule();
    const ver = await settings.getAppVersion();
    expect(ver).toBe("v1.5.0");
  });

  it("test_compareVersions_comparesSemverCorrectly", async () => {
    const settings = await loadSettingsModule();
    expect(settings.compareVersions("v0.11.0", "v0.12.0")).toBe(1);
    expect(settings.compareVersions("v0.11.0", "v0.11.0")).toBe(0);
    expect(settings.compareVersions("v1.0.0", "v0.11.0")).toBe(-1);
  });

  it("test_getDirectDownloadUrl_findsPlatformMatchingAsset", async () => {
    const settings = await loadSettingsModule();
    const assets = [
      { name: "Plume_0.12.0_x64-setup.exe", browser_download_url: "https://github.com/win/Plume_0.12.0_x64-setup.exe" },
      { name: "Plume_0.12.0_aarch64.dmg", browser_download_url: "https://github.com/mac/Plume_0.12.0_aarch64.dmg" },
    ];

    const macUrl = settings.getDirectDownloadUrl(assets, "https://fallback.url", "Macintosh", "MacIntel");
    expect(macUrl).toContain("dmg");

    const winUrl = settings.getDirectDownloadUrl(assets, "https://fallback.url", "Windows", "Win32");
    expect(winUrl).toContain("exe");
  });

  it("test_checkForUpdates_newVersionAvailable_triggersDirectAssetDownload", async () => {
    tauriMocks.getVersion.mockResolvedValue("0.11.0");
    vi.stubGlobal("fetch", vi.fn(() =>
      Promise.resolve({
        ok: true,
        json: () => Promise.resolve({
          tag_name: "v0.12.0",
          assets: [
            { name: "Plume_0.12.0_aarch64.dmg", browser_download_url: "https://github.com/tznthou/plume/releases/download/v0.12.0/Plume_0.12.0_aarch64.dmg" }
          ]
        }),
      } as Response)
    ));

    const settings = await loadSettingsModule();
    settings.initSettings();

    await settings.runUpdateCheckUI();

    const statusEl = document.querySelector("#update-status");
    expect(statusEl?.classList.contains("has-update")).toBe(true);
    expect(statusEl?.textContent).toContain("v0.12.0");

    const downloadBtn = statusEl?.querySelector<HTMLButtonElement>("#btn-download-update");
    expect(downloadBtn).not.toBeNull();
    expect(downloadBtn?.textContent).toBe("下載更新");

    downloadBtn?.click();
    expect(tauriMocks.openUrl).toHaveBeenCalledWith("https://github.com/tznthou/plume/releases/download/v0.12.0/Plume_0.12.0_aarch64.dmg");
  });

  it("test_checkForUpdates_upToDate_showsUpToDate", async () => {
    tauriMocks.getVersion.mockResolvedValue("0.12.0");
    vi.stubGlobal("fetch", vi.fn(() =>
      Promise.resolve({
        ok: true,
        json: () => Promise.resolve({ tag_name: "v0.12.0" }),
      } as Response)
    ));

    const settings = await loadSettingsModule();
    settings.initSettings();

    await settings.runUpdateCheckUI();

    const statusEl = document.querySelector("#update-status");
    expect(statusEl?.classList.contains("has-update")).toBe(false);
  });

  it("test_initSettings_populatesVersionAndTogglesOverlay", async () => {
    tauriMocks.getVersion.mockResolvedValue("0.11.0");
    const settings = await loadSettingsModule();
    settings.initSettings();

    const versionEl = document.querySelector("#app-version");
    await vi.waitFor(() => {
      expect(versionEl?.textContent).toBe("v0.11.0");
    });

    const overlay = document.querySelector<HTMLElement>("#settings-overlay")!;
    expect(overlay.hidden).toBe(true);

    document.querySelector<HTMLElement>("#btn-settings")!.click();
    expect(overlay.hidden).toBe(false);

    const closed = settings.hideSettings();
    expect(closed).toBe(true);
  });

  it("test_settingsOverlay_backdropClick_closes", async () => {
    const settings = await loadSettingsModule();
    settings.initSettings();
    settings.showSettings();
    const overlay = document.querySelector<HTMLElement>("#settings-overlay")!;

    overlay.click();

    expect(overlay.hidden).toBe(true);
  });

  it("test_settingsOverlay_clickInsideCard_staysOpen", async () => {
    const settings = await loadSettingsModule();
    settings.initSettings();
    settings.showSettings();
    const overlay = document.querySelector<HTMLElement>("#settings-overlay")!;

    overlay.querySelector<HTMLElement>(".settings-card")!.click();
    overlay.querySelector<HTMLElement>("#app-version")!.click();

    expect(overlay.hidden).toBe(false);
    settings.hideSettings(); // 焦點鎖掛在 document 上，不收會漏到下一個測試
  });

  it("test_showSettings_tabAtLastControl_wrapsToFirst", async () => {
    const settings = await loadSettingsModule();
    settings.initSettings();
    const first = document.querySelector<HTMLElement>("#btn-close-settings")!;
    const last = document.querySelector<HTMLElement>("#btn-check-update")!;
    // jsdom 不做 layout，offsetParent 恆為 null，焦點鎖會把元素當成看不見
    for (const el of [first, last]) {
      Object.defineProperty(el, "offsetParent", { get: () => document.body, configurable: true });
    }

    settings.showSettings();
    expect(document.activeElement).toBe(first);

    last.focus();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
    expect(document.activeElement).toBe(first);
    settings.hideSettings();
  });

  it("test_initSettings_themeButtons_eachFiresOnlyItsOwnCallback", async () => {
    const settings = await loadSettingsModule();
    const onImportTheme = vi.fn();
    const onCopyThemeTemplate = vi.fn();
    settings.initSettings({ onImportTheme, onCopyThemeTemplate });

    document.querySelector<HTMLButtonElement>("#btn-import-theme")!.click();
    expect(onImportTheme).toHaveBeenCalledTimes(1);
    expect(onCopyThemeTemplate).not.toHaveBeenCalled();

    document.querySelector<HTMLButtonElement>("#btn-copy-theme-template")!.click();
    expect(onCopyThemeTemplate).toHaveBeenCalledTimes(1);
    expect(onImportTheme).toHaveBeenCalledTimes(1); // 沒被另一顆按鈕連帶觸發
  });

  it("test_setCopyThemeTemplateEnabled_toggle_setsDisabled", async () => {
    const settings = await loadSettingsModule();
    const btn = document.querySelector<HTMLButtonElement>("#btn-copy-theme-template")!;

    settings.setCopyThemeTemplateEnabled(false);
    expect(btn.disabled).toBe(true);

    settings.setCopyThemeTemplateEnabled(true);
    expect(btn.disabled).toBe(false);
  });

  it("test_setCopyThemeTemplateEnabled_buttonMissing_doesNotThrow", async () => {
    const settings = await loadSettingsModule();
    document.querySelector("#btn-copy-theme-template")!.remove();

    expect(() => settings.setCopyThemeTemplateEnabled(false)).not.toThrow();
  });
});

// 更新狀態文字是檢查當下用 t() 畫進 #update-status 的；切語言後要靠 refreshUpdateStatusText()
// 依目前語言重畫。正式環境由 main.ts 的 onLanguageChange 呼叫它，這裡不載 main.ts，
// 直接切 i18n 語言再手動呼叫。
describe("update status re-translation", () => {
  const DOWNLOAD_URL =
    "https://github.com/tznthou/plume/releases/download/v0.12.0/Plume_0.12.0_aarch64.dmg";

  function okResponse(data: unknown): Response {
    return { ok: true, json: () => Promise.resolve(data) } as Response;
  }

  function stubNewVersionAvailable(): void {
    tauriMocks.getVersion.mockResolvedValue("0.11.0");
    vi.stubGlobal("fetch", vi.fn(() =>
      Promise.resolve(okResponse({
        tag_name: "v0.12.0",
        // 只放一個資產：getDirectDownloadUrl 依平台挑檔，只有一個 .dmg 時每條路都落到這個網址
        assets: [{ name: "Plume_0.12.0_aarch64.dmg", browser_download_url: DOWNLOAD_URL }],
      }))
    ));
  }

  function stubUpToDate(): void {
    tauriMocks.getVersion.mockResolvedValue("0.12.0");
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(okResponse({ tag_name: "v0.12.0" }))));
  }

  function stubCheckFailed(): void {
    vi.stubGlobal("fetch", vi.fn(() => Promise.reject(new Error("network down"))));
  }

  // fetch 回傳一個由測試手動 resolve 的 Promise，讓檢查停在「進行中」；回傳值是放行函式
  function stubPendingUpToDate(): () => void {
    tauriMocks.getVersion.mockResolvedValue("0.12.0");
    let resolveFetch!: (res: Response) => void;
    const pending = new Promise<Response>((resolve) => {
      resolveFetch = resolve;
    });
    vi.stubGlobal("fetch", vi.fn(() => pending));
    return () => resolveFetch(okResponse({ tag_name: "v0.12.0" }));
  }

  async function switchLanguage(lang: string): Promise<void> {
    // 必須在 loadSettingsModule() 之後呼叫：resetModules 後第一個載入 i18n 的是 settings，
    // 這時 import 拿到的才是 settings 的 t() 讀的同一個實例
    const i18n = await import("../src/i18n");
    await i18n.setLanguage(lang);
  }

  function getStatusEl(): HTMLElement {
    return document.querySelector<HTMLElement>("#update-status")!;
  }

  it("test_refreshUpdateStatusText_neverChecked_leavesStatusUntouched", async () => {
    const settings = await loadSettingsModule();
    await switchLanguage("en");
    const statusEl = getStatusEl();

    expect(() => settings.refreshUpdateStatusText()).not.toThrow();
    expect(statusEl.hidden).toBe(true);
    expect(statusEl.className).toBe("");
    expect(statusEl.innerHTML).toBe("");
  });

  it("test_refreshUpdateStatusText_noStatusElement_doesNotThrow", async () => {
    const settings = await loadSettingsModule();
    getStatusEl().remove();

    expect(() => settings.refreshUpdateStatusText()).not.toThrow();
  });

  it("test_refreshUpdateStatusText_statusElementRemovedAfterCheck_doesNotThrow", async () => {
    stubNewVersionAvailable();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    getStatusEl().remove();
    await switchLanguage("en");

    expect(() => settings.refreshUpdateStatusText()).not.toThrow();
  });

  it("test_refreshUpdateStatusText_upToDate_rendersCurrentLanguageText", async () => {
    stubUpToDate();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    await switchLanguage("en");

    settings.refreshUpdateStatusText();

    expect(getStatusEl().textContent).toBe("You are using the latest version");
  });

  it("test_refreshUpdateStatusText_upToDate_keepsVisibleAndPlainClass", async () => {
    stubUpToDate();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    await switchLanguage("en");

    settings.refreshUpdateStatusText();

    const statusEl = getStatusEl();
    expect(statusEl.hidden).toBe(false);
    expect(statusEl.className).toBe("settings-update-status");
  });

  it("test_refreshUpdateStatusText_failed_rendersCurrentLanguageText", async () => {
    stubCheckFailed();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    await switchLanguage("en");

    settings.refreshUpdateStatusText();

    expect(getStatusEl().textContent).toBe("Failed to check for updates");
  });

  it("test_refreshUpdateStatusText_newVersion_rendersSpanAndButtonInCurrentLanguage", async () => {
    stubNewVersionAvailable();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    await switchLanguage("en");

    settings.refreshUpdateStatusText();

    // 用 childNodes 而非 children：殘留的舊文字節點也要算進來
    const nodes = Array.from(getStatusEl().childNodes) as HTMLElement[];
    expect(nodes).toHaveLength(2);
    const [msg, btn] = nodes;
    expect(msg.tagName).toBe("SPAN");
    expect(msg.textContent).toBe("New version available: v0.12.0");
    expect(btn.tagName).toBe("BUTTON");
    expect(btn.id).toBe("btn-download-update");
    expect(btn.className).toBe("btn-update-download");
    expect((btn as HTMLButtonElement).type).toBe("button");
    expect(btn.textContent).toBe("Download Update");
  });

  it("test_refreshUpdateStatusText_newVersion_keepsVisibleAndHasUpdateClass", async () => {
    stubNewVersionAvailable();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    await switchLanguage("en");

    settings.refreshUpdateStatusText();

    const statusEl = getStatusEl();
    expect(statusEl.hidden).toBe(false);
    expect(statusEl.className).toBe("settings-update-status has-update");
  });

  it("test_refreshUpdateStatusText_calledRepeatedly_keepsSingleDownloadButton", async () => {
    stubNewVersionAvailable();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    await switchLanguage("en");

    settings.refreshUpdateStatusText();
    settings.refreshUpdateStatusText();
    settings.refreshUpdateStatusText();

    expect(getStatusEl().querySelectorAll("#btn-download-update")).toHaveLength(1);
  });

  it("test_refreshUpdateStatusText_newVersion_downloadButtonOpensSameUrl", async () => {
    stubNewVersionAvailable();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    await switchLanguage("en");
    settings.refreshUpdateStatusText();

    getStatusEl().querySelector<HTMLButtonElement>("#btn-download-update")!.click();

    // 次數也要對：重畫時若沿用舊按鈕又多掛一個 listener，點一下會開兩次
    expect(tauriMocks.openUrl).toHaveBeenCalledTimes(1);
    expect(tauriMocks.openUrl).toHaveBeenCalledWith(DOWNLOAD_URL);
  });

  it("test_refreshUpdateStatusText_whileChecking_rendersCheckingInCurrentLanguage", async () => {
    const resolveFetch = stubPendingUpToDate();
    const settings = await loadSettingsModule();
    const checking = settings.runUpdateCheckUI(); // 故意不 await：停在 fetch 還沒回來
    await switchLanguage("en");

    settings.refreshUpdateStatusText();

    expect(getStatusEl().textContent).toBe("Checking for updates…");
    resolveFetch();
    await checking;
  });

  it("test_runUpdateCheckUI_languageSwitchedMidCheck_rendersResultInNewLanguage", async () => {
    const resolveFetch = stubPendingUpToDate();
    const settings = await loadSettingsModule();
    const checking = settings.runUpdateCheckUI(); // 故意不 await：停在 fetch 還沒回來
    await switchLanguage("en");
    settings.refreshUpdateStatusText();

    resolveFetch();
    await checking;

    expect(getStatusEl().textContent).toBe("You are using the latest version");
  });

  it("test_refreshUpdateStatusText_checkButtonDisabled_leavesDisabledUntouched", async () => {
    stubUpToDate();
    const settings = await loadSettingsModule();
    await settings.runUpdateCheckUI();
    // 檢查結束後按鈕是 enabled；手動設成跟狀態不一致的 disabled，重畫只要寫過它就會被看出來
    const checkBtn = document.querySelector<HTMLButtonElement>("#btn-check-update")!;
    checkBtn.disabled = true;
    await switchLanguage("en");

    settings.refreshUpdateStatusText();

    expect(checkBtn.disabled).toBe(true);
  });
});
