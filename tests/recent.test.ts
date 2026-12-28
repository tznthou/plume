// Task 6 最近檔案測試（docs/PLAN.md 測試設計）。plugin-store mock 為 in-memory map，
// recent.ts 的 store 是模組級單例，每測試 resetModules + 動態 import 取得乾淨狀態。
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const storeMocks = vi.hoisted(() => {
  const data = new Map<string, unknown>(); // set 只改記憶體
  const disk = new Map<string, unknown>(); // save 才寫進磁碟
  return {
    data,
    disk,
    fakeStore: {
      get: vi.fn((key: string) => Promise.resolve(data.get(key))),
      set: vi.fn((key: string, value: unknown) => {
        data.set(key, value);
        return Promise.resolve();
      }),
      save: vi.fn(() => {
        for (const [key, value] of data) disk.set(key, value);
        return Promise.resolve();
      }),
    },
  };
});

vi.mock("@tauri-apps/plugin-store", () => ({
  load: vi.fn(() => Promise.resolve(storeMocks.fakeStore)),
}));

async function loadRecentModule() {
  vi.resetModules();
  return await import("../src/recent");
}

beforeEach(() => {
  vi.clearAllMocks();
  storeMocks.data.clear();
  storeMocks.disk.clear();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("recent", () => {
  it("test_recent_add_newPath_prependsAndDedupes", async () => {
    const recent = await loadRecentModule();
    await recent.addRecent("/docs/a.md");
    await recent.addRecent("/docs/b.md");
    await recent.addRecent("/docs/a.md"); // 重複開啟 a，應去重並移到最前

    const files = await recent.getRecent();
    expect(files.map((f) => f.path)).toEqual(["/docs/a.md", "/docs/b.md"]);
    expect(storeMocks.fakeStore.save).toHaveBeenCalled(); // 確實持久化
  });

  it("test_recent_add_eleventhItem_dropsOldest", async () => {
    const recent = await loadRecentModule();
    for (let i = 1; i <= 11; i++) {
      await recent.addRecent(`/docs/${i}.md`);
    }

    const files = await recent.getRecent();
    expect(files).toHaveLength(10);
    expect(files[0].path).toBe("/docs/11.md"); // 最新在前
    expect(files.map((f) => f.path)).not.toContain("/docs/1.md"); // 最舊被擠出
  });

  it("test_recent_corruptStore_rebuildsEmptyList", async () => {
    storeMocks.data.set("files", "不是陣列"); // SPEC 錯誤處理：store 損毀重建空清單，靜默
    const recent = await loadRecentModule();
    expect(await recent.getRecent()).toEqual([]);
  });

  it("test_recent_writeFails_warnsAndNextWritePersists", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const recent = await loadRecentModule();
    await recent.addRecent("/docs/a.md");
    storeMocks.fakeStore.save.mockRejectedValueOnce(new Error("disk full"));

    await expect(recent.addRecent("/docs/b.md")).resolves.toBeUndefined();
    storeMocks.fakeStore.save.mockRejectedValueOnce(new Error("disk full"));
    await expect(recent.removeRecent("/docs/a.md")).resolves.toBeUndefined();
    expect(warn).toHaveBeenCalledTimes(2);

    await recent.addRecent("/docs/c.md"); // 磁碟恢復後照常運作
    const saved = storeMocks.disk.get("files") as Array<{ path: string }>;
    expect(saved.map((f) => f.path)).toEqual(["/docs/c.md", "/docs/b.md"]);
    expect(warn).toHaveBeenCalledTimes(2);
    warn.mockRestore();
  });

  it("test_recent_add_reopenedPath_updatesOnlyItsLastOpened", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const recent = await loadRecentModule();
    const addAt = async (time: string, path: string) => {
      vi.setSystemTime(new Date(time));
      await recent.addRecent(path);
    };
    await addAt("2026-01-01T00:00:00.000Z", "/docs/a.md");
    await addAt("2026-01-02T00:00:00.000Z", "/docs/b.md");
    await addAt("2026-01-03T00:00:00.000Z", "/docs/a.md");

    expect(await recent.getRecent()).toEqual([
      { path: "/docs/a.md", lastOpened: "2026-01-03T00:00:00.000Z" },
      { path: "/docs/b.md", lastOpened: "2026-01-02T00:00:00.000Z" },
    ]);
  });

  it("test_recent_remove_existingPath_keepsOthersUntouched", async () => {
    const recent = await loadRecentModule();
    for (const path of ["/docs/a.md", "/docs/b.md", "/docs/c.md"]) await recent.addRecent(path);
    const before = await recent.getRecent();
    expect(before.every((f) => !Number.isNaN(Date.parse(f.lastOpened)))).toBe(true);

    await recent.removeRecent("/docs/b.md");

    expect(await recent.getRecent()).toEqual([before[0], before[2]]);
  });
});
