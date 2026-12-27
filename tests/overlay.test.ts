// 設定面板與快捷鍵浮層共用的開關流程。動畫用 inline 的 transition-duration 加假計時器模擬，
// jsdom 不會真的跑 transition，transitionend 由測試自己送。
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createOverlay, type Overlay } from "../src/overlay";

const DURATION_MS = 150;
const FALLBACK_MS = DURATION_MS + 100;

let current: Overlay | null = null;

function setup(transitionDuration = `${DURATION_MS / 1000}s`) {
  document.body.innerHTML = `
    <button id="editor">editor</button>
    <button id="other">other</button>
    <div id="overlay" hidden><div class="card" tabindex="-1">text</div></div>`;
  const el = document.querySelector<HTMLElement>("#overlay")!;
  el.style.transitionDuration = transitionDuration;
  const editor = document.querySelector<HTMLElement>("#editor")!;
  editor.focus();
  const overlay = createOverlay(el, ".card");
  current = overlay;
  return {
    el,
    editor,
    other: document.querySelector<HTMLElement>("#other")!,
    card: el.querySelector<HTMLElement>(".card")!,
    overlay,
  };
}

// 回傳 Tab 有沒有被焦點鎖攔下
function tabIsTrapped(): boolean {
  const e = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
  document.dispatchEvent(e);
  return e.defaultPrevented;
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  current?.dispose(); // 焦點鎖掛在 document 上，不收會漏到下一個測試
  current = null;
  vi.useRealTimers();
});

describe("overlay", () => {
  it("test_show_revealsAndMovesFocusIntoCard", () => {
    const { el, card, overlay } = setup();

    overlay.show();
    vi.runAllTimers(); // visible 等下一個 frame 才加，開啟動畫才會跑

    expect(el.hidden).toBe(false);
    expect(el.classList.contains("visible")).toBe(true);
    expect(document.activeElement).toBe(card);
  });

  it("test_hide_returnsFalseOnlyWhenAlreadyHidden", () => {
    const { overlay } = setup();
    expect(overlay.hide()).toBe(false);

    overlay.show();
    expect(overlay.hide()).toBe(true);
    expect(overlay.hide()).toBe(true); // 動畫還沒跑完，浮層仍在畫面上

    vi.advanceTimersByTime(FALLBACK_MS);
    expect(overlay.hide()).toBe(false);
  });

  it("test_hide_zeroDuration_hidesImmediately", () => {
    const { el, overlay } = setup("0s");
    overlay.show();
    vi.runAllTimers();

    overlay.hide();

    expect(el.hidden).toBe(true);
  });

  it("test_hide_returnsFocusBeforeAnimationEnds", () => {
    const { el, editor, overlay } = setup();
    overlay.show();

    overlay.hide();

    expect(el.hidden).toBe(false); // 動畫還在跑
    expect(document.activeElement).toBe(editor);
    expect(tabIsTrapped()).toBe(false);
  });

  it("test_hide_transitionend_hidesAndCancelsFallbackTimer", () => {
    const { el, overlay } = setup();
    overlay.show();
    vi.runAllTimers();
    overlay.hide();

    el.dispatchEvent(new Event("transitionend"));

    expect(el.hidden).toBe(true);
    // 手動掀開再把時間走完：保底計時器若還在，會再藏一次。
    // 不用 vi.getTimerCount()，jsdom 的 focus() 自己也會排計時器
    el.hidden = false;
    vi.advanceTimersByTime(FALLBACK_MS * 2);
    expect(el.hidden).toBe(false);
  });

  it("test_hide_noTransitionend_fallbackTimerHides", () => {
    const { el, overlay } = setup();
    overlay.show();
    vi.runAllTimers();
    overlay.hide();

    vi.advanceTimersByTime(FALLBACK_MS - 1);
    expect(el.hidden).toBe(false);
    vi.advanceTimersByTime(1);
    expect(el.hidden).toBe(true);
  });

  it("test_show_whileClosing_staleFinishDoesNotHide", () => {
    const { el, overlay } = setup();
    overlay.show();
    vi.runAllTimers();
    overlay.hide();
    vi.advanceTimersByTime(DURATION_MS / 2);

    overlay.show();
    el.dispatchEvent(new Event("transitionend")); // 開啟動畫自己的 transitionend 也會送到這裡
    expect(el.hidden).toBe(false);
    vi.advanceTimersByTime(FALLBACK_MS * 2);

    expect(el.hidden).toBe(false);
    expect(el.classList.contains("visible")).toBe(true);
  });

  it("test_show_afterHidingTwice_noStaleFinishHides", () => {
    const { el, overlay } = setup();
    overlay.show();
    vi.runAllTimers();
    overlay.hide();
    overlay.hide(); // 連按 Escape：第一次的收尾要在這裡取消，之後 show 只管得到第二次的

    overlay.show();
    vi.runAllTimers();

    expect(el.hidden).toBe(false);
  });

  it("test_show_twice_trapsFocusOnce", () => {
    const { editor, other, overlay } = setup();
    overlay.show();
    other.focus(); // 若第二次又鎖一次，記住的「開啟前焦點」會變成這顆
    overlay.show();

    overlay.hide();

    expect(document.activeElement).toBe(editor);
    expect(tabIsTrapped()).toBe(false); // 沒有拆不掉的 keydown handler 留下來
  });

  it("test_dispose_whileOpen_returnsFocus", () => {
    const { editor, overlay } = setup();
    overlay.show();

    overlay.dispose();

    expect(document.activeElement).toBe(editor);
    expect(tabIsTrapped()).toBe(false);
  });

  it("test_dispose_whileClosing_cancelsPendingFinish", () => {
    const { el, overlay } = setup();
    overlay.show();
    vi.runAllTimers();
    overlay.hide();

    overlay.dispose();

    el.dispatchEvent(new Event("transitionend"));
    vi.advanceTimersByTime(FALLBACK_MS * 2);
    expect(el.hidden).toBe(false); // 丟棄後不再有人動這個元素
  });
});
