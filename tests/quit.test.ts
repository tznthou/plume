// 選單的「結束」走不走得到詢問流程，要從選單項目一路接到 file.ts 才算數：menu.ts、main.ts、
// file.ts 各自看都對，中間少接一段，⌘Q 就會變成沒反應或直接丟掉內容。所以這裡載入真的 main.ts，
// 只把 Tauri API 換成替身，從最後掛上去的選單裡找出「結束」來按。
// 關閉鈕也跑同一組情境，兩個入口的結果必須一樣。
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { EditorView } from "codemirror";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

interface Item { item?: unknown; text?: string; accelerator?: string; action?: (id: string) => void; items?: Item[] }
interface CloseEvent { preventDefault: () => void }

const tauri = vi.hoisted(() => ({
  appMenu: null as unknown,
  closeHandler: null as unknown,
  destroy: vi.fn(),
  close: vi.fn(),
  isMinimized: vi.fn(),
  unminimize: vi.fn(),
  ask: vi.fn(),
  message: vi.fn(),
  writeTextFile: vi.fn(),
}));

vi.mock("@tauri-apps/api/menu/menu", () => ({
  Menu: { new: async (opts: object) => ({ ...opts, setAsAppMenu: async () => { tauri.appMenu = opts; } }) },
}));
vi.mock("@tauri-apps/api/menu/submenu", () => ({
  Submenu: { new: async (opts: object) => ({ ...opts, setAsHelpMenuForNSApp: async () => {} }) },
}));
const itemMock = vi.hoisted(() => ({
  new: async (opts: object) => ({ ...opts, setText: async () => {}, setChecked: async () => {}, setEnabled: async () => {} }),
}));
vi.mock("@tauri-apps/api/menu/menuItem", () => ({ MenuItem: itemMock }));
vi.mock("@tauri-apps/api/menu/checkMenuItem", () => ({ CheckMenuItem: itemMock }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    setTitle: async () => {},
    onCloseRequested: async (handler: unknown) => { tauri.closeHandler = handler; },
    destroy: tauri.destroy,
    close: tauri.close,
    isMinimized: tauri.isMinimized,
    unminimize: tauri.unminimize,
  }),
}));
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: async () => {} }) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => {} }));
vi.mock("@tauri-apps/api/app", () => ({ getVersion: async () => "0.0.0" }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (cmd: string, args?: { path: string; contents: string }) => {
    if (cmd === "save_markdown_file") return tauri.writeTextFile(args!.path, args!.contents);
    return cmd === "load_locales" ? {} : [];
  },
}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: async () => {} }));
vi.mock("@tauri-apps/plugin-store", () => ({
  load: async () => ({ get: async () => undefined, set: async () => {}, save: async () => {} }),
}));
vi.mock("@tauri-apps/plugin-fs", () => ({
  readTextFile: async (path: string) => `${path} 原文`,
  writeTextFile: tauri.writeTextFile,
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  ask: tauri.ask, message: tauri.message, open: vi.fn(), save: vi.fn(),
}));

const flush = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setTimeout(r)); };

function menuItems(): Item[] {
  const flatten = (items: Item[]): Item[] => items.flatMap((i) => [i, ...flatten(i.items ?? [])]);
  return flatten((tauri.appMenu as { items: Item[] }).items);
}

function quitItem(): Item {
  const found = menuItems().filter((i) => i.accelerator === "CmdOrCtrl+Q");
  expect(found, "選單裡應該剛好有一個 ⌘Q 項目").toHaveLength(1);
  return found[0];
}

let asks: Array<{ message: string; answer: (value: boolean) => void }> = [];

async function answer(index: number, value: boolean) {
  asks[index].answer(value);
  await flush();
}

async function loadApp() {
  vi.resetModules();
  await import("../src/main");
  const file = await import("../src/file");
  const i18n = await import("../src/i18n");
  await vi.waitFor(() => expect(tauri.appMenu).not.toBeNull());
  await flush();
  return { file, i18n };
}

function type(text: string) {
  const view = EditorView.findFromDOM(document.querySelector<HTMLElement>("#editor")!)!;
  view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
}

async function loadAppWithDirtyTabs(...names: string[]) {
  const app = await loadApp();
  for (const name of names) {
    await app.file.openRecent(`/tmp/${name}.md`);
    type(`${name} 改過`);
  }
  expect(app.file.getTabs().map((tab) => tab.dirty)).toEqual(names.map(() => true));
  return app;
}

async function pressQuit() {
  quitItem().action!("quit");
  await flush();
}

// 比照 @tauri-apps/api 的 onCloseRequested：handler 結束後沒被 preventDefault 就自動 destroy
async function pressClose() {
  let prevented = false;
  const handler = tauri.closeHandler as (event: CloseEvent) => Promise<void>;
  void handler({ preventDefault: () => { prevented = true; } }).then(() => {
    if (!prevented) tauri.destroy();
  });
  await flush();
}

beforeEach(() => {
  const html = readFileSync(join(process.cwd(), "index.html"), "utf8");
  document.body.innerHTML = new DOMParser().parseFromString(html, "text/html").body.innerHTML;
  document.body.dataset.mode = "read";
  Range.prototype.getClientRects ??= () => [] as unknown as DOMRectList; // jsdom 沒有，CM6 量測時會用
  window.matchMedia ??= (() => ({ matches: false, addEventListener: () => {} })) as never;
  tauri.appMenu = null;
  tauri.closeHandler = null;
  for (const mock of [tauri.destroy, tauri.close, tauri.isMinimized, tauri.unminimize, tauri.ask, tauri.message, tauri.writeTextFile]) mock.mockReset();
  tauri.isMinimized.mockResolvedValue(false);
  tauri.unminimize.mockResolvedValue(undefined);
  asks = [];
  tauri.ask.mockImplementation((message: string) => new Promise<boolean>((resolve) => {
    asks.push({ message, answer: resolve });
  }));
});

describe("quit menu item", () => {
  it("test_quitItem_isNotPredefined_andReachesAskFlow", async () => {
    await loadAppWithDirtyTabs("a");

    expect(menuItems().map((i) => i.item)).not.toContain("Quit"); // 預設的 Quit 不會觸發任何詢問
    await pressQuit();

    expect(asks).toHaveLength(1);
    expect(asks[0].message).toContain("a.md");
    expect(tauri.destroy).not.toHaveBeenCalled();
  });

  it("test_quitItem_languageChange_updatesTextAndStillAsks", async () => {
    const { i18n } = await loadAppWithDirtyTabs("a");
    expect(quitItem().text).toBe("結束 Plume");

    for (const [lang, text] of [
      ["zh_Hans", "退出 Plume"], ["en", "Quit Plume"], ["ja", "Plumeを終了"], ["zh_Hant", "結束 Plume"],
    ]) {
      await i18n.setLanguage(lang);
      await flush();
      expect(quitItem().text).toBe(text);
    }

    await pressQuit();
    expect(asks).toHaveLength(1);
  });
});

describe.each([
  ["menu quit", pressQuit],
  ["close button", pressClose],
])("leaving through %s", (_name, leave) => {
  it("test_leave_noDirtyTabs_destroysWithoutAsking", async () => {
    const { file } = await loadApp();
    await file.openRecent("/tmp/a.md");
    await leave();

    expect(asks).toHaveLength(0);
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });

  it("test_leave_saveOneDiscardOther_asksEachThenDestroys", async () => {
    await loadAppWithDirtyTabs("a", "b");
    await leave();

    expect(asks[0].message).toContain("a.md");
    await answer(0, true); // 儲存 a
    expect(asks[1].message).toContain("b.md");
    await answer(1, false);
    expect(tauri.destroy).not.toHaveBeenCalled();
    await answer(2, true); // 放棄 b

    expect(tauri.writeTextFile.mock.calls).toEqual([["/tmp/a.md", "a 改過"]]);
    expect(tauri.destroy).toHaveBeenCalledOnce();
    expect(tauri.close).not.toHaveBeenCalled();
  });

  it("test_leave_cancelled_staysOpenAndCanAskAgain", async () => {
    await loadAppWithDirtyTabs("a", "b");
    await leave();
    await answer(0, false);
    await answer(1, false); // 不放棄 = 取消

    expect(asks).toHaveLength(2); // 不再問 b
    expect(tauri.destroy).not.toHaveBeenCalled();

    await leave();
    expect(asks).toHaveLength(3);
  });

  it("test_leave_saveFails_staysOpen", async () => {
    const { file } = await loadAppWithDirtyTabs("a", "b");
    tauri.writeTextFile.mockRejectedValue(new Error("disk full"));
    await leave();
    await answer(0, true);

    expect(tauri.message).toHaveBeenCalledOnce();
    expect(asks).toHaveLength(1); // 不再問 b
    expect(tauri.destroy).not.toHaveBeenCalled();
    expect(file.getTabs().map((tab) => tab.dirty)).toEqual([true, true]);
  });

  it.each([
    ["menu quit", pressQuit],
    ["close button", pressClose],
  ])("test_leave_thenAgainThrough_%s_whileAsking_isIgnored", async (_second, leaveAgain) => {
    await loadAppWithDirtyTabs("a");
    await leave();
    await leaveAgain();

    expect(asks).toHaveLength(1);
    expect(tauri.destroy).not.toHaveBeenCalled();

    await answer(0, true);
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });
});

// 詢問是掛在主視窗上的 sheet，視窗縮在 Dock 裡時按鈕點了沒作用，所以要先還原、還原完才問
describe.each([
  ["menu quit", pressQuit],
  ["close button", pressClose],
])("leaving a minimized window through %s", (_name, leave) => {
  const wait = (ms: number) => vi.advanceTimersByTimeAsync(ms);
  const never = () => new Promise<never>(() => {});
  // flush() 的五輪 setTimeout 在假時鐘下每輪前進 1ms，推 0ms 會卡住
  const settle = () => wait(10);

  // 假時鐘只在載入完成後才開，之後的等待一律由測試推進。重複安裝會清掉已排的計時器
  async function leaveOnFakeClock(press = leave) {
    if (!vi.isFakeTimers()) vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const pressed = press();
    await settle();
    await pressed;
  }

  async function answerOnFakeClock(index: number, value: boolean) {
    const answered = answer(index, value);
    await settle();
    await answered;
  }

  // restoreMs 之後 isMinimized() 才變成 false；Infinity = 一直還原不了
  function minimize(restoreMs: number) {
    let minimized = true;
    tauri.isMinimized.mockImplementation(async () => minimized);
    tauri.unminimize.mockImplementation(async () => {
      if (restoreMs !== Infinity) setTimeout(() => { minimized = false; }, restoreMs);
    });
  }

  afterEach(() => { vi.useRealTimers(); });

  it("test_leave_minimized_restoresFirst_thenAsks", async () => {
    await loadAppWithDirtyTabs("a", "b");
    minimize(300);
    await leaveOnFakeClock();

    expect(tauri.unminimize).toHaveBeenCalledOnce();
    await wait(250);
    expect(asks, "還沒還原就問了").toHaveLength(0);
    await wait(150);
    expect(asks, "isMinimized 變 false 不保證動畫播完，要再緩一下").toHaveLength(0);
    await wait(600);
    expect(asks).toHaveLength(1);
    expect(asks[0].message).toContain("a.md");

    await answerOnFakeClock(0, true);
    expect(asks[1].message).toContain("b.md");
    await answerOnFakeClock(1, true);
    expect(tauri.unminimize).toHaveBeenCalledOnce(); // 只在第一個詢問前還原
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });

  it("test_leave_quickRestore_asksBeforeLimit", async () => {
    await loadAppWithDirtyTabs("a");
    minimize(0);
    await leaveOnFakeClock();
    await wait(800);

    expect(asks, "已經還原就不必等滿上限").toHaveLength(1);
  });

  it("test_leave_notMinimized_asksAtOnceWithoutRestoring", async () => {
    await loadAppWithDirtyTabs("a");
    await leaveOnFakeClock();

    expect(tauri.isMinimized).toHaveBeenCalled();
    expect(asks).toHaveLength(1);
    expect(tauri.unminimize).not.toHaveBeenCalled();
  });

  it("test_leave_minimizedWithoutDirtyTabs_destroysWithoutRestoring", async () => {
    const { file } = await loadApp();
    await file.openRecent("/tmp/a.md");
    minimize(300);
    await leaveOnFakeClock();

    expect(tauri.destroy).toHaveBeenCalledOnce();
    expect(tauri.unminimize).not.toHaveBeenCalled();
    expect(asks).toHaveLength(0);
  });

  it.each<[string, () => void]>([
    ["restore never completes", () => minimize(Infinity)],
    ["isMinimized never answers", () => tauri.isMinimized.mockImplementation(never)],
    ["isMinimized stops answering after restore", () => {
      tauri.isMinimized.mockImplementation(never).mockResolvedValueOnce(true);
    }],
    ["unminimize never answers", () => { minimize(300); tauri.unminimize.mockImplementation(never); }],
  ])("test_leave_%s_asksAtLimit", async (_case, arrange) => {
    await loadAppWithDirtyTabs("a");
    arrange();
    await leaveOnFakeClock();

    await wait(900);
    expect(asks).toHaveLength(0);
    expect(tauri.destroy).not.toHaveBeenCalled();
    await wait(200);
    expect(asks).toHaveLength(1);
    expect(tauri.destroy).not.toHaveBeenCalled();

    await answerOnFakeClock(0, true);
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });

  it.each<[string, () => void]>([
    ["isMinimized fails", () => tauri.isMinimized.mockRejectedValue(new Error("ipc failed"))],
    ["unminimize fails", () => { minimize(300); tauri.unminimize.mockRejectedValue(new Error("ipc failed")); }],
  ])("test_leave_%s_stillAsks", async (_case, arrange) => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    await loadAppWithDirtyTabs("a");
    arrange();
    await leaveOnFakeClock();
    expect(asks, "已經知道失敗就該馬上問，不是等滿上限").toHaveLength(1);
    await wait(1100);

    expect(asks).toHaveLength(1);
    expect(tauri.destroy).not.toHaveBeenCalled();
    await answerOnFakeClock(0, true);
    expect(tauri.destroy).toHaveBeenCalledOnce();
    warn.mockRestore();
  });

  it("test_leave_restoreNeverCompletes_stopsPollingOnceAsking", async () => {
    await loadAppWithDirtyTabs("a");
    minimize(Infinity);
    await leaveOnFakeClock();
    await wait(1100);
    expect(asks).toHaveLength(1);

    const polled = tauri.isMinimized.mock.calls.length;
    expect(polled).toBeGreaterThan(2); // 上限之前真的有在輪詢
    await wait(1000);
    expect(tauri.isMinimized).toHaveBeenCalledTimes(polled);
  });

  it("test_leave_lateMinimizedAnswer_doesNotRestoreWhileAsking", async () => {
    await loadAppWithDirtyTabs("a");
    let reply!: (value: boolean) => void;
    tauri.isMinimized.mockImplementation(() => new Promise<boolean>((resolve) => { reply = resolve; }));
    await leaveOnFakeClock();
    await wait(1100);
    expect(asks).toHaveLength(1);

    reply(true);
    await wait(1100);
    expect(tauri.unminimize).not.toHaveBeenCalled();
    expect(asks).toHaveLength(1);
  });

  it.each([
    ["menu quit", pressQuit],
    ["close button", pressClose],
  ])("test_leave_thenAgainThrough_%s_whileRestoring_isIgnored", async (_second, leaveAgain) => {
    await loadAppWithDirtyTabs("a");
    minimize(300);
    await leaveOnFakeClock();
    await leaveOnFakeClock(leaveAgain);
    expect(asks).toHaveLength(0);
    await wait(3000);

    expect(tauri.unminimize).toHaveBeenCalledOnce();
    expect(asks).toHaveLength(1);
    expect(tauri.destroy).not.toHaveBeenCalled();
    await answerOnFakeClock(0, true);
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });

  it("test_leave_typingWhileRestoring_savesLatestContent", async () => {
    await loadAppWithDirtyTabs("a");
    minimize(300);
    await leaveOnFakeClock();
    type("a 等待時又改");
    await wait(1100);
    await answerOnFakeClock(0, true);

    expect(tauri.writeTextFile.mock.calls).toEqual([["/tmp/a.md", "a 等待時又改"]]);
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });

  it("test_leave_cleanTabEditedWhileRestoring_isAskedToo", async () => {
    const { file } = await loadAppWithDirtyTabs("a");
    await file.openRecent("/tmp/b.md");
    minimize(300);
    await leaveOnFakeClock();
    type("b 等待時才改");
    await wait(1100);

    await answerOnFakeClock(0, true);
    expect(tauri.destroy).not.toHaveBeenCalled();
    expect(asks, "等待期間才改的 b 沒問到").toHaveLength(2);
    expect(asks[1].message).toContain("b.md");
    await answerOnFakeClock(1, true);
    expect(tauri.writeTextFile.mock.calls).toEqual([["/tmp/a.md", "a 改過"], ["/tmp/b.md", "b 等待時才改"]]);
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });

  it("test_leave_savedWhileRestoring_destroysWithoutAsking", async () => {
    const { file } = await loadAppWithDirtyTabs("a");
    minimize(300);
    await leaveOnFakeClock();
    await file.saveFile();
    await wait(1100);

    expect(asks).toHaveLength(0);
    expect(tauri.destroy).toHaveBeenCalledOnce();
  });
});

describe("window permissions", () => {
  it("test_capability_windowPermissions_areExactlyTheOnesUsed", () => {
    const capability = JSON.parse(readFileSync(join(process.cwd(), "src-tauri/capabilities/default.json"), "utf8"));
    const ids = capability.permissions.map((p: string | { identifier: string }) => (typeof p === "string" ? p : p.identifier));
    // 少 destroy 視窗關不掉；少 unminimize 會退回「照樣詢問」，畫面上看起來就像沒修
    expect(ids.filter((id: string) => id.startsWith("core:window:")).sort()).toEqual([
      "core:window:allow-destroy",
      "core:window:allow-set-title",
      "core:window:allow-unminimize",
    ]);
  });
});
