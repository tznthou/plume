// Task 4 檔案操作測試（docs/PLAN.md 測試設計）。Tauri IPC 全部 mock，
// file.ts 的 DocState 是模組級單例，每個測試以 resetModules + 動態 import 取得乾淨狀態。
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const dialogMocks = vi.hoisted(() => ({
  open: vi.fn(),
  save: vi.fn(),
  ask: vi.fn(),
  message: vi.fn(),
}));
const fsMocks = vi.hoisted(() => ({
  readTextFile: vi.fn(),
  writeTextFile: vi.fn(),
}));
const editorMocks = vi.hoisted(() => ({
  getContent: vi.fn(),
  onChange: vi.fn(),
  getScrollDOM: vi.fn().mockReturnValue({ scrollTop: 0 }),
  getEditorState: vi.fn().mockReturnValue({}),
  restoreEditorState: vi.fn(),
  createEditorState: vi.fn().mockReturnValue({}),
}));
const windowMocks = vi.hoisted(() => ({
  setTitle: vi.fn(),
  onCloseRequested: vi.fn(),
  destroy: vi.fn(),
  isMinimized: vi.fn(async () => false),
  unminimize: vi.fn(),
}));
const recentMocks = vi.hoisted(() => ({
  getRecent: vi.fn(),
  addRecent: vi.fn(),
  removeRecent: vi.fn(),
}));
const coreMocks = vi.hoisted(() => ({
  invoke: vi.fn(),
}));
// 存檔的 command 另外接出來，其餘 command 照舊走 coreMocks.invoke
const saveMocks = vi.hoisted(() => ({
  write: vi.fn(),
}));
const storeMocks = vi.hoisted(() => ({
  load: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-store", () => storeMocks);
vi.mock("@tauri-apps/plugin-dialog", () => dialogMocks);
vi.mock("@tauri-apps/plugin-fs", () => fsMocks);
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => windowMocks,
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: { path: string; contents: string }) =>
    cmd === "save_markdown_file" ? saveMocks.write(args!.path, args!.contents) : coreMocks.invoke(cmd, args),
}));
vi.mock("../src/editor", () => editorMocks);
vi.mock("../src/recent", () => recentMocks);

async function loadFileModule() {
  vi.resetModules();
  return await import("../src/file");
}

beforeEach(() => {
  vi.clearAllMocks();
  editorMocks.getContent.mockReturnValue("");
});

describe("file", () => {
  it("test_file_open_validPath_loadsContentAndSetsPath", async () => {
    dialogMocks.open.mockResolvedValue("/tmp/a.md");
    fsMocks.readTextFile.mockResolvedValue("# 哈囉");

    const file = await loadFileModule();
    await file.openFile();

    expect(editorMocks.createEditorState).toHaveBeenCalledWith("# 哈囉");
    expect(file.getActiveTab()).toMatchObject({ path: "/tmp/a.md", dirty: false });
    expect(windowMocks.setTitle).toHaveBeenCalledWith("a.md");
    expect(recentMocks.addRecent).toHaveBeenCalledWith("/tmp/a.md"); // Task 6：開啟成功記錄
  });

  it("test_file_save_dirtyDoc_writesAndClearsDirty", async () => {
    dialogMocks.open.mockResolvedValue("/tmp/a.md");
    fsMocks.readTextFile.mockResolvedValue("原始內容");
    saveMocks.write.mockResolvedValue(undefined);
    editorMocks.getContent.mockReturnValue("改過的內容");

    const file = await loadFileModule();
    await file.openFile();
    file.markDirty(); // 模擬使用者編輯
    expect(file.getActiveTab().dirty).toBe(true);

    const ok = await file.saveFile();

    expect(ok).toBe(true);
    expect(saveMocks.write).toHaveBeenCalledWith("/tmp/a.md", "改過的內容");
    expect(file.getActiveTab()).toMatchObject({ path: "/tmp/a.md", dirty: false });
    // 儲存後標題不帶 dirty 標記
    expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md");
  });

  it("test_file_save_noPath_delegatesToSaveAs", async () => {
    dialogMocks.save.mockResolvedValue("/tmp/new.md");
    saveMocks.write.mockResolvedValue(undefined);
    editorMocks.getContent.mockReturnValue("新文件");

    const file = await loadFileModule();
    const ok = await file.saveFile(); // path 為 null，應委派另存流程

    expect(ok).toBe(true);
    expect(dialogMocks.save).toHaveBeenCalledOnce();
    expect(saveMocks.write).toHaveBeenCalledWith("/tmp/new.md", "新文件");
    expect(file.getActiveTab()).toMatchObject({ path: "/tmp/new.md", dirty: false });
  });

  it("test_file_save_loneSurrogate_replacedAndEmojiKept", async () => {
    dialogMocks.save.mockResolvedValue("/tmp/new.md");
    saveMocks.write.mockResolvedValue(undefined);
    editorMocks.getContent.mockReturnValue("好😀\uD83D壞\uDE00");

    const file = await loadFileModule();
    expect(await file.saveFile()).toBe(true);

    expect(saveMocks.write).toHaveBeenCalledWith("/tmp/new.md", "好😀\uFFFD壞\uFFFD");
    expect(fsMocks.writeTextFile).not.toHaveBeenCalled(); // 那條路會先清空原檔
    expect(file.getActiveTab().dirty).toBe(false);
  });

  it("test_file_open_readFails_keepsCurrentDoc", async () => {
    dialogMocks.open.mockResolvedValue("/tmp/a.md");
    fsMocks.readTextFile.mockResolvedValue("好文件");

    const file = await loadFileModule();
    await file.openFile();
    expect(editorMocks.restoreEditorState).toHaveBeenCalledTimes(1);

    dialogMocks.open.mockResolvedValue("/tmp/broken.md");
    fsMocks.readTextFile.mockRejectedValue(new Error("EACCES"));
    await file.openFile();

    // SPEC 錯誤處理：不載入、不改變現有編輯內容，非阻斷提示
    expect(editorMocks.restoreEditorState).toHaveBeenCalledTimes(1);
    expect(file.getActiveTab()).toMatchObject({ path: "/tmp/a.md", dirty: false });
    expect(dialogMocks.message).toHaveBeenCalledOnce();
  });

  it("test_recent_open_missingFile_removesEntry", async () => {
    fsMocks.readTextFile.mockRejectedValue(new Error("ENOENT"));

    const file = await loadFileModule();
    await file.openRecent("/tmp/gone.md"); // 最近清單點到已刪除的檔

    // SPEC 錯誤處理：非阻斷提示 + 自動從最近清單移除，現有文件不受影響
    expect(editorMocks.restoreEditorState).not.toHaveBeenCalled();
    expect(file.getActiveTab()).toMatchObject({ path: null, dirty: false });
    expect(dialogMocks.message).toHaveBeenCalledOnce();
    expect(recentMocks.removeRecent).toHaveBeenCalledWith("/tmp/gone.md");
  });

  it("test_file_openExternal_validMd_grantsAndLoads", async () => {
    coreMocks.invoke.mockResolvedValue("/real/dragged.md");
    fsMocks.readTextFile.mockResolvedValue("# 拖曳開啟");

    const file = await loadFileModule();
    await file.openExternal("/tmp/dragged.md");

    expect(coreMocks.invoke).toHaveBeenCalledWith("grant_scope", {
      path: "/tmp/dragged.md",
    });
    expect(editorMocks.createEditorState).toHaveBeenCalledWith("# 拖曳開啟");
    expect(file.getActiveTab()).toMatchObject({ path: "/real/dragged.md", dirty: false });
    expect(recentMocks.addRecent).toHaveBeenCalledWith("/real/dragged.md");
  });

  it("test_file_openExternal_dirty_createsNewTabWithoutPrompting", async () => {
    coreMocks.invoke.mockResolvedValue("/real/new.md");
    fsMocks.readTextFile.mockResolvedValueOnce("原始").mockResolvedValueOnce("# 新檔");
    dialogMocks.open.mockResolvedValue("/tmp/a.md");

    const file = await loadFileModule();
    await file.openFile();
    file.markDirty();

    await file.openExternal("/tmp/new.md");

    // In a multi-tab system, we do NOT prompt to discard changes since we open in a new tab
    expect(dialogMocks.ask).not.toHaveBeenCalled();
    expect(file.getTabs().length).toBe(2);
    expect(file.getActiveTab()).toMatchObject({ path: "/real/new.md", dirty: false });
  });

  it("test_file_openExternal_scopeFails_showsError", async () => {
    coreMocks.invoke.mockRejectedValue(
      new Error("Only .md and .markdown files are allowed"),
    );

    const file = await loadFileModule();
    await file.openExternal("/tmp/bad.txt");

    expect(dialogMocks.message).toHaveBeenCalledOnce();
    expect(fsMocks.readTextFile).not.toHaveBeenCalled();
    expect(editorMocks.restoreEditorState).not.toHaveBeenCalled();
  });

  it("test_file_openExternal_codexKind_firesCodexLoad", async () => {
    coreMocks.invoke.mockResolvedValue("/codex/note.md");
    fsMocks.readTextFile.mockResolvedValue("# 冊內文章");

    const file = await loadFileModule();
    const loadSpy = vi.fn();
    file.onLoad(loadSpy);
    await file.openExternal("/codex/note.md", "codex");

    // 決策 1：冊點檔走 "codex" kind，main 的 onLoad 據此停在當前模式（不切閱）
    expect(loadSpy).toHaveBeenCalledWith("codex");
    expect(editorMocks.createEditorState).toHaveBeenCalledWith("# 冊內文章");
  });

  it("test_file_openExternal_defaultKind_firesOpen", async () => {
    coreMocks.invoke.mockResolvedValue("/real/dragged.md");
    fsMocks.readTextFile.mockResolvedValue("# 拖曳");

    const file = await loadFileModule();
    const loadSpy = vi.fn();
    file.onLoad(loadSpy);
    await file.openExternal("/tmp/dragged.md"); // 不傳 kind → 向後相容

    expect(loadSpy).toHaveBeenCalledWith("open"); // 既有行為不變
  });

  // 分頁快捷鍵（⌘⇧[ / ⌘⇧] / ⌘W）：切換邏輯在 file.ts，選單只負責綁 accelerator
  it("test_tabs_selectAdjacent_atEdges_wrapsAround", async () => {
    const file = await loadFileModule();
    await file.newFile();
    await file.newFile(); // 共 3 個分頁，active 停在最後一個

    const ids = file.getTabs().map((tab) => tab.id);
    expect(ids.length).toBe(3);
    expect(file.getActiveTabId()).toBe(ids[2]);

    await file.selectAdjacentTab(1); // 末端往後 → 環回開頭
    expect(file.getActiveTabId()).toBe(ids[0]);

    await file.selectAdjacentTab(-1); // 開頭往前 → 環回末端
    expect(file.getActiveTabId()).toBe(ids[2]);

    await file.selectAdjacentTab(-1);
    expect(file.getActiveTabId()).toBe(ids[1]);
  });

  it("test_tabs_selectAdjacent_singleTab_isNoOp", async () => {
    const file = await loadFileModule();
    const only = file.getActiveTabId();
    const tabsSpy = vi.fn();
    file.onTabsChange(tabsSpy);

    await file.selectAdjacentTab(1);
    await file.selectAdjacentTab(-1);

    // wrap 回自己 → selectTab 同 id 早退，不重建 EditorState 也不重繪分頁列
    expect(file.getActiveTabId()).toBe(only);
    expect(editorMocks.restoreEditorState).not.toHaveBeenCalled();
    expect(tabsSpy).not.toHaveBeenCalled();
  });

  it("test_tabs_closeActive_cleanTab_activatesNeighborWithoutPrompt", async () => {
    const file = await loadFileModule();
    await file.newFile();
    await file.newFile();
    const ids = file.getTabs().map((tab) => tab.id);

    await file.selectAdjacentTab(-1); // 移到中間那個
    expect(file.getActiveTabId()).toBe(ids[1]);

    const ok = await file.closeTab(file.getActiveTabId()); // ⌘W 的行為

    expect(ok).toBe(true);
    expect(dialogMocks.ask).not.toHaveBeenCalled(); // 乾淨分頁不問未存檔
    expect(file.getTabs().map((tab) => tab.id)).toEqual([ids[0], ids[2]]);
    expect(file.getActiveTabId()).toBe(ids[2]); // 遞補右鄰
  });
});

// closeTab 對有未存變更的分頁：這段出錯就是使用者的內容不見，五條路徑逐條守。
// 第五條「沒有未存變更 → 不問直接關」由上面的
// test_tabs_closeActive_cleanTab_activatesNeighborWithoutPrompt 涵蓋。
describe("closeTab with unsaved changes", () => {
  // 文字、按鈕、順序都是使用者看得到的行為，整包比對
  const ASK_SAVE = [
    "「a.md」有未儲存的變更，要儲存嗎？",
    { title: "未儲存的變更", okLabel: "儲存", cancelLabel: "不儲存" },
  ];
  const ASK_DISCARD = [
    "確定放棄未儲存的變更？",
    { title: "放棄變更", kind: "warning", okLabel: "放棄變更", cancelLabel: "取消" },
  ];

  beforeEach(() => {
    // clearAllMocks 不清 once 佇列，沒用完的答案會流到下一個測試
    dialogMocks.ask.mockReset();
    dialogMocks.save.mockReset();
    saveMocks.write.mockReset();
    saveMocks.write.mockResolvedValue(undefined);
    coreMocks.invoke.mockReset();
  });

  async function openDirtyTab() {
    dialogMocks.open.mockResolvedValue("/tmp/a.md");
    fsMocks.readTextFile.mockResolvedValue("原始內容");
    const file = await loadFileModule();
    await file.openFile();
    file.markDirty();
    editorMocks.getContent.mockReturnValue("改過的內容");
    editorMocks.restoreEditorState.mockClear();
    return { file, tab: file.getActiveTab() };
  }

  function expectTabKept(file: Awaited<ReturnType<typeof loadFileModule>>, id: string, path: string | null) {
    expect(file.getTabs()).toHaveLength(1);
    expect(file.getActiveTab()).toMatchObject({ id, path, dirty: true, content: "改過的內容" });
    expect(editorMocks.restoreEditorState).not.toHaveBeenCalled(); // 編輯器內容沒被換掉
  }

  it("test_closeTab_dirty_saveSucceeds_writesThenCloses", async () => {
    const { file, tab } = await openDirtyTab();
    dialogMocks.ask.mockResolvedValueOnce(true);

    expect(await file.closeTab(tab.id)).toBe(true);

    expect(dialogMocks.ask.mock.calls).toEqual([ASK_SAVE]); // 存成功就不再問放棄
    expect(saveMocks.write.mock.calls).toEqual([["/tmp/a.md", "改過的內容"]]);
    expect(file.getTabs().some((x) => x.id === tab.id)).toBe(false);
  });

  it("test_closeTab_dirtyBackgroundTab_saveWritesThatTabsContent", async () => {
    const { file, tab } = await openDirtyTab();
    await file.newFile(); // a.md 退到背景，此後編輯器裡是另一份內容
    editorMocks.getContent.mockReturnValue("前景分頁的內容");
    const foreground = file.getActiveTabId();
    dialogMocks.ask.mockResolvedValueOnce(true);

    expect(await file.closeTab(tab.id)).toBe(true);

    expect(saveMocks.write.mock.calls).toEqual([["/tmp/a.md", "改過的內容"]]);
    expect(file.getTabs().map((x) => x.id)).toEqual([foreground]);
  });

  it("test_closeTab_dirty_saveFails_keepsTabDirty", async () => {
    const { file, tab } = await openDirtyTab();
    dialogMocks.ask.mockResolvedValueOnce(true);
    saveMocks.write.mockRejectedValue(new Error("disk full"));

    expect(await file.closeTab(tab.id)).toBe(false);

    expect(dialogMocks.ask.mock.calls).toEqual([ASK_SAVE]);
    expect(dialogMocks.message).toHaveBeenCalledOnce(); // 存檔失敗要讓使用者知道
    expectTabKept(file, tab.id, "/tmp/a.md");
  });

  it("test_closeTab_dirtyUntitled_saveDialogCancelled_keepsTabDirty", async () => {
    const file = await loadFileModule();
    file.markDirty();
    editorMocks.getContent.mockReturnValue("改過的內容");
    const id = file.getActiveTabId();
    dialogMocks.ask.mockResolvedValueOnce(true);
    dialogMocks.save.mockResolvedValue(null); // 選了儲存，但在選位置時取消

    expect(await file.closeTab(id)).toBe(false);

    expect(dialogMocks.save).toHaveBeenCalledOnce();
    expect(saveMocks.write).not.toHaveBeenCalled();
    expectTabKept(file, id, null);
  });

  it("test_closeTab_dirty_discardConfirmed_closesWithoutWriting", async () => {
    const { file, tab } = await openDirtyTab();
    dialogMocks.ask.mockResolvedValueOnce(false).mockResolvedValueOnce(true);

    expect(await file.closeTab(tab.id)).toBe(true);

    expect(dialogMocks.ask.mock.calls).toEqual([ASK_SAVE, ASK_DISCARD]);
    expect(saveMocks.write).not.toHaveBeenCalled();
    expect(file.getTabs().some((x) => x.id === tab.id)).toBe(false);
  });

  it("test_closeTab_dirty_discardCancelled_keepsTabWithoutWriting", async () => {
    const { file, tab } = await openDirtyTab();
    dialogMocks.ask.mockResolvedValueOnce(false).mockResolvedValueOnce(false);

    expect(await file.closeTab(tab.id)).toBe(false);

    expect(dialogMocks.ask.mock.calls).toEqual([ASK_SAVE, ASK_DISCARD]);
    expect(saveMocks.write).not.toHaveBeenCalled();
    expectTabKept(file, tab.id, "/tmp/a.md");
  });

  // 對話框開著時使用者還能動分頁列，await 之前取的位置回來時可能已經不對。
  // 開三個檔，指定的那個有未存變更；回傳時 c.md 在前景
  async function openThreeTabs(dirtyPath: string) {
    const file = await loadFileModule();
    for (const path of ["/tmp/a.md", "/tmp/b.md", "/tmp/c.md"]) {
      dialogMocks.open.mockResolvedValue(path);
      fsMocks.readTextFile.mockResolvedValue(`${path} 的內容`);
      await file.openFile();
      editorMocks.getContent.mockReturnValue(`${path} 的內容`);
      if (path === dirtyPath) file.markDirty();
    }
    editorMocks.restoreEditorState.mockClear();
    return { file, target: file.getTabs().find((x) => x.path === dirtyPath)! };
  }

  // 第一個對話框停在畫面上，由測試決定何時回答
  function holdNextAsk(): (answer: boolean) => void {
    let answer!: (value: boolean) => void;
    dialogMocks.ask.mockReturnValueOnce(new Promise<boolean>((resolve) => { answer = resolve; }));
    return answer;
  }

  it("test_closeTab_sameTabClosedWhilePromptOpen_firstReturnsFalseAndKeepsOthers", async () => {
    const { file, target } = await openThreeTabs("/tmp/a.md");
    const others = file.getTabs().filter((x) => x.id !== target.id).map((x) => ({ ...x }));
    expect(others).toHaveLength(2);

    const answerFirst = holdNextAsk();
    const first = file.closeTab(target.id);
    dialogMocks.ask.mockResolvedValueOnce(false).mockResolvedValueOnce(true); // 第二次：不儲存 → 放棄變更
    expect(await file.closeTab(target.id)).toBe(true);

    dialogMocks.ask.mockResolvedValueOnce(true); // 第一次接著也選放棄變更
    answerFirst(false);

    expect(await first).toBe(false);
    expect(file.getTabs()).toEqual(others);
    expect(editorMocks.restoreEditorState).not.toHaveBeenCalled(); // 前景的編輯器內容沒被換掉
  });

  it("test_closeTab_earlierTabClosedWhilePromptOpen_removesTheRequestedTab", async () => {
    const { file, target } = await openThreeTabs("/tmp/b.md");
    const [front, , last] = file.getTabs();

    const answer = holdNextAsk();
    const closing = file.closeTab(target.id);
    expect(await file.closeTab(front.id)).toBe(true); // b.md 往前移一格

    dialogMocks.ask.mockResolvedValueOnce(true);
    answer(false);

    expect(await closing).toBe(true);
    expect(file.getTabs().map((x) => x.id)).toEqual([last.id]);
  });
});

// 存檔與關閉途中使用者仍能打字、切分頁、關分頁。寫檔與對話框都由測試決定何時結束，
// 編輯器換成有狀態的替身，才分得出每個分頁各自的內容。
describe("edits and tab changes while saving or closing", () => {
  type FileModule = Awaited<ReturnType<typeof loadFileModule>>;
  interface Deferred<T> { promise: Promise<T>; resolve: (value: T) => void }

  let doc = { text: "" };
  let asks: Array<{ message: string; answer: (value: boolean) => void }> = [];

  function defer<T = void>(): Deferred<T> {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((r) => { resolve = r; });
    return { promise, resolve };
  }

  const flush = () => new Promise<void>((resolve) => setTimeout(resolve));

  beforeEach(() => {
    doc = { text: "" };
    asks = [];
    editorMocks.getContent.mockImplementation(() => doc.text);
    editorMocks.getEditorState.mockImplementation(() => doc);
    editorMocks.createEditorState.mockImplementation((text: string) => ({ text }));
    editorMocks.restoreEditorState.mockImplementation((state: { text: string }) => { doc = state; });
    for (const mock of [
      dialogMocks.ask, dialogMocks.save, dialogMocks.open, dialogMocks.message, fsMocks.readTextFile, saveMocks.write,
      coreMocks.invoke, recentMocks.addRecent, windowMocks.setTitle, windowMocks.destroy,
    ]) mock.mockReset();
    fsMocks.readTextFile.mockImplementation(async (path: string) => `${path} 原文`);
    dialogMocks.ask.mockImplementation((message: string) => {
      const { promise, resolve } = defer<boolean>();
      asks.push({ message, answer: resolve });
      return promise;
    });
  });

  afterEach(() => {
    editorMocks.getEditorState.mockReset().mockReturnValue({});
    editorMocks.createEditorState.mockReset().mockReturnValue({});
    editorMocks.restoreEditorState.mockReset();
  });

  function type(file: FileModule, text: string) {
    doc = { text };
    file.markDirty();
  }

  async function answer(index: number, value: boolean) {
    asks[index].answer(value);
    await flush();
  }

  async function openTabs(...names: string[]) {
    const file = await loadFileModule();
    for (const name of names) await file.openRecent(`/tmp/${name}.md`);
    return { file, tabs: [...file.getTabs()] };
  }

  async function openDirtyTabs(...names: string[]) {
    const { file, tabs } = await openTabs(...names);
    for (const [i, name] of names.entries()) {
      await file.selectTab(tabs[i].id);
      type(file, `${name} 改過`);
    }
    return { file, tabs };
  }

  async function windowCloser(file: FileModule) {
    await file.initFileModule();
    const handler = windowMocks.onCloseRequested.mock.calls.at(-1)![0];
    return async () => {
      const event = { preventDefault: vi.fn() };
      const done: Promise<unknown> = handler(event).then(() => null, (e: unknown) => e);
      await flush();
      return { event, done };
    };
  }

  const written = () => saveMocks.write.mock.calls;

  describe("save", () => {
    it("test_save_editedDuringWrite_staysDirty", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a");
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise);

      const saving = file.saveFile();
      await flush();
      type(file, "a 又改了");
      write.resolve();

      expect(await saving).toBe(true);
      expect(written()).toEqual([["/tmp/a.md", "a 改過"]]);
      expect(a.dirty).toBe(true);
      expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md ●");
      expect(recentMocks.addRecent).toHaveBeenCalledTimes(1); // 只有開檔那次：已有路徑的存檔不重記
    });

    it("test_save_editedDuringGrantScope_staysDirty", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a");
      const grant = defer();
      coreMocks.invoke.mockReturnValueOnce(grant.promise);

      const saving = file.saveFile();
      await flush();
      type(file, "a 又改了");
      grant.resolve();

      expect(await saving).toBe(true);
      expect(a.dirty).toBe(true);
      expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md ●");
    });

    it("test_save_cleanTabEditedDuringWrite_becomesDirty", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise);

      const saving = file.saveFile();
      await flush();
      type(file, "a 又改了");
      write.resolve();

      expect(await saving).toBe(true);
      expect(a.dirty).toBe(true);
      expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md ●");
    });

    it("test_saveAs_editedDuringWrite_updatesPathAndStaysDirty", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a");
      dialogMocks.save.mockResolvedValue("/tmp/copy.md");
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise);

      const saving = file.saveAs();
      await flush();
      type(file, "a 又改了");
      write.resolve();

      expect(await saving).toBe(true);
      expect(written()).toEqual([["/tmp/copy.md", "a 改過"]]);
      expect(a).toMatchObject({ path: "/tmp/copy.md", dirty: true });
      expect(windowMocks.setTitle).toHaveBeenLastCalledWith("copy.md ●");
      expect(recentMocks.addRecent).toHaveBeenLastCalledWith("/tmp/copy.md");
    });

    it("test_save_editedThenSwitchedAwayDuringWrite_savedTabStaysDirty", async () => {
      const { file, tabs: [a, b] } = await openTabs("a", "b");
      await file.selectTab(a.id);
      type(file, "a 改過");
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise);

      const saving = file.saveFile();
      await flush();
      type(file, "a 又改了");
      await file.selectTab(b.id);
      write.resolve();

      expect(await saving).toBe(true);
      expect(a.dirty).toBe(true);
      expect(b.dirty).toBe(false);
    });

    it("test_save_switchedAwayWithoutEditDuringWrite_clearsDirty", async () => {
      const { file, tabs: [a, b] } = await openTabs("a", "b");
      await file.selectTab(a.id);
      type(file, "a 改過");
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise);

      const saving = file.saveFile();
      await flush();
      await file.selectTab(b.id);
      write.resolve();

      expect(await saving).toBe(true);
      expect(a.dirty).toBe(false); // 前景是 b，不能拿 b 的內容來比
    });

    it("test_save_editedWhileTitleUpdates_dirtyIndicatorStaysOn", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a");
      const dirtySpy = vi.fn();
      file.onDirtyChange(dirtySpy);
      const title = defer();
      windowMocks.setTitle.mockReturnValueOnce(title.promise);

      const saving = file.saveFile();
      await flush();
      type(file, "a 又改了");
      title.resolve();

      expect(await saving).toBe(true);
      expect(a.dirty).toBe(true);
      expect(dirtySpy).toHaveBeenLastCalledWith(true);
    });

    it("test_saveAs_tabClosedWhilePickingLocation_doesNotWrite", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a", "b");
      await file.selectTab(a.id);
      const picked = defer<string>();
      dialogMocks.save.mockReturnValueOnce(picked.promise);

      const saving = file.saveAs();
      const closing = file.closeTab(a.id);
      await answer(0, false);
      await answer(1, true);
      expect(await closing).toBe(true);
      picked.resolve("/tmp/copy.md");

      expect(await saving).toBe(false);
      expect(written()).toEqual([]);
    });
  });

  // 後端退回直接寫入時會先清空原檔，寫失敗時磁碟上的內容可能已經不完整
  describe("save failure", () => {
    const diskFull = () => saveMocks.write.mockRejectedValueOnce(new Error("disk full"));

    it("test_saveFails_cleanTabOwnPath_becomesDirtyBeforeMessage", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      const dirtySpy = vi.fn();
      const tabsSpy = vi.fn();
      file.onDirtyChange(dirtySpy);
      file.onTabsChange(() => tabsSpy(a.dirty));
      recentMocks.addRecent.mockClear();
      diskFull();
      // 在訊息跳出的當下拍照：事後才檢查的話，先跳訊息再標未存也會過
      const atMessage: unknown[] = [];
      dialogMocks.message.mockImplementation(async () => {
        atMessage.push({
          dirty: a.dirty,
          title: windowMocks.setTitle.mock.lastCall,
          indicator: dirtySpy.mock.lastCall,
          tabBar: tabsSpy.mock.lastCall,
        });
      });

      expect(await file.saveFile()).toBe(false);

      expect(atMessage).toEqual([{ dirty: true, title: ["a.md ●"], indicator: [true], tabBar: [true] }]);
      expect(a).toMatchObject({ path: "/tmp/a.md", dirty: true });
      expect(recentMocks.addRecent).not.toHaveBeenCalled();
    });

    it("test_saveFails_cleanTab_closingTabAndWindowAskFirst", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      const close = await windowCloser(file);
      diskFull();
      await file.saveFile();

      const closingTab = file.closeTab(a.id);
      await flush();
      expect(asks).toHaveLength(1);
      await answer(0, false);
      await answer(1, false);
      expect(await closingTab).toBe(false);

      const { event } = await close();
      expect(event.preventDefault).toHaveBeenCalledOnce();
      expect(asks).toHaveLength(3);
    });

    it("test_saveFails_titleUpdateAlsoFails_stillShowsMessage", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      diskFull();
      windowMocks.setTitle.mockRejectedValueOnce(new Error("title failed"));

      expect(await file.saveFile()).toBe(false);

      expect(a.dirty).toBe(true);
      expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md ●"); // 真的試過更新標題
      expect(dialogMocks.message).toHaveBeenCalledOnce();
      expect(dialogMocks.message.mock.calls[0][0]).toContain("disk full");
    });

    it("test_saveFails_titleUpdateNeverFinishes_stillShowsMessage", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      diskFull();
      windowMocks.setTitle.mockReturnValueOnce(defer().promise);

      const saving = file.saveFile();
      await flush();

      expect(a.dirty).toBe(true);
      expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md ●"); // 真的試過更新標題
      expect(dialogMocks.message).toHaveBeenCalledOnce();
      expect(await saving).toBe(false);
    });

    it("test_saveFails_switchedAwayDuringWrite_marksOnlySavedTab", async () => {
      const { file, tabs: [a, b] } = await openTabs("a", "b");
      await file.selectTab(a.id);
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise.then(() => { throw new Error("disk full"); }));

      const saving = file.saveFile();
      await file.selectTab(b.id);
      const dirtySpy = vi.fn();
      const tabsSpy = vi.fn();
      file.onDirtyChange(dirtySpy);
      file.onTabsChange(() => tabsSpy(a.dirty));
      windowMocks.setTitle.mockClear();
      write.resolve();

      expect(await saving).toBe(false);
      expect(a.dirty).toBe(true);
      expect(b.dirty).toBe(false);
      expect(windowMocks.setTitle).not.toHaveBeenCalled();
      expect(dirtySpy).not.toHaveBeenCalled();
      expect(tabsSpy.mock.calls).toEqual([[true]]); // 背景分頁的未存標記靠這次通知重繪
    });

    it("test_saveAsFails_otherPath_keepsDirtyStateAsIs", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      dialogMocks.save.mockResolvedValue("/tmp/copy.md");
      recentMocks.addRecent.mockClear();

      diskFull();
      expect(await file.saveAs()).toBe(false);
      expect(a).toMatchObject({ path: "/tmp/a.md", dirty: false }); // 原檔沒被動到

      type(file, "a 改過");
      diskFull();
      expect(await file.saveAs()).toBe(false);
      expect(a).toMatchObject({ path: "/tmp/a.md", dirty: true });
      expect(recentMocks.addRecent).not.toHaveBeenCalled();
    });

    it.each(["saveFile", "saveAs"] as const)("test_%sFails_blankUntitled_staysClean", async (action) => {
      const file = await loadFileModule();
      const [tab] = file.getTabs();
      dialogMocks.save.mockResolvedValue("/tmp/new.md");
      diskFull();

      expect(await file[action]()).toBe(false);

      expect(dialogMocks.message).toHaveBeenCalledOnce();
      expect(tab).toMatchObject({ path: null, dirty: false }); // 沒有原檔可弄壞，也沒有內容可丟
      expect(windowMocks.setTitle).not.toHaveBeenCalled();
    });

    it("test_saveAsFails_ownPath_becomesDirty", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      dialogMocks.save.mockResolvedValue("/tmp/a.md");
      diskFull();

      expect(await file.saveAs()).toBe(false);
      expect(a.dirty).toBe(true);
    });

    const shownMessages = () => dialogMocks.message.mock.calls.map(([text]) => text);
    const HINT = "原檔可能已損壞，請先另存。";

    // 後端的 SaveError：原檔有沒有被動到，只有後端知道
    const backendFails = (originalDamaged: boolean) =>
      saveMocks.write.mockRejectedValueOnce({ message: "disk full", originalDamaged });

    it.each(["saveFile", "saveAs"] as const)("test_%sFails_originalDamaged_messageWarnsFileMayBeDamaged", async (action) => {
      const { file, tabs: [a] } = await openTabs("a");
      dialogMocks.save.mockResolvedValue("/tmp/a.md");
      backendFails(true);

      expect(await file[action]()).toBe(false);
      expect(shownMessages()).toEqual([`儲存失敗：disk full\n\n${HINT}`]);
      expect(a.dirty).toBe(true);
    });

    it.each(["saveFile", "saveAs"] as const)("test_%sFails_originalIntact_marksDirtyWithoutDamageHint", async (action) => {
      const { file, tabs: [a] } = await openTabs("a");
      dialogMocks.save.mockResolvedValue("/tmp/a.md");
      backendFails(false);

      expect(await file[action]()).toBe(false);
      expect(shownMessages()).toEqual(["儲存失敗：disk full"]);
      expect(a.dirty).toBe(true); // 原檔沒事，但這次的內容沒存進去
    });

    it("test_saveFails_beforeBackendRuns_messageHasNoDamageHint", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      saveMocks.write.mockRejectedValueOnce("invalid args"); // Tauri 自己擋下時給的是字串

      expect(await file.saveFile()).toBe(false);
      expect(shownMessages()).toEqual(["儲存失敗：invalid args"]);
      expect(a.dirty).toBe(true);
    });

    // 原檔沒被動到，或檔案其實已經寫好：叫人另存只會嚇到人
    it("test_saveAsFails_otherPath_messageHasNoDamageHint", async () => {
      const { file } = await openTabs("a");
      dialogMocks.save.mockResolvedValue("/tmp/copy.md");
      diskFull();

      expect(await file.saveAs()).toBe(false);
      expect(shownMessages()).toEqual(["儲存失敗：Error: disk full"]);
    });

    it.each(["saveFile", "saveAs"] as const)("test_%sFails_untitled_messageHasNoDamageHint", async (action) => {
      const file = await loadFileModule();
      type(file, "新文件");
      dialogMocks.save.mockResolvedValue("/tmp/new.md");
      diskFull();

      expect(await file[action]()).toBe(false);
      expect(shownMessages()).toEqual(["儲存失敗：Error: disk full"]);
    });

    it("test_save_writtenButTitleUpdateFails_messageHasNoDamageHint", async () => {
      const { file } = await openTabs("a");
      windowMocks.setTitle.mockRejectedValueOnce(new Error("title failed"));

      await file.saveFile();
      expect(written()).toHaveLength(1);
      expect(shownMessages()).toEqual(["儲存失敗：Error: title failed"]);
    });

    it("test_saveAs_pathCollision_messageHasNoDamageHint", async () => {
      const { file } = await openTabs("a", "b");
      dialogMocks.save.mockResolvedValue("/tmp/a.md"); // 前景是 b

      expect(await file.saveAs()).toBe(false);
      expect(written()).toEqual([]);
      expect(shownMessages()).toHaveLength(1);
      expect(shownMessages()[0]).toContain("a.md");
      expect(shownMessages()[0]).not.toContain(HINT);
    });

    it("test_saveSucceeds_afterFailure_clearsDirty", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      diskFull();
      await file.saveFile();
      expect(a.dirty).toBe(true);

      expect(await file.saveFile()).toBe(true);
      expect(a.dirty).toBe(false);
      expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md");
    });

    it("test_save_writtenButTitleUpdateFails_isNotMarkedDirty", async () => {
      const { file, tabs: [a] } = await openTabs("a");
      windowMocks.setTitle.mockRejectedValueOnce(new Error("title failed"));

      await file.saveFile();

      expect(written()).toHaveLength(1);
      expect(a.dirty).toBe(false); // 檔案已寫好，不是寫檔失敗
    });
  });

  describe("closeTab", () => {
    it("test_closeTab_editedDuringWrite_keepsTabAndAsksAgain", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a");
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise);

      const closing = file.closeTab(a.id);
      await answer(0, true);
      type(file, "a 又改了");
      write.resolve();

      expect(await closing).toBe(false);
      expect(file.getTabs()).toEqual([a]);
      expect(a.dirty).toBe(true);

      const again = file.closeTab(a.id);
      await flush();
      expect(asks).toHaveLength(2);
      await answer(1, true);
      expect(await again).toBe(true);
      expect(written()).toEqual([["/tmp/a.md", "a 改過"], ["/tmp/a.md", "a 又改了"]]);
    });

    it("test_closeTab_untitledEditedWhileRecordingRecent_keepsTab", async () => {
      const file = await loadFileModule();
      const [tab] = file.getTabs();
      type(file, "新文件");
      dialogMocks.save.mockResolvedValue("/tmp/new.md");
      const recent = defer();
      recentMocks.addRecent.mockReturnValueOnce(recent.promise);

      const closing = file.closeTab(tab.id);
      await answer(0, true);
      expect(written()).toEqual([["/tmp/new.md", "新文件"]]);
      type(file, "新文件又改了");
      recent.resolve();

      expect(await closing).toBe(false);
      expect(file.getTabs()).toEqual([tab]);
      expect(tab).toMatchObject({ path: "/tmp/new.md", dirty: true });
    });

    it("test_closeTab_alreadyClosedByOtherPrompt_saveDoesNotWrite", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a");
      const first = file.closeTab(a.id);
      const second = file.closeTab(a.id);
      await answer(1, false);
      await answer(2, true);
      expect(await second).toBe(true);

      await answer(0, true);

      expect(await first).toBe(false);
      expect(written()).toEqual([]);
    });

    it("test_closeTab_untitledAlreadyClosed_doesNotOpenSaveDialog", async () => {
      const file = await loadFileModule();
      const [tab] = file.getTabs();
      type(file, "新文件");
      dialogMocks.save.mockResolvedValue("/tmp/new.md");
      const first = file.closeTab(tab.id);
      const second = file.closeTab(tab.id);
      await answer(1, false);
      await answer(2, true);
      expect(await second).toBe(true);

      await answer(0, true);

      expect(await first).toBe(false);
      expect(dialogMocks.save).not.toHaveBeenCalled();
      expect(written()).toEqual([]);
    });

    it("test_closeTab_untitledClosedWhilePickingLocation_doesNotWrite", async () => {
      const file = await loadFileModule();
      const [tab] = file.getTabs();
      type(file, "新文件");
      const picked = defer<string>();
      dialogMocks.save.mockReturnValueOnce(picked.promise);
      const first = file.closeTab(tab.id);
      await answer(0, true);
      const second = file.closeTab(tab.id);
      await answer(1, false);
      await answer(2, true);
      expect(await second).toBe(true);

      picked.resolve("/tmp/new.md");

      expect(await first).toBe(false);
      expect(written()).toEqual([]);
    });
  });

  it("test_selectTab_unknownId_changesNothing", async () => {
    const { file, tabs: [, b] } = await openDirtyTabs("a", "b");
    const before = doc;
    const snapshot = structuredClone(file.getTabs());
    editorMocks.restoreEditorState.mockClear();

    await file.selectTab("不存在");

    expect(file.getActiveTabId()).toBe(b.id);
    expect(doc).toBe(before);
    expect(editorMocks.restoreEditorState).not.toHaveBeenCalled();
    expect(file.getTabs()).toEqual(snapshot);
  });

  describe("window close", () => {
    // Tauri 在 handler 結束後，沒被 preventDefault 就會自動 destroy
    it("test_windowClose_dirtyTab_preventsAutomaticDestroy", async () => {
      const { file } = await openDirtyTabs("a");
      const close = await windowCloser(file);
      const { event, done } = await close();

      expect(event.preventDefault).toHaveBeenCalledOnce();
      await answer(0, false);
      await answer(1, false);
      expect(await done).toBeNull();
      expect(windowMocks.destroy).not.toHaveBeenCalled();
    });

    it("test_windowClose_noDirtyTabs_letsWindowCloseItself", async () => {
      const { file } = await openTabs("a", "b");
      const close = await windowCloser(file);
      const { event, done } = await close();

      expect(await done).toBeNull();
      expect(event.preventDefault).not.toHaveBeenCalled();
      expect(asks).toHaveLength(0);
    });

    it("test_windowClose_editedDuringWrite_stopsAndAsksAgain", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a", "b");
      const close = await windowCloser(file);
      const write = defer();
      saveMocks.write.mockReturnValueOnce(write.promise);

      const { done } = await close();
      await answer(0, true);
      type(file, "a 又改了");
      write.resolve();
      await flush();

      expect(asks).toHaveLength(1); // 不再問 b
      expect(await done).toBeNull();
      expect(windowMocks.destroy).not.toHaveBeenCalled();
      expect(a.dirty).toBe(true);

      await close();
      expect(asks).toHaveLength(2);
      expect(asks[1].message).toContain("a.md");
    });

    it("test_windowClose_savedTabEditedWhileAskingNext_doesNotDestroy", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a", "b");
      const close = await windowCloser(file);
      const { done } = await close();
      await answer(0, true);
      await file.selectTab(a.id);
      type(file, "a 又改了");
      await answer(1, true);

      expect(await done).toBeNull();
      expect(windowMocks.destroy).not.toHaveBeenCalled();
      expect(a.dirty).toBe(true);
      expect(written()).toEqual([["/tmp/a.md", "a 改過"], ["/tmp/b.md", "b 改過"]]);
    });

    it("test_windowClose_cleanTabEditedWhileAsking_doesNotDestroy", async () => {
      const { file, tabs: [a, b] } = await openTabs("a", "b");
      await file.selectTab(a.id);
      type(file, "a 改過");
      const close = await windowCloser(file);
      const { done } = await close();
      await file.selectTab(b.id);
      type(file, "b 改過");
      await answer(0, true);

      expect(await done).toBeNull();
      expect(windowMocks.destroy).not.toHaveBeenCalled();
    });

    it("test_windowClose_newTabEditedWhileAsking_doesNotDestroy", async () => {
      const { file } = await openDirtyTabs("a");
      const close = await windowCloser(file);
      const { done } = await close();
      await file.newFile();
      type(file, "新文件");
      await answer(0, true);

      expect(await done).toBeNull();
      expect(windowMocks.destroy).not.toHaveBeenCalled();
    });

    it("test_windowClose_discardedTabUnchanged_destroys", async () => {
      const { file } = await openDirtyTabs("a", "b");
      const close = await windowCloser(file);
      const { done } = await close();
      await answer(0, false);
      await answer(1, true); // 放棄 a
      await answer(2, true); // 儲存 b

      expect(await done).toBeNull();
      expect(written()).toEqual([["/tmp/b.md", "b 改過"]]);
      expect(windowMocks.destroy).toHaveBeenCalledOnce();
    });

    it("test_windowClose_discardedTabEditedAgain_doesNotDestroy", async () => {
      const { file, tabs: [a] } = await openDirtyTabs("a", "b");
      const close = await windowCloser(file);
      const { done } = await close();
      await answer(0, false);
      await answer(1, true); // 放棄 a
      await file.selectTab(a.id);
      type(file, "a 又改了");
      await answer(2, true); // 儲存 b

      expect(await done).toBeNull();
      expect(windowMocks.destroy).not.toHaveBeenCalled();
    });

    it("test_windowClose_laterTabClosedWhileAsking_skipsItAndDestroys", async () => {
      const { file, tabs: [, b] } = await openDirtyTabs("a", "b", "c");
      const close = await windowCloser(file);
      const { done } = await close();
      const closingB = file.closeTab(b.id);
      await answer(1, false);
      await answer(2, true);
      expect(await closingB).toBe(true);

      await answer(0, true); // 回頭存 a
      expect(asks).toHaveLength(4);
      expect(asks[3].message).toContain("c.md"); // 跳過 b，直接問 c
      await answer(3, true);

      expect(await done).toBeNull();
      expect(written()).toEqual([["/tmp/a.md", "a 改過"], ["/tmp/c.md", "c 改過"]]);
      expect(windowMocks.destroy).toHaveBeenCalledOnce();
    });

    it("test_windowClose_requestedAgainWhileAsking_isBlockedWithoutSecondRound", async () => {
      const { file } = await openDirtyTabs("a");
      const close = await windowCloser(file);
      const first = await close();
      const second = await close();

      expect(second.event.preventDefault).toHaveBeenCalledOnce();
      expect(asks).toHaveLength(1);

      await answer(0, true);
      expect(await first.done).toBeNull();
      expect(windowMocks.destroy).toHaveBeenCalledOnce();

      type(file, "a 又改了"); // 成功結束後同樣能再關一次
      await close();
      expect(asks).toHaveLength(2);
    });

    it("test_windowClose_afterCancelOrError_canBeRequestedAgain", async () => {
      const { file } = await openDirtyTabs("a");
      const close = await windowCloser(file);
      const cancelled = await close();
      await answer(0, false);
      await answer(1, false); // 不放棄 = 取消關窗
      expect(await cancelled.done).toBeNull();

      dialogMocks.ask.mockRejectedValueOnce(new Error("dialog failed"));
      const failed = await close();
      expect(await failed.done).toEqual(new Error("dialog failed"));

      const last = await close();
      expect(asks).toHaveLength(3);
      await answer(2, true);
      expect(await last.done).toBeNull();
      expect(windowMocks.destroy).toHaveBeenCalledOnce();
    });
  });

  // 走真的 recent.ts，只讓底下的 plugin-store 失敗
  describe.each([
    ["load", () => storeMocks.load.mockRejectedValue(new Error("store broken"))],
    ["set", () => storeMocks.load.mockResolvedValue({
      get: async () => [], set: async () => { throw new Error("store broken"); }, save: async () => {},
    })],
    ["save", () => storeMocks.load.mockResolvedValue({
      get: async () => [], set: async () => {}, save: async () => { throw new Error("store broken"); },
    })],
  ])("recent list %s fails", (_stage, breakStore) => {
    let warn: ReturnType<typeof vi.spyOn>;

    beforeEach(() => {
      vi.doUnmock("../src/recent");
      breakStore();
      warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    });

    afterEach(() => {
      vi.doMock("../src/recent", () => recentMocks);
      storeMocks.load.mockReset();
      warn.mockRestore();
    });

    function expectOnlyWarned() {
      expect(dialogMocks.message).not.toHaveBeenCalled();
      expect(warn).toHaveBeenCalledOnce();
    }

    async function openUntitled() {
      const file = await loadFileModule();
      type(file, "新文件");
      dialogMocks.save.mockResolvedValue("/tmp/new.md");
      return { file, tab: file.getActiveTab() };
    }

    it("test_recentBroken_save_succeeds", async () => {
      const { file, tab } = await openUntitled();
      expect(await file.saveFile()).toBe(true);
      expect(tab).toMatchObject({ path: "/tmp/new.md", dirty: false });
      expectOnlyWarned();
    });

    it("test_recentBroken_saveAs_succeedsAndNotifies", async () => {
      const { file, tab } = await openUntitled();
      const tabsSpy = vi.fn();
      file.onTabsChange(tabsSpy);
      expect(await file.saveAs()).toBe(true);
      expect(tab).toMatchObject({ path: "/tmp/new.md", dirty: false });
      expect(tabsSpy).toHaveBeenCalledTimes(2); // 寫檔後一次、記錄清單後一次，與正常時相同
      expectOnlyWarned();
    });

    it("test_recentBroken_closeTab_closes", async () => {
      const { file, tab } = await openUntitled();
      const closing = file.closeTab(tab.id);
      await answer(0, true);
      expect(await closing).toBe(true);
      expect(file.getTabs()).not.toContain(tab);
      expectOnlyWarned();
    });

    it("test_recentBroken_windowClose_destroys", async () => {
      const { file } = await openUntitled();
      const close = await windowCloser(file);
      const { done } = await close();
      await answer(0, true);
      expect(await done).toBeNull();
      expect(windowMocks.destroy).toHaveBeenCalledOnce();
      expectOnlyWarned();
    });

    it("test_recentBroken_open_loadsAndNotifies", async () => {
      const file = await loadFileModule();
      const loadSpy = vi.fn();
      const tabsSpy = vi.fn();
      file.onLoad(loadSpy);
      file.onTabsChange(tabsSpy);

      // 第一個檔載進空白分頁、第二個開新分頁，兩條路徑都要走完
      for (const [i, path] of ["/tmp/a.md", "/tmp/b.md"].entries()) {
        warn.mockClear();
        await file.openRecent(path);
        expect(file.getActiveTab().path).toBe(path);
        expect(file.getTabs()).toHaveLength(i + 1);
        expect(loadSpy.mock.calls).toEqual(Array(i + 1).fill(["open"]));
        expect(tabsSpy).toHaveBeenCalledTimes(i + 1);
        expectOnlyWarned();
      }
    });

    it("test_recentBroken_openUnreadableFile_showsOpenErrorOnce", async () => {
      const file = await loadFileModule();
      fsMocks.readTextFile.mockRejectedValue(new Error("ENOENT"));

      await expect(file.openRecent("/tmp/gone.md")).resolves.toBeUndefined();

      expect(dialogMocks.message).toHaveBeenCalledOnce();
      expect(dialogMocks.message.mock.calls[0][0]).toContain("ENOENT");
      expect(warn).toHaveBeenCalledOnce();
    });
  });
});
