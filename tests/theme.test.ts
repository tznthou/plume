// 佈景主題測試：store 持久化 round-trip 與損毀 fallback（裝飾性的 toggle 循環不測）。
// mock 模式同 recent.test.ts：in-memory map + resetModules 取乾淨模組單例。
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CustomTheme } from "../src/theme";

// invoke 預設 reject：沒有後端時 loadCustomThemesFromBackend 會吞掉錯誤，
// initTheme 相關測試的行為因此跟沒 mock 時一樣。個別測試要改行為就在測試內 mockImplementation，
// beforeEach 會換回預設，不會流到下一個測試。
const coreMocks = vi.hoisted(() => {
  const rejectNoBackend = (_cmd: string, _args?: Record<string, unknown>): Promise<unknown> =>
    Promise.reject(new Error("no backend in tests"));
  return { rejectNoBackend, invoke: vi.fn(rejectNoBackend) };
});

vi.mock("@tauri-apps/api/core", () => ({ invoke: coreMocks.invoke }));

const storeMocks = vi.hoisted(() => {
  const data = new Map<string, unknown>();
  return {
    data,
    failing: { value: false },
    fakeStore: {
      get: vi.fn((key: string) => {
        if (storeMocks.failing.value) return Promise.reject(new Error("store 損毀"));
        return Promise.resolve(data.get(key));
      }),
      set: vi.fn((key: string, value: unknown) => {
        data.set(key, value);
        return Promise.resolve();
      }),
      save: vi.fn(() => Promise.resolve()),
    },
  };
});

vi.mock("@tauri-apps/plugin-store", () => ({
  load: vi.fn(() => Promise.resolve(storeMocks.fakeStore)),
}));

async function loadThemeModule() {
  vi.resetModules();
  return await import("../src/theme");
}

function makeTheme(id: string): CustomTheme {
  return {
    id,
    name: `Theme ${id}`,
    cssContent: `html[data-theme="${id}"] { --bg: #000; }`,
    filePath: `/themes/${id}.css`,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  // mockReset 連 once 佇列一起清掉，再明確裝回預設的 reject
  coreMocks.invoke.mockReset();
  coreMocks.invoke.mockImplementation(coreMocks.rejectNoBackend);
  storeMocks.data.clear();
  storeMocks.failing.value = false;
  // index.html 的寫死預設由 jsdom fixture 模擬
  document.documentElement.dataset.theme = "vol-de-nuit";
});

describe("theme", () => {
  it("test_theme_init_savedInkstone_appliesToHtml", async () => {
    storeMocks.data.set("theme", "inkstone");
    const theme = await loadThemeModule();
    await theme.initTheme();
    expect(document.documentElement.dataset.theme).toBe("inkstone");
  });

  it("test_theme_init_corruptStore_keepsDefaultSilently", async () => {
    storeMocks.failing.value = true;
    const theme = await loadThemeModule();
    await expect(theme.initTheme()).resolves.toBeUndefined(); // 不丟例外
    expect(document.documentElement.dataset.theme).toBe("vol-de-nuit"); // 維持預設
  });

  it("test_theme_init_garbageValue_ignored", async () => {
    storeMocks.data.set("theme", "neon-disco"); // 非法值（手改 settings.json 的情境）
    const theme = await loadThemeModule();
    await theme.initTheme();
    expect(document.documentElement.dataset.theme).toBe("vol-de-nuit");
  });

  it("test_custom_theme_style_injection_and_setTheme", async () => {
    const theme = await loadThemeModule();
    const custom = {
      id: "emerald-forest",
      name: "翠綠森林 (Emerald Forest)",
      cssContent: 'html[data-theme="emerald-forest"] { --bg: #0d1b1e; }',
      filePath: "/path/to/emerald-forest.css",
    };

    theme.injectCustomThemeStyles([custom]);
    const styleEl = document.getElementById("plume-custom-themes");
    expect(styleEl).not.toBeNull();
    expect(styleEl?.textContent).toContain("emerald-forest");

    await theme.setTheme("emerald-forest");
    expect(document.documentElement.dataset.theme).toBe("emerald-forest");
    expect(document.documentElement.dataset.themeChoice).toBe("emerald-forest");
    expect(storeMocks.data.get("theme")).toBe("emerald-forest");
  });

  it("test_builtinThemes_orderAndLabels_matchMenuDisplay", async () => {
    const { BUILTIN_THEMES } = await loadThemeModule();
    const { t } = await import("../src/i18n");
    // 選單與設定面板下拉照這個順序畫；翻譯鍵打錯的話 t() 會回鍵名，文字就對不上
    expect(BUILTIN_THEMES.map((theme) => [theme.id, t(theme.labelKey)])).toEqual([
      ["vol-de-nuit", "暗夜飛行"],
      ["inkstone", "硯台"],
      ["office-97", "Office 97"],
      ["auto", "自動"],
    ]);
  });

  it("test_isBuiltinTheme", async () => {
    const theme = await loadThemeModule();
    expect(theme.isBuiltinTheme("vol-de-nuit")).toBe(true);
    expect(theme.isBuiltinTheme("inkstone")).toBe(true);
    expect(theme.isBuiltinTheme("auto")).toBe(true);
    expect(theme.isBuiltinTheme("emerald-forest")).toBe(false);
  });
});

describe("theme template helpers", () => {
  it("test_templateSourceFor_volDeNuitOrInkstone_returnsSameId", async () => {
    const theme = await loadThemeModule();
    expect(theme.templateSourceFor("vol-de-nuit")).toBe("vol-de-nuit");
    expect(theme.templateSourceFor("inkstone")).toBe("inkstone");
  });

  it("test_templateSourceFor_unsupportedTheme_returnsNull", async () => {
    const theme = await loadThemeModule();
    expect(theme.templateSourceFor("office-97")).toBeNull(); // 內建但 Rust 端沒有範本
    expect(theme.templateSourceFor("auto")).toBeNull(); // 呼叫端該傳解析後的主題，不是選項
    expect(theme.templateSourceFor("vol-de-nuit-custom")).toBeNull(); // 已經是範本產出的自訂主題
    expect(theme.templateSourceFor("emerald-forest")).toBeNull();
    expect(theme.templateSourceFor("")).toBeNull();
  });

  // before / after 各自用 makeTheme 建新物件，比對要靠 id 而不是物件參照
  it("test_addedThemeIds_oneAdded_returnsThatId", async () => {
    const theme = await loadThemeModule();
    const before = [makeTheme("a")];
    const after = [makeTheme("a"), makeTheme("b")];
    expect(theme.addedThemeIds(before, after)).toEqual(["b"]);
  });

  it("test_addedThemeIds_noneAdded_returnsEmpty", async () => {
    // 匯入的檔案沒被載入（非 UTF-8、副檔名不是小寫 css）時就是這個結果
    const theme = await loadThemeModule();
    const before = [makeTheme("a"), makeTheme("b")];
    const after = [makeTheme("a"), makeTheme("b")];
    expect(theme.addedThemeIds(before, after)).toEqual([]);
  });

  it("test_addedThemeIds_twoAdded_returnsBothInAfterOrder", async () => {
    // 這次 session 裡使用者自己丟檔進主題資料夾，before 快照已經過期
    const theme = await loadThemeModule();
    const before = [makeTheme("a")];
    const after = [makeTheme("a"), makeTheme("b"), makeTheme("c")];
    expect(theme.addedThemeIds(before, after)).toEqual(["b", "c"]);
  });

  it("test_addedThemeIds_oneRemovedOneAdded_returnsOnlyAddedId", async () => {
    const theme = await loadThemeModule();
    const before = [makeTheme("a"), makeTheme("b")];
    const after = [makeTheme("b"), makeTheme("c")];
    expect(theme.addedThemeIds(before, after)).toEqual(["c"]);
  });

  it("test_addedThemeIds_emptyBefore_returnsAllAfterIds", async () => {
    const theme = await loadThemeModule();
    expect(theme.addedThemeIds([], [makeTheme("a")])).toEqual(["a"]);
  });

  it("test_addedThemeIds_duplicateNewIdInAfter_listsOnce", async () => {
    const theme = await loadThemeModule();
    const before = [makeTheme("a")];
    const after = [makeTheme("a"), makeTheme("b"), makeTheme("b")];
    expect(theme.addedThemeIds(before, after)).toEqual(["b"]);
  });
});

describe("theme IPC wrappers", () => {
  it("test_copyBuiltinThemeTemplate_inkstone_invokesWithCamelCaseThemeId", async () => {
    // Rust 參數是 theme_id，Tauri 轉成 camelCase 的 themeId；這條守的就是這個名字
    const updated = [makeTheme("inkstone-custom")];
    coreMocks.invoke.mockImplementation((cmd: string) =>
      cmd === "copy_builtin_theme_template"
        ? Promise.resolve(updated)
        : Promise.reject(new Error(`unexpected command: ${cmd}`)),
    );
    const theme = await loadThemeModule();
    const onChange = vi.fn();
    theme.onThemeChange(onChange);

    await theme.copyBuiltinThemeTemplate("inkstone");

    expect(coreMocks.invoke).toHaveBeenCalledTimes(1);
    expect(coreMocks.invoke).toHaveBeenCalledWith("copy_builtin_theme_template", { themeId: "inkstone" });
    expect(theme.getCustomThemes()).toEqual(updated);
    expect(onChange).toHaveBeenCalledTimes(1); // main.ts 靠這個刷新主題清單
  });

  it("test_importThemeFile_userCancels_returnsNullAndKeepsThemes", async () => {
    const existing = [makeTheme("emerald-forest")];
    coreMocks.invoke.mockImplementation((cmd: string) => {
      if (cmd === "load_custom_themes") return Promise.resolve(existing);
      if (cmd === "import_theme_file") return Promise.resolve(null); // 使用者在對話框按取消
      return Promise.reject(new Error(`unexpected command: ${cmd}`));
    });
    const theme = await loadThemeModule();
    await theme.loadCustomThemesFromBackend();
    const before = theme.getCustomThemes();
    expect(before).toEqual(existing);
    const onChange = vi.fn();
    theme.onThemeChange(onChange);

    await expect(theme.importThemeFile()).resolves.toBeNull();

    expect(coreMocks.invoke).toHaveBeenCalledWith("import_theme_file");
    expect(theme.getCustomThemes()).toBe(before); // 同一個陣列，沒被換掉
    expect(theme.getCustomThemes()).toEqual(existing);
    expect(onChange).not.toHaveBeenCalled(); // 取消不觸發重新渲染
  });
});
