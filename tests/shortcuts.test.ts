// 快捷鍵浮層：切換語言時會被整個拆掉重建，這裡守的是「拆的時候還在關閉動畫中」。
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

async function loadShortcutsModule() {
  vi.resetModules();
  return await import("../src/shortcuts");
}

function overlays(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>(".shortcuts-overlay"));
}

beforeEach(() => {
  vi.useFakeTimers();
  document.body.innerHTML = `<button id="editor">editor</button>`;
});

afterEach(() => {
  vi.useRealTimers();
});

describe("shortcuts overlay", () => {
  it("test_toggleShortcuts_opensThenCloses", async () => {
    const shortcuts = await loadShortcutsModule();

    shortcuts.toggleShortcuts();
    expect(overlays()).toHaveLength(1);
    expect(overlays()[0].hidden).toBe(false);

    shortcuts.toggleShortcuts(); // jsdom 沒載樣式，動畫時間為 0，立刻隱藏
    expect(overlays()[0].hidden).toBe(true);
  });

  it("test_hideShortcuts_returnsWhetherItClosedSomething", async () => {
    const shortcuts = await loadShortcutsModule();
    expect(shortcuts.hideShortcuts()).toBe(false); // 從沒開過

    shortcuts.toggleShortcuts();
    expect(shortcuts.hideShortcuts()).toBe(true);
    expect(shortcuts.hideShortcuts()).toBe(false); // 已經關了，Escape 要往下傳
  });

  it("test_shortcutsOverlay_backdropClick_closes", async () => {
    const shortcuts = await loadShortcutsModule();
    shortcuts.toggleShortcuts();

    overlays()[0].click();

    expect(overlays()[0].hidden).toBe(true);
  });

  it("test_shortcutsOverlay_clickInsideCard_staysOpen", async () => {
    const shortcuts = await loadShortcutsModule();
    shortcuts.toggleShortcuts();

    overlays()[0].querySelector<HTMLElement>(".shortcuts-card")!.click();
    overlays()[0].querySelector<HTMLElement>("#shortcuts-title")!.click();

    expect(overlays()[0].hidden).toBe(false);
    shortcuts.clearShortcutsOverlay();
  });

  it("test_clearShortcutsOverlay_whileClosing_timerNeverFiresAndReopenWorks", async () => {
    const shortcuts = await loadShortcutsModule();
    shortcuts.toggleShortcuts();
    vi.runAllTimers();
    overlays()[0].style.transitionDuration = "0.15s";
    shortcuts.hideShortcuts();

    shortcuts.clearShortcutsOverlay();

    expect(overlays()).toHaveLength(0);
    expect(() => vi.runAllTimers()).not.toThrow();

    shortcuts.toggleShortcuts();
    vi.runAllTimers();
    expect(overlays()).toHaveLength(1);
    expect(overlays()[0].hidden).toBe(false);
    expect(overlays()[0].classList.contains("visible")).toBe(true);
    shortcuts.clearShortcutsOverlay(); // 焦點鎖掛在 document 上，不收會漏到下一個測試
  });

  it("test_clearShortcutsOverlay_whileOpen_returnsFocus", async () => {
    const shortcuts = await loadShortcutsModule();
    const editor = document.querySelector<HTMLElement>("#editor")!;
    editor.focus();
    shortcuts.toggleShortcuts();
    expect(document.activeElement).not.toBe(editor);

    shortcuts.clearShortcutsOverlay();

    expect(document.activeElement).toBe(editor);
  });
});
