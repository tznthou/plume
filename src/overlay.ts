// Modal 浮層的開關流程（設定面板、快捷鍵浮層共用）：焦點鎖定、關閉動畫、動畫收尾。
import { trapFocus } from "./dialog-focus";

// transitionend 可能不觸發，等動畫時間再加這段緩衝就強制收尾
const HIDE_FALLBACK_BUFFER_MS = 100;

export interface Overlay {
  show(): void;
  /** 本來就關著時回 false，呼叫端（Escape 處理鏈）靠它決定要不要往下傳 */
  hide(): boolean;
  /** 丟棄浮層前呼叫：交還焦點並取消還沒跑完的收尾。DOM 由呼叫端自己移除 */
  dispose(): void;
}

export function createOverlay(el: HTMLElement, cardSelector: string): Overlay {
  let releaseFocus: (() => void) | null = null;
  let cancelPendingHide: (() => void) | null = null;

  function returnFocus(): void {
    releaseFocus?.();
    releaseFocus = null;
  }

  function cancelHide(): void {
    cancelPendingHide?.();
    cancelPendingHide = null;
  }

  return {
    show() {
      // 關閉動畫途中可以再次開啟：不取消的話，上一次的收尾會把剛開啟的浮層藏起來
      cancelHide();
      el.hidden = false;
      // 卡片掛著 aria-modal="true"，得真的把焦點關進來才不算對輔助技術謊報。
      // 已經鎖著就不再鎖：重複 trap 會讓前一個 keydown handler 拆不掉，開啟前的焦點也跟著丟掉
      const card = el.querySelector<HTMLElement>(cardSelector);
      if (card && !releaseFocus) releaseFocus = trapFocus(card);
      requestAnimationFrame(() => el.classList.add("visible"));
    },

    hide() {
      if (el.hidden) return false;
      returnFocus(); // 不等動畫，使用者關掉就能馬上打字
      cancelHide();
      el.classList.remove("visible");

      const durationMs = parseFloat(getComputedStyle(el).transitionDuration || "0") * 1000;
      if (durationMs <= 0) {
        el.hidden = true;
        return true;
      }

      const finish = () => {
        cancelHide();
        el.hidden = true;
      };
      const timer = setTimeout(finish, durationMs + HIDE_FALLBACK_BUFFER_MS);
      el.addEventListener("transitionend", finish);
      cancelPendingHide = () => {
        clearTimeout(timer);
        el.removeEventListener("transitionend", finish);
      };
      return true;
    },

    dispose() {
      returnFocus();
      cancelHide();
    },
  };
}
