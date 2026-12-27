// Task 4 檔案操作測試（docs/PLAN.md 測試設計）。Tauri IPC 全部 mock，
// file.ts 的 DocState 是模組級單例，每個測試以 resetModules + 動態 import 取得乾淨狀態。
import { beforeEach, describe, expect, it, vi } from "vitest";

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
}));
const recentMocks = vi.hoisted(() => ({
  getRecent: vi.fn(),
  addRecent: vi.fn(),
  removeRecent: vi.fn(),
}));
const coreMocks = vi.hoisted(() => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-dialog", () => dialogMocks);
vi.mock("@tauri-apps/plugin-fs", () => fsMocks);
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => windowMocks,
}));
vi.mock("@tauri-apps/api/core", () => coreMocks);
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
    fsMocks.writeTextFile.mockResolvedValue(undefined);
    editorMocks.getContent.mockReturnValue("改過的內容");

    const file = await loadFileModule();
    await file.openFile();
    file.markDirty(); // 模擬使用者編輯
    expect(file.getActiveTab().dirty).toBe(true);

    const ok = await file.saveFile();

    expect(ok).toBe(true);
    expect(fsMocks.writeTextFile).toHaveBeenCalledWith("/tmp/a.md", "改過的內容");
    expect(file.getActiveTab()).toMatchObject({ path: "/tmp/a.md", dirty: false });
    // 儲存後標題不帶 dirty 標記
    expect(windowMocks.setTitle).toHaveBeenLastCalledWith("a.md");
  });

  it("test_file_save_noPath_delegatesToSaveAs", async () => {
    dialogMocks.save.mockResolvedValue("/tmp/new.md");
    fsMocks.writeTextFile.mockResolvedValue(undefined);
    editorMocks.getContent.mockReturnValue("新文件");

    const file = await loadFileModule();
    const ok = await file.saveFile(); // path 為 null，應委派另存流程

    expect(ok).toBe(true);
    expect(dialogMocks.save).toHaveBeenCalledOnce();
    expect(fsMocks.writeTextFile).toHaveBeenCalledWith("/tmp/new.md", "新文件");
    expect(file.getActiveTab()).toMatchObject({ path: "/tmp/new.md", dirty: false });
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
    fsMocks.writeTextFile.mockReset();
    fsMocks.writeTextFile.mockResolvedValue(undefined);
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
    expect(fsMocks.writeTextFile.mock.calls).toEqual([["/tmp/a.md", "改過的內容"]]);
    expect(file.getTabs().some((x) => x.id === tab.id)).toBe(false);
  });

  it("test_closeTab_dirtyBackgroundTab_saveWritesThatTabsContent", async () => {
    const { file, tab } = await openDirtyTab();
    await file.newFile(); // a.md 退到背景，此後編輯器裡是另一份內容
    editorMocks.getContent.mockReturnValue("前景分頁的內容");
    const foreground = file.getActiveTabId();
    dialogMocks.ask.mockResolvedValueOnce(true);

    expect(await file.closeTab(tab.id)).toBe(true);

    expect(fsMocks.writeTextFile.mock.calls).toEqual([["/tmp/a.md", "改過的內容"]]);
    expect(file.getTabs().map((x) => x.id)).toEqual([foreground]);
  });

  it("test_closeTab_dirty_saveFails_keepsTabDirty", async () => {
    const { file, tab } = await openDirtyTab();
    dialogMocks.ask.mockResolvedValueOnce(true);
    fsMocks.writeTextFile.mockRejectedValue(new Error("disk full"));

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
    expect(fsMocks.writeTextFile).not.toHaveBeenCalled();
    expectTabKept(file, id, null);
  });

  it("test_closeTab_dirty_discardConfirmed_closesWithoutWriting", async () => {
    const { file, tab } = await openDirtyTab();
    dialogMocks.ask.mockResolvedValueOnce(false).mockResolvedValueOnce(true);

    expect(await file.closeTab(tab.id)).toBe(true);

    expect(dialogMocks.ask.mock.calls).toEqual([ASK_SAVE, ASK_DISCARD]);
    expect(fsMocks.writeTextFile).not.toHaveBeenCalled();
    expect(file.getTabs().some((x) => x.id === tab.id)).toBe(false);
  });

  it("test_closeTab_dirty_discardCancelled_keepsTabWithoutWriting", async () => {
    const { file, tab } = await openDirtyTab();
    dialogMocks.ask.mockResolvedValueOnce(false).mockResolvedValueOnce(false);

    expect(await file.closeTab(tab.id)).toBe(false);

    expect(dialogMocks.ask.mock.calls).toEqual([ASK_SAVE, ASK_DISCARD]);
    expect(fsMocks.writeTextFile).not.toHaveBeenCalled();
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
