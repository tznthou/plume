// 切換語言後，設定面板的更新狀態文字要用新語言重畫。這條鏈分兩段，任一段單獨壞掉時
// 其他測試都還是綠的，所以各守一段：
//
// 1. 結構測試守 main.ts 在 onLanguageChange 的 callback 裡呼叫 refreshUpdateStatusText()。
//    main.ts 一 import 就會跑整個 app 的初始化，測試裡載不了它，只能讀原始碼。用 TypeScript
//    parser 而不是字串搜尋：註解不在 AST 裡，被註解掉的呼叫、寫在 callback 外面的呼叫才不會被誤認成有接。
//    helper 自己也配對照組——它若永遠回 true，第一條就形同虛設；永遠回 false 則第一條會一直紅。
// 2. 行為測試守 i18n.setLanguage 的順序：先換語言、存檔失敗也照樣呼叫 callback。callback 裡的
//    重畫靠 t() 讀目前語言，順序反過來就會用舊語言重畫；存檔失敗若跳過 callback，畫面就停在舊語言。
//    這組同樣不載 main.ts，照 main.ts 的接法自己註冊 callback。
import { readFileSync } from "node:fs";
import { join } from "node:path";
import ts from "typescript";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// 存檔走 storeMocks.save，存檔失敗那條才能單獨把它換成 reject
const storeMocks = vi.hoisted(() => ({ save: vi.fn(() => Promise.resolve()) }));

// settings.ts import app／opener，i18n.ts import core／store；全部換成假的，不碰 Tauri IPC
vi.mock("@tauri-apps/api/app", () => ({ getVersion: () => Promise.resolve("0.12.0") }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(() => Promise.resolve()) }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.reject(new Error("no backend"))),
}));
vi.mock("@tauri-apps/plugin-store", () => ({
  load: vi.fn(() =>
    Promise.resolve({
      get: vi.fn(),
      set: vi.fn(() => Promise.resolve()),
      save: () => storeMocks.save(),
    })
  ),
}));

// vitest 的 import.meta.url 不保證是 file: scheme，改用 cwd（vitest root = 專案根）。
const MAIN_TS = join(process.cwd(), "src", "main.ts");

function isCallTo(node: ts.Node, name: string): node is ts.CallExpression {
  return (
    ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === name
  );
}

// 只認 onLanguageChange(<箭頭函式或函式運算式>)，且 callback 本體裡以識別字直接呼叫 fnName。
// main.ts 若改成傳具名函式（onLanguageChange(handleLanguageChange)），或改用
// settings.refreshUpdateStatusText() 這種屬性呼叫，這裡會回 false——那是 helper 要跟著改，不是接線斷了。
function languageChangeCallbackCalls(source: string, fnName: string): boolean {
  const sourceFile = ts.createSourceFile(
    "main.ts",
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS
  );

  // forEachChild 遇到第一個 truthy 回傳值就停，false 會繼續往下走
  const containsCall = (node: ts.Node): boolean =>
    isCallTo(node, fnName) || (ts.forEachChild(node, containsCall) ?? false);

  const visit = (node: ts.Node): boolean => {
    if (isCallTo(node, "onLanguageChange")) {
      const cb = node.arguments[0];
      if (cb && (ts.isArrowFunction(cb) || ts.isFunctionExpression(cb)) && containsCall(cb.body)) {
        return true;
      }
    }
    return ts.forEachChild(node, visit) ?? false;
  };

  return visit(sourceFile);
}

describe("onLanguageChange wiring in main.ts", () => {
  it("test_mainTs_onLanguageChangeCallback_callsRefreshUpdateStatusText", () => {
    const source = readFileSync(MAIN_TS, "utf8");

    expect(
      languageChangeCallbackCalls(source, "refreshUpdateStatusText"),
      "main.ts 的 onLanguageChange callback 裡找不到 refreshUpdateStatusText()：切語言後設定面板的更新狀態會停在舊語言。" +
        "如果是 main.ts 改成傳具名函式或改用屬性呼叫，請一起更新本檔的 languageChangeCallbackCalls"
    ).toBe(true);
  });

  it("test_languageChangeCallbackCalls_callbackWithoutCall_returnsFalse", () => {
    const source = `
      onLanguageChange(() => {
        void rebuildMenu();
        renderTabs();
      });
    `;

    expect(languageChangeCallbackCalls(source, "refreshUpdateStatusText")).toBe(false);
  });

  it("test_languageChangeCallbackCalls_callOutsideCallback_returnsFalse", () => {
    const source = `
      refreshUpdateStatusText();
      onLanguageChange(() => {
        void rebuildMenu();
        renderTabs();
      });
    `;

    expect(languageChangeCallbackCalls(source, "refreshUpdateStatusText")).toBe(false);
  });

  it("test_languageChangeCallbackCalls_callCommentedOut_returnsFalse", () => {
    const source = `
      onLanguageChange(() => {
        void rebuildMenu();
        renderTabs();
        // refreshUpdateStatusText();
      });
    `;

    expect(languageChangeCallbackCalls(source, "refreshUpdateStatusText")).toBe(false);
  });

  it("test_languageChangeCallbackCalls_callInsideCallback_returnsTrue", () => {
    const source = `
      onLanguageChange(() => {
        void rebuildMenu();
        renderTabs();
        refreshUpdateStatusText();
      });
    `;

    expect(languageChangeCallbackCalls(source, "refreshUpdateStatusText")).toBe(true);
  });
});

describe("setLanguage callback ordering", () => {
  beforeEach(() => {
    storeMocks.save.mockReset();
    storeMocks.save.mockImplementation(() => Promise.resolve());
    document.body.innerHTML = `<button id="btn-check-update"></button><div id="update-status" hidden></div>`;
    // 遠端版本與 getVersion 的 0.12.0 相同，檢查結果固定是「已是最新版本」
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve({ tag_name: "v0.12.0" }),
        } as Response)
      )
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  // 同一次 resetModules 之後載入，settings 的 t() 讀的跟這裡 setLanguage 改的才是同一個 i18n 實例。
  // wire 為 true 時照 main.ts 的接法註冊 callback；onLanguageChange 只存一個，後註冊的會蓋掉前一個。
  async function loadModules(wire: boolean) {
    vi.resetModules();
    const i18n = await import("../src/i18n");
    const settings = await import("../src/settings");
    if (wire) i18n.onLanguageChange(() => settings.refreshUpdateStatusText());
    return { i18n, settings };
  }

  const statusText = () => document.querySelector("#update-status")!.textContent;

  it("test_setLanguage_callbackWired_redrawsUpdateStatusInNewLanguage", async () => {
    const { i18n, settings } = await loadModules(true);
    await settings.runUpdateCheckUI();
    expect(statusText()).toBe("已是最新版本");

    await i18n.setLanguage("en"); // 不手動呼叫 refreshUpdateStatusText，只靠 callback

    expect(
      statusText(),
      "setLanguage 沒有呼叫 callback，或呼叫時語言還沒換過去"
    ).toBe("You are using the latest version");
  });

  it("test_setLanguage_storeSaveFails_stillRedrawsInNewLanguage", async () => {
    storeMocks.save.mockImplementation(() => Promise.reject(new Error("disk full")));
    // i18n 存檔失敗會 console.error，這正是本條要走的路徑；壓掉免得 stderr 看起來像測試出錯
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const { i18n, settings } = await loadModules(true);
      await settings.runUpdateCheckUI();

      await i18n.setLanguage("en");

      // save 被呼叫且必定 reject，才算真的走到存檔失敗那條；否則這條跟上一條沒有差別
      expect(storeMocks.save).toHaveBeenCalled();
      expect(
        statusText(),
        "存檔失敗時 setLanguage 跳過了 callback，更新狀態停在舊語言"
      ).toBe("You are using the latest version");
    } finally {
      errorSpy.mockRestore();
    }
  });

  it("test_setLanguage_noCallbackWired_updateStatusStaysInOldLanguage", async () => {
    // 對照組：證明前兩條會變英文是 callback 的功勞，不是 setLanguage 的 updateDOMTranslations 順手翻到的
    const { i18n, settings } = await loadModules(false);
    await settings.runUpdateCheckUI();

    await i18n.setLanguage("en");

    expect(statusText()).toBe("已是最新版本");
  });
});
