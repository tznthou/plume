// 浮在內容上的元件，背景要帶 fallback：src/style.css 的守門測試。
//
// 問題：自訂主題只在 html[data-theme="…"] 上寫變數。主題沒寫 --bg-panel 時，元件規則裡的
// background: var(--bg-panel) 在計算值階段失效，背景退回初始值 transparent。一般區塊透明看不太出來，
// 浮在內容上的元件——工具列提示、匯出選單、離開全螢幕鈕、快捷鍵卡、設定卡、右鍵選單——透明了就跟
// 底下的文字疊在一起。
//
// 修法：在這些元件自己身上帶 fallback，background: var(--bg-panel, var(--bg))。fallback 在元件自己
// 身上取值；主題連 --bg 都沒寫時仍然沒有值，跟以前一樣。
//
// 為什麼不用全域預設：前兩輪在 :root 加推導值（--bg-panel: var(--bg) 這類），審查連續兩輪都找到新的
// 自訂主題退步，根源相同——有些自訂主題靠「變數沒有值、就繼承上一層」才正常顯示，全域預設一給，就把
// 這種寫法蓋掉。所以全域預設整段拿掉，只修真正壞掉的浮層。
//
// 這組測試守五件事：
// H1. 六條浮層頂層規則自己的 background 剛好是 var(--bg-panel, var(--bg))。改回 var(--bg-panel)，或拿掉
//     fallback 裡的 var(--bg) 就紅。
// H2. 沒有 fallback 的底色只准出現在明確列出的地方。整份 style.css 任何規則（包在 @media 這類區塊或 CSS
//     nesting 裡的也算），自己的 background、background-color，或自己宣告的自訂屬性（屬性名以 -- 開頭）裡
//     有沒有 fallback、列在 PANEL_BG_VARS 的底色（現在是 var(--bg-panel)、var(--bg-inset)、var(--bg-bar)；
//     color-mix(…) 這類函式裡的也算），自己的 selector 就要符合其中一項：
//     (1) 內建主題專屬：selector 清單每一段都以 html[data-theme="<內建主題 id>"] 開頭。這種規則只在那套
//         內建主題下生效，缺不缺變數在開發時就看得到，跟自訂主題缺變數無關。
//     (2) 在 TRANSPARENT_OK_SELECTORS 白名單上：元件不浮在內容上，主題沒寫變數時透出下面那層（多半是
//         不透明的面板、卡片或頁面）可以接受。白名單只豁免頂層規則：同一個 selector 包進其他規則或
//         @media 這類區塊後，實際套到的元素或生效條件已經不是當初確認不浮動的那個，照樣回報。
//         白名單也只豁免 background、background-color，規則自己宣告的自訂屬性照樣回報：白名單的意思是
//         「這個元件自己的背景透明可以接受」，它宣告的變數卻會往下繼承，浮在內容上的子元件拿來當背景時又會
//         透明。所以自訂屬性的值用了沒有 fallback 的底色，只有 (1) 能豁免。
//     為什麼自訂屬性也算：底色可以先存進元件自己的變數再引用，.about-card { --card-bg: var(--bg-panel);
//     background: var(--card-bg); } 的背景宣告裡就看不到底色變數；--card-bg 不是主題變數，H3 也不報。主題沒寫
//     --bg-panel 時 --card-bg 跟著沒有值，背景照樣透明。在外層宣告 --card-bg、讓卡片繼承來用也一樣。
//     為什麼用白名單：浮層的定位和背景可以分寫在不同規則。.settings-overlay 寫 position: fixed，背景卻寫在
//     自己沒有 position 的 .settings-card 上；照這個寫法新增對話框，只查「自己宣告 position: fixed／absolute
//     的規則」就漏掉。所以反過來規定：用了沒有 fallback 的底色就紅，確定不浮動才能把 selector 加進白名單。
//     白名單也要守住自己：每一條在 style.css 都要有 selector 相同的頂層規則、background 或 background-color
//     也真的用了沒有 fallback 的底色——跟豁免一樣只看頂層、只看背景宣告（自訂屬性不受白名單豁免，用到底色
//     也不能讓條目算還有用），過期的條目會替之後同名的頂層規則預先放行；也不能含 H1 的浮層。
// H3. 主題變數只能宣告在頂層、selector 整串剛好是 html[data-theme="<id>"] 的規則上。:root、[data-theme]
//     這類 selector 會套到每一套主題，就是全域預設；包在 @media、@layer 或 CSS nesting 裡的宣告，
//     selector 或生效條件就不再一眼看得出只屬於某一套主題。只准這一種形狀，全域預設才沒辦法換個寫法回來。
// H4. 不能用 @property 替主題變數註冊 initial-value。主題沒寫該變數時會拿到 initial-value，一樣是全域預設。
// H5. 主題變數名單封閉。整份 style.css 任何「限定主題」的規則（包在 @media 這類區塊或 CSS nesting 裡的也算），
//     自己宣告的自訂屬性只能是 THEME_VARS 裡的名字。限定主題：規則自己的 selector，或任一層外層（at-rule 開頭、
//     巢狀規則的外層 selector）字串裡含有 data-theme。頂層、selector 整串剛好是 html[data-theme="<id>"] 的主題
//     變數區塊之外，限定主題的規則宣告了 THEME_VARS 已經歸 H3 擋，H5 不重複回報，只報名單外的名字。
//     data-theme 不分大小寫比對：HTML 的屬性名不分大小寫，[DATA-THEME="x"] 一樣選得到。
//     另外兩條守兩份名單之間的關係：PANEL_BG_VARS 是 THEME_VARS 的子集合；THEME_VARS 裡名稱以 --bg- 開頭的
//     都要在 PANEL_BG_VARS 裡（--bg 本身不是 --bg- 開頭，不算）。
//     為什麼要封閉：H2 靠名字認底色，只認 PANEL_BG_VARS 列出的變數。內建主題新增一個底色變數（例如
//     --bg-popover）拿來當浮層背景，自訂主題沒寫它就透明，H2 卻不認得這個名字；H3 只管 THEME_VARS 裡的變數
//     宣告在哪，名單外的新變數寫在哪裡都不報——測試全綠，洞卻開著。名單封閉後，新增主題變數一定會碰到這條，
//     被迫決定它算不算底色：算就加進 PANEL_BG_VARS，用到它的背景改由 H2 檢查。
//     為什麼看「限定主題」，不只看頂層的主題變數區塊：危險在於變數只在某些主題下才有值。主題下的子規則
//     （html[data-theme="inkstone"] body）、包在 @media 裡的主題區塊、主題區塊裡的巢狀規則、幾套主題寫成一串
//     selector，都是這個形狀，只看頂層主題變數區塊會全部漏掉。不限定主題的規則（.about-card { --card-bg: #fff; }）
//     對每一套主題都有值，不歸 H5；值用到沒有 fallback 的底色時由 H2 管。
//     為什麼要守兩份名單的關係：H3、H4 只擋 THEME_VARS 裡的名字，不在 THEME_VARS 的底色變數可以在 :root
//     給全域預設，H3、H4 都不報，所以 PANEL_BG_VARS 要在 THEME_VARS 裡；--bg- 開頭的是面板類底色，主題可能
//     沒寫，一律放進 PANEL_BG_VARS，命名就決定它受 H2 檢查。
//
// 解析只切「selector { 宣告 }」，往 at-rule 和巢狀規則裡遞迴，用不到完整的 CSS parser。先去掉註解再
// 解析——style.css 的註解裡有大括號和 var(--x) 字樣，浮層 background 那行的行尾也有註解。每個 helper
// 都配對照組：helper 若永遠回空或永遠通過，上面五條就形同虛設。
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

// vitest 的 import.meta.url 不保證是 file: scheme，改用 cwd（vitest root = 專案根）。
const STYLE_CSS = join(process.cwd(), "src", "style.css");

// 浮在內容上的元件：頂層規則自己的 background 要帶 var(--bg) fallback
const PANEL_SELECTORS = [
  "#toolbar button[data-tooltip]::after",
  "#export-dropdown .dropdown-menu",
  "#btn-exit-fullscreen",
  ".shortcuts-card",
  ".settings-card",
  ".context-menu",
];

const PANEL_BACKGROUND = "var(--bg-panel, var(--bg))";

// 主題可能沒寫的底色變數：沒有 fallback 時，主題一沒寫背景就透明。H2 靠這份名單認底色。
// H5：這裡的名字都要在 THEME_VARS 裡；THEME_VARS 裡 --bg- 開頭的也都要列在這裡。
const PANEL_BG_VARS = new Set(["--bg-panel", "--bg-inset", "--bg-bar"]);

// 失敗訊息與回報裡列出的底色變數名，從 PANEL_BG_VARS 組出來：名單改了，訊息跟著改
const PANEL_BG_VARS_LABEL = [...PANEL_BG_VARS].join("／");

// H2 的「透明可接受」白名單：背景用了沒有 fallback 的底色，但不浮在內容上，主題沒寫變數時透出下面那層
// （多半是不透明的面板、卡片或頁面）可以接受。跟 style.css 的 selector 整串比對，連換行都要一樣；
// 只豁免頂層規則，包在其他規則或 at-rule 裡的同名規則不算。只豁免 background、background-color，
// 規則自己宣告的自訂屬性會往下繼承，照樣回報。
// 新增浮層不要加進來，改在元件自己身上帶 var(--bg) fallback。
const TRANSPARENT_OK_SELECTORS = [
  "#toolbar button",
  "#export-dropdown .dropdown-menu button:hover",
  "#recent-list",
  ".tab",
  ".tab:hover",
  ".tab.active",
  // 編輯窗格與預覽窗格共用這條，style.css 裡 selector 分兩行寫
  "#editor,\n#preview",
  "#preview code",
  "#preview pre",
  ".codex-add, .codex-import, .codex-delete",
  ".shortcuts-grid kbd",
  ".settings-close-btn:hover",
  ".settings-value",
  ".settings-row select",
  ".settings-btn-secondary",
  ".settings-update-status",
];

// 主題變數：自訂主題在 html[data-theme="…"] 上提供的 14 個。名單封閉（H5）：限定主題的規則（selector 或外層
// 含 data-theme）自己宣告的自訂屬性都要列在這裡；新增時內附的主題範本（src-tauri/src/lib.rs）也要補上，
// 底色變數同時加進 PANEL_BG_VARS。
const THEME_VARS = new Set([
  "--bg",
  "--bg-panel",
  "--bg-inset",
  "--bg-bar",
  "--fg",
  "--fg-strong",
  "--fg-muted",
  "--accent",
  "--accent-2",
  "--line",
  "--cinnabar",
  "--font-ui",
  "--font-edit",
  "--font-preview",
]);

const BUILTIN_THEMES = ["vol-de-nuit", "inkstone", "office-97"];

// 內建主題專屬規則的 selector 開頭。前綴含收尾的 "]，html[data-theme="inkstone-dark"] 不會被當成 inkstone。
const BUILTIN_THEME_PREFIXES = BUILTIN_THEMES.map((id) => `html[data-theme="${id}"]`);

// 主題變數區塊的 selector：整串剛好是 html[data-theme="<id>"]
const THEME_BLOCK_SELECTOR = /^html\[data-theme="[^"]+"\]$/;

// 限定主題的規則：selector 或外層字串裡含有 data-theme（H5）。不分大小寫：HTML 的屬性名不分大小寫，
// [DATA-THEME="x"] 一樣選得到。不帶 g，test 才不會因為 lastIndex 跳著比對。
const THEME_SCOPE = /data-theme/i;

// 沒有 fallback 的 var(--x)：var( 後面只有變數名就接 )。變數名取到空白、逗號或括號為止，不限 ASCII。
// CSS 函式名不分大小寫，VAR(--x) 也要認得；變數名本身大小寫有別，比對時照原樣。
// var(--bg-panel, var(--bg-inset)) 外層有 fallback 不算，裡面那個 var(--bg-inset) 算。
const NO_FALLBACK_VAR = /var\(\s*(--[^\s,()]+)\s*\)/gi;

// @property 後面接的自訂屬性名。at-rule 名不分大小寫，屬性名大小寫有別，比對時照原樣。
const PROPERTY_AT_RULE = /@property\s+(--[^\s{;]+)/gi;

interface CssRule {
  selector: string;
  body: string;
}

interface NestedRule extends CssRule {
  // 外層區塊的 selector（at-rule 開頭或 CSS nesting 的外層規則），由外到內；頂層規則是空陣列
  parents: string[];
}

interface Declaration {
  name: string;
  value: string;
}

// 註解換成同樣多的換行，後面解析出錯時回報的行號才對得上原檔。
// 不處理字串裡出現的 /*；真的出現時這裡要改成逐字掃描。
function stripComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, (comment) => comment.replace(/[^\n]/g, ""));
}

// 只切頂層：@media 這類巢狀區塊整塊算一條規則（selector 是 "@media …"，body 是裡面的規則），不往內拆；
// 要往內找用 allRules。大括號不成對時直接丟錯，免得切歪了還回傳看似正常的結果。
function parseTopLevelRules(css: string): CssRule[] {
  const rules: CssRule[] = [];
  const lineAt = (index: number) => css.slice(0, index).split("\n").length;
  let depth = 0;
  let preludeStart = 0;
  let bodyStart = 0;
  let selector = "";

  for (let i = 0; i < css.length; i++) {
    const ch = css[i];
    if (ch === "{") {
      if (depth === 0) {
        selector = css.slice(preludeStart, i).trim();
        bodyStart = i + 1;
      }
      depth++;
    } else if (ch === "}") {
      depth--;
      if (depth < 0) throw new Error(`第 ${lineAt(i)} 行多了一個 }`);
      if (depth === 0) {
        rules.push({ selector, body: css.slice(bodyStart, i) });
        preludeStart = i + 1;
      }
    } else if (ch === ";" && depth === 0) {
      // @import、@charset 這類頂層 at-statement 以分號結束，不能黏到下一條規則的 selector 上
      preludeStart = i + 1;
    }
  }

  if (depth !== 0) throw new Error(`大括號不成對：結尾還有 ${depth} 個 { 沒關上`);
  return rules;
}

// 整份 CSS 的每一條規則，不論包在幾層區塊裡。body 裡還有大括號就用 parseTopLevelRules 往內再切一次：
// @media、@supports、@layer 這類 at-rule 的內容，以及 CSS nesting 寫在規則裡的巢狀規則都算。
// 外層排在它的巢狀規則前面。
function allRules(css: string, parents: string[] = []): NestedRule[] {
  return parseTopLevelRules(css).flatMap((rule) => [
    { ...rule, parents },
    ...(rule.body.includes("{") ? allRules(rule.body, [...parents, rule.selector]) : []),
  ]);
}

// 回報用：「外層 › selector」
function pathOf(rule: NestedRule): string {
  return [...rule.parents, rule.selector].join(" › ");
}

// 規則本體裡屬於這條規則自己的宣告，去掉頭尾空白、略過空的。巢狀區塊（連同它前面的 selector 或
// at-rule 開頭）整段跳過，裡面的宣告歸巢狀那條規則；區塊結尾的 } 也算宣告邊界，
// 「& b { … } --x: 1」裡的 --x 屬於外層。用分號切宣告，前提是值裡沒有分號（例如 data: URL）。
function ownDeclarations(body: string): string[] {
  const decls: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < body.length; i++) {
    const ch = body[i];
    if (ch === "{") {
      depth++;
    } else if (ch === "}") {
      depth--;
      if (depth === 0) start = i + 1;
    } else if (ch === ";" && depth === 0) {
      decls.push(body.slice(start, i));
      start = i + 1;
    }
  }
  decls.push(body.slice(start));
  return decls.map((decl) => decl.trim()).filter((decl) => decl !== "");
}

// 規則自己的宣告拆成屬性名與值，都去掉頭尾空白；沒有冒號的片段略過
function parseDeclarations(body: string): Declaration[] {
  return ownDeclarations(body).flatMap((decl) => {
    const colon = decl.indexOf(":");
    if (colon === -1) return [];
    return [{ name: decl.slice(0, colon).trim(), value: decl.slice(colon + 1).trim() }];
  });
}

// 規則自己宣告的一般屬性（background、position…）的值，依出現順序。一般屬性名不分大小寫，
// BACKGROUND 也算 background；名稱要整個相同，background-color、--background 都不算 background。
// 自訂屬性（-- 開頭）大小寫有別，改用 themeVarsDeclaredIn。
function propertyValues(body: string, property: string): string[] {
  const wanted = property.toLowerCase();
  return parseDeclarations(body)
    .filter((decl) => decl.name.toLowerCase() === wanted)
    .map((decl) => decl.value);
}

// 規則自己宣告了哪些主題變數。自訂屬性名大小寫有別：--BG 是另一個變數，不算。
function themeVarsDeclaredIn(body: string): string[] {
  return parseDeclarations(body)
    .map((decl) => decl.name)
    .filter((name) => THEME_VARS.has(name));
}

// regex（要帶 g）每次比對到的第一個捕捉群組
function firstGroups(text: string, regex: RegExp): string[] {
  return [...text.matchAll(regex)].flatMap((match) => (match[1] === undefined ? [] : [match[1]]));
}

// selector 清單用最外層的逗號切開，每段去掉頭尾空白。括號、方括號、引號裡的逗號（:is(.a, .b)、
// [data-x="1,2"]）不切；反斜線後面那個字一律跳過，\, 不切，\( 這類也不會把層數算錯。
function selectorListParts(selector: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let quote = "";
  let start = 0;
  for (let i = 0; i < selector.length; i++) {
    const ch = selector[i];
    if (ch === "\\") {
      i++;
    } else if (quote !== "") {
      if (ch === quote) quote = "";
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "(" || ch === "[") {
      depth++;
    } else if (ch === ")" || ch === "]") {
      depth--;
    } else if (ch === "," && depth === 0) {
      parts.push(selector.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(selector.slice(start));
  return parts.map((part) => part.trim());
}

// H1 本體：selector 剛好相同的頂層規則找不到，或這些規則自己的 background 不是剛好 PANEL_BACKGROUND
// 時回報。只看頂層：包在 @media 裡的同名規則只在條件成立時生效，代替不了頂層那條。
function panelBackgroundProblems(rawCss: string, selectors: string[] = PANEL_SELECTORS): string[] {
  const rules = parseTopLevelRules(stripComments(rawCss));
  return selectors.flatMap((selector) => {
    const matched = rules.filter((rule) => rule.selector === selector);
    if (matched.length === 0) return [`${selector}：找不到 selector 剛好相同的頂層規則`];
    const values = matched.flatMap((rule) => propertyValues(rule.body, "background"));
    if (values.length > 0 && values.every((value) => value === PANEL_BACKGROUND)) return [];
    return [`${selector}：background 是 ${JSON.stringify(values)}`];
  });
}

// 用了沒有 fallback 底色的宣告，各自回報成「屬性: 值」。分兩組，因為白名單只豁免背景宣告。
interface UnguardedPanelColorDecls {
  // background、background-color，屬性名寫成小寫
  backgrounds: string[];
  // 規則自己宣告的自訂屬性，名稱照原樣
  customProperties: string[];
}

// 規則自己的 background、background-color，以及規則自己宣告的自訂屬性裡，用了沒有 fallback、
// 列在 PANEL_BG_VARS 的底色的那幾條宣告。值裡任何一處都算，color-mix(…)、linear-gradient(…)
// 裡的也是。自訂屬性名大小寫有別，跟 themeVarsDeclaredIn 一樣照原樣比對、照原樣回報；「是不是自訂屬性」
// 只看開頭兩個字是不是 --。
// 自訂屬性也要看：底色先存進 --card-bg 這類元件自己的變數再引用時，背景宣告裡看不到底色變數。
function unguardedPanelColorDecls(rule: CssRule): UnguardedPanelColorDecls {
  const usesUnguardedPanelColor = (value: string) =>
    firstGroups(value, NO_FALLBACK_VAR).some((name) => PANEL_BG_VARS.has(name));
  return {
    backgrounds: ["background", "background-color"].flatMap((property) =>
      propertyValues(rule.body, property)
        .filter(usesUnguardedPanelColor)
        .map((value) => `${property}: ${value}`)
    ),
    customProperties: parseDeclarations(rule.body)
      .filter((decl) => decl.name.startsWith("--") && usesUnguardedPanelColor(decl.value))
      .map((decl) => `${decl.name}: ${decl.value}`),
  };
}

// 整份 CSS 裡，自己的背景或自訂屬性用了沒有 fallback 底色的規則，不分頂層或巢狀
function rulesWithUnguardedBackground(rawCss: string): NestedRule[] {
  return allRules(stripComments(rawCss)).filter((rule) => {
    const { backgrounds, customProperties } = unguardedPanelColorDecls(rule);
    return backgrounds.length + customProperties.length > 0;
  });
}

// 內建主題專屬：selector 清單的每一段都以內建主題的 html[data-theme="<id>"] 開頭。整串只看開頭不夠——
// html[data-theme="inkstone"] .x, .about-card 開頭是 inkstone，逗號後面那段卻套到每一套主題。
function isBuiltinThemeSelector(selector: string): boolean {
  return selectorListParts(selector).every((part) =>
    BUILTIN_THEME_PREFIXES.some((prefix) => part.startsWith(prefix))
  );
}

// 白名單豁免：頂層規則，selector 整串跟白名單某一條相同。巢狀規則的 selector 就算相同也不算——
// .about-overlay { .tab { … } } 實際套到的是 .about-overlay .tab，@media 裡的只在條件成立時生效。
function isAllowlistedRule(rule: NestedRule, allowlist: readonly string[]): boolean {
  return rule.parents.length === 0 && allowlist.includes(rule.selector);
}

// H2 本體：背景或自訂屬性用了沒有 fallback 底色的規則（不分頂層或巢狀），自己的 selector（最內層那段）
// 不是內建主題專屬就回報。白名單上的頂層規則只豁免背景宣告，自訂屬性照樣回報：白名單只確認這個元件
// 自己的背景透明可以接受，它宣告的自訂屬性會往下繼承，浮在內容上的子元件拿來當背景時又會透明。
// 回報「外層 › selector：屬性: 值」，自訂屬性寫它自己的名稱。
function unlistedUnguardedBackgrounds(
  rawCss: string,
  allowlist: readonly string[] = TRANSPARENT_OK_SELECTORS
): string[] {
  return rulesWithUnguardedBackground(rawCss)
    .filter((rule) => !isBuiltinThemeSelector(rule.selector))
    .flatMap((rule) => {
      const { backgrounds, customProperties } = unguardedPanelColorDecls(rule);
      const reported = isAllowlistedRule(rule, allowlist)
        ? customProperties
        : [...backgrounds, ...customProperties];
      return reported.map((decl) => `${pathOf(rule)}：${decl}`);
    });
}

// 白名單過期：條目找不到 selector 剛好相同的頂層規則，或這些頂層規則的 background、background-color 都已經
// 不用沒有 fallback 的底色。只看背景宣告：白名單只豁免背景宣告，自訂屬性用到底色照樣回報，不能拿來證明
// 條目還有用。跟 isAllowlistedRule 一樣只看頂層：白名單只豁免頂層規則，巢狀的同名規則用不到這個條目，
// 不能拿來證明它還有用。過期的條目留著，之後頂層同名規則改回沒有 fallback 也不會紅。
// 背景已經不用底色時的回報說明，對照組也拿來組預期值
const STALE_NO_UNGUARDED_BG = `頂層規則的背景沒有用到沒有 fallback 的 ${PANEL_BG_VARS_LABEL}`;

function staleAllowlistEntries(
  rawCss: string,
  allowlist: readonly string[] = TRANSPARENT_OK_SELECTORS
): string[] {
  const rules = parseTopLevelRules(stripComments(rawCss));
  return allowlist.flatMap((selector) => {
    const matched = rules.filter((rule) => rule.selector === selector);
    if (matched.length === 0) return [`${selector}：找不到 selector 剛好相同的頂層規則`];
    if (matched.some((rule) => unguardedPanelColorDecls(rule).backgrounds.length > 0)) return [];
    return [`${selector}：${STALE_NO_UNGUARDED_BG}`];
  });
}

// 白名單裡含 H1 浮層的條目。selector 清單逐段比對：.settings-value, .settings-card 也含 .settings-card。
function allowlistPanelOverlaps(
  allowlist: readonly string[] = TRANSPARENT_OK_SELECTORS,
  panels: readonly string[] = PANEL_SELECTORS
): string[] {
  return allowlist.filter((selector) =>
    selectorListParts(selector).some((part) => panels.includes(part))
  );
}

// H3 本體：宣告了主題變數，卻不是頂層、selector 整串剛好是 html[data-theme="…"] 的規則。
// 回報「外層 › selector：宣告的主題變數」。
function misplacedThemeVarRules(rawCss: string): string[] {
  return allRules(stripComments(rawCss)).flatMap((rule) => {
    const declared = themeVarsDeclaredIn(rule.body);
    if (declared.length === 0) return [];
    if (rule.parents.length === 0 && THEME_BLOCK_SELECTOR.test(rule.selector)) return [];
    return [`${pathOf(rule)}：${declared.join(", ")}`];
  });
}

// H4 本體：@property 註冊了哪些主題變數。直接掃去掉註解後的全文，不論 @property 包在哪一層。
function themeVarPropertyRules(rawCss: string): string[] {
  return firstGroups(stripComments(rawCss), PROPERTY_AT_RULE).filter((name) => THEME_VARS.has(name));
}

// 限定主題：規則自己的 selector，或任一層外層（at-rule 開頭、巢狀規則的外層 selector）字串裡含有 data-theme。
// 這種規則宣告的變數只在某些主題下才有值。
function isThemeScoped(rule: NestedRule): boolean {
  return [...rule.parents, rule.selector].some((part) => THEME_SCOPE.test(part));
}

// 整份 CSS 裡限定主題的規則，不分頂層或巢狀
function themeScopedRules(rawCss: string): NestedRule[] {
  return allRules(stripComments(rawCss)).filter(isThemeScoped);
}

// H5 本體：限定主題的規則自己宣告了 THEME_VARS 以外的自訂屬性（屬性名以 -- 開頭）。回報「外層 › selector：變數名」。
// 宣告了 THEME_VARS 的不在這裡報：頂層主題變數區塊本來就准，其他限定主題的規則由 H3（misplacedThemeVarRules）擋。
// 自訂屬性名大小寫有別，跟 themeVarsDeclaredIn 一樣照原樣比對：--BG 不是 --bg，照樣回報。
// 不限定主題的規則對每一套主題都有值，不歸 H5；值用到沒有 fallback 的底色時由 H2 管。
function unknownThemeScopedVars(rawCss: string): string[] {
  return themeScopedRules(rawCss).flatMap((rule) =>
    parseDeclarations(rule.body)
      .map((decl) => decl.name)
      .filter((name) => name.startsWith("--") && !THEME_VARS.has(name))
      .map((name) => `${pathOf(rule)}：${name}`)
  );
}

// H5：PANEL_BG_VARS 裡不在 THEME_VARS 的名字。H3、H4 只擋 THEME_VARS 裡的名字，不在 THEME_VARS 的底色變數
// 可以在 :root 給全域預設、用 @property 註冊 initial-value，H3、H4 都不報。名字打錯也會出現在這裡。
function panelBgVarsOutsideThemeVars(
  panelBgVars: ReadonlySet<string> = PANEL_BG_VARS,
  themeVars: ReadonlySet<string> = THEME_VARS
): string[] {
  return [...panelBgVars].filter((name) => !themeVars.has(name));
}

// H5：THEME_VARS 裡名稱以 --bg- 開頭、卻不在 PANEL_BG_VARS 的變數。--bg- 開頭的是面板類底色，主題可能沒寫，
// 用到它的背景要受 H2 檢查。--bg 本身是 fallback 退回的值，不是 --bg- 開頭，不算。名稱照原樣比對，大小寫有別。
function bgVarsMissingFromPanelBgVars(
  themeVars: ReadonlySet<string> = THEME_VARS,
  panelBgVars: ReadonlySet<string> = PANEL_BG_VARS
): string[] {
  return [...themeVars].filter((name) => name.startsWith("--bg-") && !panelBgVars.has(name));
}

// Windows 上 git 會把檔案換成 CRLF；白名單的 selector 連換行一起比對，先統一成 LF。
const rawCss = readFileSync(STYLE_CSS, "utf8").replace(/\r\n/g, "\n");
const css = stripComments(rawCss);

describe("浮在內容上的元件，背景帶 var(--bg) fallback", () => {
  it.each(PANEL_SELECTORS)("%s 自己的 background 剛好是 var(--bg-panel, var(--bg))", (selector) => {
    expect(
      panelBackgroundProblems(rawCss, [selector]),
      `src/style.css 的 ${selector} 浮在內容上，自訂主題沒寫 --bg-panel 時背景會變透明、跟底下的文字疊在一起。` +
        `請在 selector 剛好是 ${selector} 的頂層規則自己寫 background: ${PANEL_BACKGROUND}`
    ).toEqual([]);
  });

  it(`背景或自訂屬性用了沒有 fallback 的 ${PANEL_BG_VARS_LABEL}，只出現在內建主題專屬規則或「透明可接受」白名單上`, () => {
    // 掃描若壞成找不到任何規則，下面那條會永遠通過
    const scanned = rulesWithUnguardedBackground(rawCss);
    expect(
      scanned.map((rule) => rule.selector),
      "整份 src/style.css 掃到的、背景或自訂屬性用了沒有 fallback 底色的規則裡，缺了 TRANSPARENT_OK_SELECTORS 上的 selector：" +
        "掃描壞了，或白名單過期（看「白名單沒有過期」那條的訊息）"
    ).toEqual(expect.arrayContaining(TRANSPARENT_OK_SELECTORS));
    expect(
      scanned.some((rule) => rule.selector.startsWith('html[data-theme="inkstone"]')),
      '整份 src/style.css 掃到的、背景或自訂屬性用了沒有 fallback 底色的規則裡，沒有 html[data-theme="inkstone"] 開頭的，掃描壞了'
    ).toBe(true);

    expect(
      unlistedUnguardedBackgrounds(rawCss),
      `這些規則的背景，或規則自己宣告的自訂屬性（-- 開頭），用了沒有 fallback 的 ${PANEL_BG_VARS_LABEL}，` +
        "卻不是內建主題專屬規則，也不在「透明可接受」白名單上。自訂主題沒寫這個變數時背景會變透明；" +
        "底色先存進自訂屬性再給背景引用的（--card-bg: var(--bg-panel) 再 background: var(--card-bg)）一樣透明。" +
        `浮在內容上的元件請改成 ${PANEL_BACKGROUND} 這樣帶 var(--bg) fallback，自訂屬性的值也是。` +
        "確定不浮動、透出下面那層也可以接受的，才把 selector " +
        "加進 tests/theme-defaults.test.ts 的 TRANSPARENT_OK_SELECTORS。白名單只豁免頂層規則，" +
        "包在其他規則或 @media 這類區塊裡的同名規則不算；也只豁免 background、background-color，" +
        "自訂屬性會往下繼承給浮在內容上的子元件，白名單上的規則也要帶 fallback"
    ).toEqual([]);
  });

  it("「透明可接受」白名單沒有過期：每一條在 style.css 都有頂層規則，背景也真的用了沒有 fallback 的底色", () => {
    expect(
      staleAllowlistEntries(rawCss),
      "TRANSPARENT_OK_SELECTORS 上這些 selector 在 src/style.css 找不到 selector 剛好相同的頂層規則，或頂層規則的" +
        "背景已經不用沒有 fallback 的底色。過期的條目會替之後同名的頂層規則預先放行；請從" +
        " tests/theme-defaults.test.ts 的 TRANSPARENT_OK_SELECTORS 拿掉"
    ).toEqual([]);
  });

  it("「透明可接受」白名單不含 H1 的浮層", () => {
    expect(
      allowlistPanelOverlaps(),
      "TRANSPARENT_OK_SELECTORS 上這些 selector 含有浮在內容上的元件。浮層的背景不能透明，請從白名單拿掉，" +
        `背景改成 ${PANEL_BACKGROUND}`
    ).toEqual([]);
  });
});

describe('主題變數只宣告在頂層的 html[data-theme="…"] 變數區塊', () => {
  it('宣告主題變數的規則都在頂層，selector 整串剛好是 html[data-theme="…"]', () => {
    // 掃描若壞成找不到任何宣告，下面那條會永遠通過
    expect(
      allRules(css)
        .filter((rule) => themeVarsDeclaredIn(rule.body).length > 0)
        .map(pathOf),
      "整份 src/style.css 找不到三套內建主題的變數區塊，掃描壞了"
    ).toEqual(expect.arrayContaining(BUILTIN_THEMES.map((id) => `html[data-theme="${id}"]`)));

    expect(
      misplacedThemeVarRules(rawCss),
      '這些規則宣告了主題變數，卻不是頂層、selector 整串剛好是 html[data-theme="…"] 的規則。' +
        ":root、[data-theme] 會套到每一套主題，等於全域預設；包在 @media、@layer 或巢狀規則裡的也不准。" +
        "全域預設會蓋掉靠「變數沒有值、就繼承上一層」才正常顯示的自訂主題；浮層缺底色請在元件上帶 fallback"
    ).toEqual([]);
  });

  it("不用 @property 替主題變數註冊 initial-value", () => {
    expect(
      themeVarPropertyRules(rawCss),
      "src/style.css 用 @property 註冊了這些主題變數。主題沒寫時變數會拿到 initial-value，等於全域預設；" +
        "浮層缺底色請在元件上帶 fallback"
    ).toEqual([]);
  });
});

describe("主題變數名單封閉：新增主題變數一定要決定算不算底色", () => {
  it("限定主題的規則（selector 或外層含 data-theme）自己宣告的自訂屬性都在 THEME_VARS 裡", () => {
    // 掃描若壞成找不到限定主題的規則或宣告，下面那條會永遠通過
    const scoped = themeScopedRules(rawCss);
    expect(
      scoped.filter((rule) => themeVarsDeclaredIn(rule.body).includes("--bg")).map(pathOf),
      "整份 src/style.css 找不到三套內建主題宣告了 --bg 的頂層變數區塊，掃描壞了"
    ).toEqual(expect.arrayContaining(BUILTIN_THEMES.map((id) => `html[data-theme="${id}"]`)));
    expect(
      scoped.some((rule) => rule.parents.length > 0 || !THEME_BLOCK_SELECTOR.test(rule.selector)),
      '整份 src/style.css 掃到的限定主題規則只有頂層主題變數區塊，沒有 html[data-theme="…"] .x 這類子規則，掃描壞了'
    ).toBe(true);

    expect(
      unknownThemeScopedVars(rawCss),
      "src/style.css 裡限定主題的規則（selector 或外層含 data-theme）宣告了這些不在 THEME_VARS 裡的自訂屬性。" +
        "這種變數只在某些主題下才有值；H2 靠名字認底色，名單外的變數拿來當背景時 H2 認不得，自訂主題沒寫它就" +
        "透明，測試卻不會紅。請把它加進 tests/theme-defaults.test.ts 的 THEME_VARS，宣告移到頂層的" +
        ' html[data-theme="…"] 主題變數區塊；如果它是底色（主題可能沒寫、會拿來當背景），同時加進 PANEL_BG_VARS，' +
        "讓 H2 檢查用到它的背景；內附的主題範本（src-tauri/src/lib.rs）也要補上這個變數"
    ).toEqual([]);
  });

  it("PANEL_BG_VARS 是 THEME_VARS 的子集合", () => {
    expect(
      panelBgVarsOutsideThemeVars(),
      "tests/theme-defaults.test.ts 的 PANEL_BG_VARS 有這些不在 THEME_VARS 裡的名字。H3、H4 只擋 THEME_VARS" +
        " 裡的名字，不在 THEME_VARS 的底色變數可以在 :root 給全域預設、用 @property 註冊 initial-value，" +
        "測試都不會紅。名字打錯就改正；真的是新的底色變數，請加進 THEME_VARS，內附的主題範本" +
        "（src-tauri/src/lib.rs）也要補上"
    ).toEqual([]);
  });

  it("THEME_VARS 裡 --bg- 開頭的變數都在 PANEL_BG_VARS 裡", () => {
    expect(
      bgVarsMissingFromPanelBgVars(),
      "tests/theme-defaults.test.ts 的 THEME_VARS 裡這些 --bg- 開頭的變數不在 PANEL_BG_VARS 裡。--bg- 開頭的是" +
        "面板類底色，主題可能沒寫，用到它的背景要受 H2 檢查；不在 PANEL_BG_VARS 裡，H2 就認不得它，背景沒帶" +
        " fallback 也不會紅。請把它加進 PANEL_BG_VARS"
    ).toEqual([]);
  });
});

describe("解析 helper 對照組", () => {
  const SAMPLE = `
/* 註解裡的 html[data-theme="ghost"] { --bg: var(--ghost); } 不能被當成規則 */
html[data-theme="demo"] {
  --bg: #ffffff;
  --fg: #000000; /* 行尾註解 */
}
.context-menu {
  position: fixed;
  background: var(--bg-panel, var(--bg)); /* { 行尾註解裡的大括號與 var(--bg-panel) } */
}
@media print {
  #preview { color: var(--fg); }
}
`;

  it("去掉註解後只切出頂層規則", () => {
    const parsed = parseTopLevelRules(stripComments(SAMPLE));

    expect(parsed.map((rule) => rule.selector)).toEqual([
      'html[data-theme="demo"]',
      ".context-menu",
      "@media print",
    ]);
  });

  it("沒去掉註解時，註解裡的大括號會被誤切成規則", () => {
    // 證明上一條拿到正確結果是 stripComments 的功勞
    const parsed = parseTopLevelRules(SAMPLE);

    expect(parsed.some((rule) => rule.selector.includes("ghost"))).toBe(true);
    expect(parsed.map((rule) => rule.selector)).not.toContain('html[data-theme="demo"]');
  });

  it("大括號不成對時丟錯", () => {
    expect(() => parseTopLevelRules(".context-menu { position: fixed;")).toThrow();
    expect(() => parseTopLevelRules(".context-menu { position: fixed; } }")).toThrow();
  });

  it("allRules 往 at-rule 和巢狀規則裡一層層找，記下外層 selector", () => {
    const sample = `
.context-menu { position: fixed; }
@layer base {
  @supports (color: Canvas) {
    html[data-theme="demo"] { --fg: #000000; }
  }
}
#editor { & .cm-line { color: var(--fg); } }
`;

    expect(
      allRules(stripComments(sample)).map((rule) => [...rule.parents, rule.selector])
    ).toEqual([
      [".context-menu"],
      ["@layer base"],
      ["@layer base", "@supports (color: Canvas)"],
      ["@layer base", "@supports (color: Canvas)", 'html[data-theme="demo"]'],
      ["#editor"],
      ["#editor", "& .cm-line"],
    ]);
  });

  it("ownDeclarations 跳過巢狀區塊，區塊後面的宣告照收", () => {
    expect(ownDeclarations("color: red; & b { color: blue; } --x: 1 ")).toEqual([
      "color: red",
      "--x: 1",
    ]);
  });

  it("propertyValues 屬性名不分大小寫、要整個相同，只收規則自己的宣告", () => {
    const body = `
  position: relative;
  BACKGROUND: var(--bg-panel, var(--bg));
  & .inner { background: red; position: fixed; }
  Background-Color: var(--bg);
  --background: var(--bg-inset)
`;

    expect(propertyValues(body, "background")).toEqual(["var(--bg-panel, var(--bg))"]);
    expect(propertyValues(body, "background-color")).toEqual(["var(--bg)"]);
    expect(propertyValues(body, "position")).toEqual(["relative"]);
    expect(propertyValues(body, "color")).toEqual([]);
  });

  it("themeVarsDeclaredIn 只收規則自己宣告的主題變數，自訂屬性名大小寫有別", () => {
    expect(
      themeVarsDeclaredIn(
        "--bg: #ffffff; --BG: #000000; --reading-size: 12pt; color: var(--fg); --cinnabar: #b3402a; @media print { --fg: #000000; }"
      )
    ).toEqual(["--bg", "--cinnabar"]);
  });

  it("selectorListParts 只切最外層的逗號，括號、方括號、引號裡的與跳脫的逗號不切", () => {
    expect(
      selectorListParts(
        'html[data-theme="inkstone"] :is(.a, .b),\n.c[data-x="1,2"], .d\\,e , .f[data-y="]"], .g'
      )
    ).toEqual([
      'html[data-theme="inkstone"] :is(.a, .b)',
      '.c[data-x="1,2"]',
      ".d\\,e",
      '.f[data-y="]"]',
      ".g",
    ]);
  });

  it("panelBackgroundProblems 對六條都帶 fallback 的樣本回空，行尾註解不影響", () => {
    const valid = PANEL_SELECTORS.map(
      (selector) => `${selector} {
  position: fixed;
  background: var(--bg-panel, var(--bg)); /* 主題沒寫 --bg-panel 時退回 { var(--bg) } */
}`
    ).join("\n");

    expect(panelBackgroundProblems(valid)).toEqual([]);
    // 同一份樣本少了一條就要報，證明回空不是因為什麼都沒檢查
    expect(panelBackgroundProblems(valid.replace(".context-menu {", ".context-menu-x {"))).toEqual([
      ".context-menu：找不到 selector 剛好相同的頂層規則",
    ]);
  });

  it("panelBackgroundProblems 抓得到改回 var(--bg-panel)、拿掉 fallback 裡的 var(--bg)", () => {
    const check = (sample: string) => panelBackgroundProblems(sample, [".context-menu"]);

    expect(check(".context-menu { position: fixed; background: var(--bg-panel); }")).toEqual([
      '.context-menu：background 是 ["var(--bg-panel)"]',
    ]);
    expect(check(".context-menu { background: var(--bg-panel, ); }")).toEqual([
      '.context-menu：background 是 ["var(--bg-panel, )"]',
    ]);
    expect(check(".context-menu { background: var(--bg-panel,); }")).toEqual([
      '.context-menu：background 是 ["var(--bg-panel,)"]',
    ]);
    expect(check(".context-menu { background: var(--bg-panel, var(--bg-inset)); }")).toEqual([
      '.context-menu：background 是 ["var(--bg-panel, var(--bg-inset))"]',
    ]);
    // 屬性名大寫一樣要抓
    expect(check(".context-menu { BACKGROUND: var(--bg-panel); }")).toEqual([
      '.context-menu：background 是 ["var(--bg-panel)"]',
    ]);
    // 同一個 selector 後面再寫一條蓋掉
    expect(
      check(
        ".context-menu { background: var(--bg-panel, var(--bg)); } .context-menu { background: var(--bg-panel); }"
      )
    ).toEqual(['.context-menu：background 是 ["var(--bg-panel, var(--bg))","var(--bg-panel)"]']);
  });

  it("panelBackgroundProblems 只認 selector 剛好相同的頂層規則自己的 background", () => {
    const check = (sample: string) => panelBackgroundProblems(sample, [".context-menu"]);
    const notFound = [".context-menu：找不到 selector 剛好相同的頂層規則"];

    expect(check(".context-menu, .popover { background: var(--bg-panel, var(--bg)); }")).toEqual(
      notFound
    );
    expect(check("@media screen { .context-menu { background: var(--bg-panel, var(--bg)); } }")).toEqual(
      notFound
    );
    expect(check("/* .context-menu { background: var(--bg-panel, var(--bg)); } */")).toEqual(notFound);
    expect(
      check(".context-menu { position: fixed; & .inner { background: var(--bg-panel, var(--bg)); } }")
    ).toEqual([".context-menu：background 是 []"]);
  });

  it("unlistedUnguardedBackgrounds 抓得到定位和背景分寫在兩條規則的浮層", () => {
    // 照 .settings-overlay／.settings-card 的寫法：position 在外層 overlay，背景在自己沒有 position 的卡片上
    const sample = `
.about-overlay { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.45); }
.about-card { background: var(--bg-panel); }
.about-panel { position: fixed; & .about-body { background: var(--bg-inset); } }
`;

    expect(unlistedUnguardedBackgrounds(sample)).toEqual([
      ".about-card：background: var(--bg-panel)",
      ".about-panel › & .about-body：background: var(--bg-inset)",
    ]);
  });

  it("unlistedUnguardedBackgrounds 抓得到改寫浮層背景的規則、background-color、@media 裡的與函式裡的", () => {
    const sample = `
body[data-mode="read"] .context-menu { background: var(--bg-panel); }
.about-card { background: var(--bg-panel, var(--bg)); background-color: var(--bg-inset); }
@media (max-width: 600px) {
  .sheet { BACKGROUND-COLOR: var(--bg-inset) !important; }
}
.toast { background: color-mix(in srgb, var(--bg-bar) 80%, transparent); }
.chip { background: var(--bg-panel, var(--bg-inset)); }
`;

    expect(unlistedUnguardedBackgrounds(sample)).toEqual([
      'body[data-mode="read"] .context-menu：background: var(--bg-panel)',
      ".about-card：background-color: var(--bg-inset)",
      "@media (max-width: 600px) › .sheet：background-color: var(--bg-inset) !important",
      ".toast：background: color-mix(in srgb, var(--bg-bar) 80%, transparent)",
      ".chip：background: var(--bg-panel, var(--bg-inset))",
    ]);
  });

  it("unlistedUnguardedBackgrounds 只豁免三套內建主題：自訂主題 id、半截前綴、混了其他 selector 的清單都要抓", () => {
    const sample = `
html[data-theme="custom"] .x { background: var(--bg-panel); }
html[data-theme="inkstone-dark"] .x { background: var(--bg-panel); }
[data-theme="inkstone"] .x { background: var(--bg-panel); }
html[data-theme="inkstone"] .x, .about-card { background: var(--bg-panel); }
`;

    expect(unlistedUnguardedBackgrounds(sample)).toEqual([
      'html[data-theme="custom"] .x：background: var(--bg-panel)',
      'html[data-theme="inkstone-dark"] .x：background: var(--bg-panel)',
      '[data-theme="inkstone"] .x：background: var(--bg-panel)',
      'html[data-theme="inkstone"] .x, .about-card：background: var(--bg-panel)',
    ]);
  });

  it("unlistedUnguardedBackgrounds 的白名單只豁免頂層規則，包在其他規則或 at-rule 裡的同名規則照樣抓", () => {
    const sample = `
.tab { background: var(--bg-inset); }
.about-overlay { .tab { background: var(--bg-panel) } }
@media print { .tab { background: var(--bg-inset) } }
`;

    // 頂層的 .tab 在白名單上放行，另外兩條 selector 也是 .tab，但包在別的區塊裡
    expect(unlistedUnguardedBackgrounds(sample)).toEqual([
      ".about-overlay › .tab：background: var(--bg-panel)",
      "@media print › .tab：background: var(--bg-inset)",
    ]);
  });

  it("unlistedUnguardedBackgrounds 對內建主題專屬、白名單上的頂層規則、帶 fallback 的規則回空", () => {
    const valid = `
/* .ghost { background: var(--bg-panel); } 在註解裡，不算 */
html[data-theme="inkstone"] #toolbar { background: var(--bg-bar); }
html[data-theme="office-97"] .about-card { background-color: var(--bg-panel); }
html[data-theme="vol-de-nuit"] .a,
html[data-theme="vol-de-nuit"] .b { background: var(--bg-inset); }
@media print { html[data-theme="inkstone"] #toc { background: var(--bg-bar); } }
.tab { background: var(--bg-inset); }
#toolbar button { background: var(--bg-panel); }
.about-card { background: var(--bg-panel, var(--bg)); border-color: var(--bg-panel); }
.toast { background: color-mix(in srgb, var(--bg-bar, var(--bg)) 80%, transparent); }
.about-overlay { position: fixed; background: var(--bg); }
`;

    // 樣本裡確實有用了沒有 fallback 底色的規則，回空不是因為什麼都沒找到
    expect(rulesWithUnguardedBackground(valid).map(pathOf)).toEqual([
      'html[data-theme="inkstone"] #toolbar',
      'html[data-theme="office-97"] .about-card',
      'html[data-theme="vol-de-nuit"] .a,\nhtml[data-theme="vol-de-nuit"] .b',
      '@media print › html[data-theme="inkstone"] #toc',
      ".tab",
      "#toolbar button",
    ]);
    expect(unlistedUnguardedBackgrounds(valid)).toEqual([]);
  });

  it("unlistedUnguardedBackgrounds 抓得到先存進自訂屬性再給背景引用的底色，在外層宣告讓內層繼承的也算", () => {
    // 背景宣告的值是 var(--card-bg)，看不到底色變數，要靠自訂屬性那條宣告抓
    const sameRule = ".about-card { --card-bg: var(--bg-panel); background: var(--card-bg); }";
    expect(unlistedUnguardedBackgrounds(sameRule)).toEqual([".about-card：--card-bg: var(--bg-panel)"]);
    // --card-bg 不是主題變數，H3 不報，這個洞只有 H2 補得到
    expect(misplacedThemeVarRules(sameRule)).toEqual([]);

    // 外層宣告、卡片繼承來用：報宣告自訂屬性的那條規則
    expect(
      unlistedUnguardedBackgrounds(
        ".about-overlay { --card-bg: var(--bg-inset); } .about-card { background: var(--card-bg); }"
      )
    ).toEqual([".about-overlay：--card-bg: var(--bg-inset)"]);

    // 自訂屬性名照原樣回報、大小寫有別；函式裡的、巢狀規則裡的也算
    expect(
      unlistedUnguardedBackgrounds(`
.sheet { --Sheet-BG: color-mix(in srgb, var(--bg-bar) 80%, transparent); }
.about-panel { --gap: 8px; & .about-body { --body-bg: var(--bg-inset); } }
`)
    ).toEqual([
      ".sheet：--Sheet-BG: color-mix(in srgb, var(--bg-bar) 80%, transparent)",
      ".about-panel › & .about-body：--body-bg: var(--bg-inset)",
    ]);
  });

  it("unlistedUnguardedBackgrounds 對主題變數區塊裡引用底色的自訂屬性：內建主題豁免、非內建照樣抓，只寫字面值的不算", () => {
    const sample = `
html[data-theme="inkstone"] { --bg-bar: var(--bg-panel); }
html[data-theme="dusk"] { --bg: #14161f; --bg-panel: #1b1e2b; }
html[data-theme="custom"] { --bg-bar: var(--bg-panel); }
`;

    // 引用底色的兩條都掃得到，inkstone 那條沒回報靠的是內建主題豁免；只寫字面值的 dusk 本來就掃不到
    expect(rulesWithUnguardedBackground(sample).map(pathOf)).toEqual([
      'html[data-theme="inkstone"]',
      'html[data-theme="custom"]',
    ]);
    expect(unlistedUnguardedBackgrounds(sample)).toEqual([
      'html[data-theme="custom"]：--bg-bar: var(--bg-panel)',
    ]);
  });

  it("unlistedUnguardedBackgrounds 對帶 fallback、不含底色變數的自訂屬性回空", () => {
    // 對照：同一個自訂屬性拿掉 fallback 就報，下面回空不是因為自訂屬性沒在檢查
    expect(unlistedUnguardedBackgrounds(".x { --card-bg: var(--bg-panel); }")).toEqual([
      ".x：--card-bg: var(--bg-panel)",
    ]);
    expect(unlistedUnguardedBackgrounds(".x { --card-bg: var(--bg-panel, var(--bg)); }")).toEqual([]);
    expect(unlistedUnguardedBackgrounds(".x { --gap: 8px; --tint: var(--accent); }")).toEqual([]);
  });

  it("unlistedUnguardedBackgrounds 的白名單只豁免背景宣告，白名單上頂層規則宣告的自訂屬性照樣抓", () => {
    // 同一個 .tab 的 background 照舊放行：掃描找得到它，回空靠的是白名單豁免
    const background = ".tab { background: var(--bg-inset); }";
    expect(rulesWithUnguardedBackground(background).map(pathOf)).toEqual([".tab"]);
    expect(unlistedUnguardedBackgrounds(background)).toEqual([]);

    // 自訂屬性會往下繼承，浮在內容上的子元件拿來當背景時又會透明，白名單不豁免
    expect(unlistedUnguardedBackgrounds(".tab { --tab-bg: var(--bg-inset); }")).toEqual([
      ".tab：--tab-bg: var(--bg-inset)",
    ]);
    // 兩種寫在同一條規則：背景放行，只報自訂屬性
    expect(
      unlistedUnguardedBackgrounds(".tab { --tab-bg: var(--bg-inset); background: var(--bg-panel); }")
    ).toEqual([".tab：--tab-bg: var(--bg-inset)"]);
  });

  it("staleAllowlistEntries 抓得到白名單上已經帶 fallback、背景不再用底色變數、或找不到的 selector", () => {
    const sample = `
/* .gone { background: var(--bg-panel); } 在註解裡，不算 */
.tab { background: var(--bg-inset); }
.settings-value { background: var(--bg-inset, var(--bg)); }
#recent-list { background: var(--bg); border-color: var(--bg-panel); }
@media print { #preview pre { background: var(--bg-inset); } }
`;

    // #preview pre 只有包在 @media 裡的那條，白名單豁免不到它，算找不到
    expect(
      staleAllowlistEntries(sample, [".tab", ".settings-value", "#recent-list", "#preview pre", ".gone"])
    ).toEqual([
      `.settings-value：${STALE_NO_UNGUARDED_BG}`,
      `#recent-list：${STALE_NO_UNGUARDED_BG}`,
      "#preview pre：找不到 selector 剛好相同的頂層規則",
      ".gone：找不到 selector 剛好相同的頂層規則",
    ]);
    // 同一份樣本只問還用得到的條目就回空，證明上面那些不是什麼都報
    expect(staleAllowlistEntries(sample, [".tab"])).toEqual([]);
  });

  it("staleAllowlistEntries 只看頂層：頂層已帶 fallback、只剩巢狀的同名規則沒帶時，條目算過期", () => {
    expect(
      staleAllowlistEntries(
        ".tab { background: var(--bg-inset, var(--bg)); } @media print { .tab { background: var(--bg-inset); } }",
        [".tab"]
      )
    ).toEqual([`.tab：${STALE_NO_UNGUARDED_BG}`]);
    // 反過來，頂層沒帶 fallback、巢狀的帶了，條目還有用
    expect(
      staleAllowlistEntries(
        ".tab { background: var(--bg-inset); } @media print { .tab { background: var(--bg-inset, var(--bg)); } }",
        [".tab"]
      )
    ).toEqual([]);
  });

  it("staleAllowlistEntries 只看背景宣告：自訂屬性用了沒有 fallback 的底色，不能讓條目算還用得到", () => {
    // 白名單不豁免自訂屬性，條目只對背景宣告有用；這裡背景只引用 var(--tab-bg)，條目算過期
    expect(
      staleAllowlistEntries(".tab { --tab-bg: var(--bg-inset); background: var(--tab-bg); }", [".tab"])
    ).toEqual([`.tab：${STALE_NO_UNGUARDED_BG}`]);
    // 對照：背景宣告自己用了沒有 fallback 的底色，條目還有用
    expect(
      staleAllowlistEntries(".tab { --tab-bg: var(--bg-inset); background: var(--bg-inset); }", [".tab"])
    ).toEqual([]);
  });

  it("allowlistPanelOverlaps 抓得到白名單裡的浮層，selector 清單裡的其中一段也算", () => {
    expect(
      allowlistPanelOverlaps([
        ".tab",
        ".context-menu",
        ".settings-value, .settings-card",
        "#editor,\n#preview",
        ".context-menu-item",
      ])
    ).toEqual([".context-menu", ".settings-value, .settings-card"]);
  });

  it("misplacedThemeVarRules 抓得到 :root、[data-theme] 這類不是單一主題區塊的頂層 selector", () => {
    expect(misplacedThemeVarRules(":root { --bg-panel: var(--bg); }")).toEqual([":root：--bg-panel"]);
    expect(misplacedThemeVarRules("[data-theme] { --line: #2a2f42; }")).toEqual([
      "[data-theme]：--line",
    ]);
    expect(misplacedThemeVarRules(':root, html[data-theme="demo"] { --bg: #14161f; }')).toEqual([
      ':root, html[data-theme="demo"]：--bg',
    ]);
    expect(misplacedThemeVarRules('html[data-theme="demo"] body { --fg: #e6e9f0; }')).toEqual([
      'html[data-theme="demo"] body：--fg',
    ]);
    expect(
      misplacedThemeVarRules("html { --bg-bar: Canvas; --reading-size: 15px; --cinnabar: #b3402a; }")
    ).toEqual(["html：--bg-bar, --cinnabar"]);
  });

  it("misplacedThemeVarRules 抓得到包在 @media、@layer 與 CSS nesting 裡的宣告", () => {
    expect(
      misplacedThemeVarRules(
        '@media (prefers-color-scheme: dark) { html[data-theme="demo"] { --bg: #14161f; } }'
      )
    ).toEqual(['@media (prefers-color-scheme: dark) › html[data-theme="demo"]：--bg']);
    expect(
      misplacedThemeVarRules('@layer base { html[data-theme="demo"] { --fg: #000000; } }')
    ).toEqual(['@layer base › html[data-theme="demo"]：--fg']);
    expect(
      misplacedThemeVarRules(
        'html[data-theme="demo"] { --bg: #ffffff; & body { --bg-panel: #f5f2eb; } }'
      )
    ).toEqual(['html[data-theme="demo"] › & body：--bg-panel']);
    expect(
      misplacedThemeVarRules(
        'html[data-theme="demo"] { --bg: #ffffff; @media (prefers-color-scheme: dark) { --bg: #14161f; } }'
      )
    ).toEqual(['html[data-theme="demo"] › @media (prefers-color-scheme: dark)：--bg']);
  });

  it('misplacedThemeVarRules 對只在頂層 html[data-theme="…"] 宣告主題變數的樣本回空', () => {
    const valid = `
/* :root { --bg-panel: var(--bg); } 在註解裡，不算 */
html[data-theme="demo"] { --bg: #ffffff; --fg: #000000; --bg-bar: #f1ede3; }
html[data-theme="dusk"] { --bg-panel: #1b1e2b; --font-ui: "Space Mono", monospace; }
html[data-theme="demo"] #toolbar { border-color: var(--line); }
@media print { #preview { color: var(--fg); --reading-size: 12pt; } }
@keyframes drift { 0% { opacity: 0; } 100% { opacity: 1; } }
`;

    // 樣本裡確實有宣告主題變數的規則，回空不是因為什麼都沒找到
    expect(
      allRules(stripComments(valid))
        .filter((rule) => themeVarsDeclaredIn(rule.body).length > 0)
        .map(pathOf)
    ).toEqual(['html[data-theme="demo"]', 'html[data-theme="dusk"]']);
    expect(misplacedThemeVarRules(valid)).toEqual([]);
  });

  it("themeVarPropertyRules 抓得到替主題變數註冊的 @property，包在 @layer 裡的也算", () => {
    expect(
      themeVarPropertyRules('@property --bg { syntax: "<color>"; inherits: true; initial-value: #fff; }')
    ).toEqual(["--bg"]);
    expect(
      themeVarPropertyRules(
        '@layer base { @PROPERTY --bg-panel{ syntax: "<color>"; inherits: true; initial-value: #1b1e2b; } }'
      )
    ).toEqual(["--bg-panel"]);
  });

  it("themeVarPropertyRules 對不是主題變數的 @property 與註解裡的 @property 回空", () => {
    const valid = `
/* @property --bg { syntax: "<color>"; inherits: true; initial-value: #fff; } 在註解裡，不算 */
@property --reading-size { syntax: "<length>"; inherits: true; initial-value: 15.5px; }
@property --bg-panel-glow { syntax: "<color>"; inherits: false; initial-value: transparent; }
`;

    // 樣本裡確實有 @property，回空不是因為 regex 什麼都沒比對到
    expect(firstGroups(stripComments(valid), PROPERTY_AT_RULE)).toEqual([
      "--reading-size",
      "--bg-panel-glow",
    ]);
    expect(themeVarPropertyRules(valid)).toEqual([]);
  });

  it("unknownThemeScopedVars 抓得到主題變數區塊裡名單外的自訂屬性，非內建主題 id、大小寫不同的也算", () => {
    expect(
      unknownThemeScopedVars('html[data-theme="inkstone"] { --bg: #ffffff; --bg-popover: #eeeeee; }')
    ).toEqual(['html[data-theme="inkstone"]：--bg-popover']);
    // 不是內建主題 id 的主題區塊一樣要封閉
    expect(unknownThemeScopedVars('html[data-theme="dusk"] { --glow: 1px; }')).toEqual([
      'html[data-theme="dusk"]：--glow',
    ]);
    // 自訂屬性名大小寫有別：--BG 是另一個變數，不是 --bg，照原樣回報
    expect(unknownThemeScopedVars('html[data-theme="inkstone"] { --BG: #ffffff; }')).toEqual([
      'html[data-theme="inkstone"]：--BG',
    ]);
    // 多個區塊、多個名單外的變數，依出現順序全報
    expect(
      unknownThemeScopedVars(`
html[data-theme="inkstone"] { --bg-popover: #eeeeee; --fg: #000000; --glow: 1px; }
html[data-theme="dusk"] { --bg: #14161f; --Bg-Bar: #1b1e2b; }
`)
    ).toEqual([
      'html[data-theme="inkstone"]：--bg-popover',
      'html[data-theme="inkstone"]：--glow',
      'html[data-theme="dusk"]：--Bg-Bar',
    ]);
  });

  it("unknownThemeScopedVars 抓得到只在某些主題下才有值的四種寫法：主題下的子規則、@media 包住的主題區塊、主題區塊裡的巢狀規則、幾套主題寫成一串 selector", () => {
    const child = 'html[data-theme="inkstone"] body { --bg-popover: #eeeeee; }';
    const wrapped =
      '@media (prefers-color-scheme: dark) { html[data-theme="inkstone"] { --bg-popover: #eeeeee; } }';
    const nested = 'html[data-theme="inkstone"] { --bg: #ffffff; & body { --bg-popover: #eeeeee; } }';
    const list = 'html[data-theme="inkstone"], html[data-theme="office-97"] { --bg-popover: #eeeeee; }';

    expect(unknownThemeScopedVars(child)).toEqual(['html[data-theme="inkstone"] body：--bg-popover']);
    expect(unknownThemeScopedVars(wrapped)).toEqual([
      '@media (prefers-color-scheme: dark) › html[data-theme="inkstone"]：--bg-popover',
    ]);
    expect(unknownThemeScopedVars(nested)).toEqual([
      'html[data-theme="inkstone"] › & body：--bg-popover',
    ]);
    expect(unknownThemeScopedVars(list)).toEqual([
      'html[data-theme="inkstone"], html[data-theme="office-97"]：--bg-popover',
    ]);
    // 這四種 H3 都不報（--bg-popover 不是主題變數，nested 的 --bg 在頂層主題區塊上合法），只有 H5 擋得到
    expect([child, wrapped, nested, list].flatMap((sample) => misplacedThemeVarRules(sample))).toEqual([]);
  });

  it("unknownThemeScopedVars 認得 :root[data-theme]、[data-theme] 開頭、大寫 DATA-THEME，與外層 at-rule 裡的 data-theme", () => {
    expect(unknownThemeScopedVars(':root[data-theme="inkstone"] { --bg-popover: #eeeeee; }')).toEqual([
      ':root[data-theme="inkstone"]：--bg-popover',
    ]);
    expect(unknownThemeScopedVars('[data-theme="x"] .a { --glow: 1px; }')).toEqual([
      '[data-theme="x"] .a：--glow',
    ]);
    // HTML 的屬性名不分大小寫，[DATA-THEME="inkstone"] 一樣只在那套主題下選得到
    expect(unknownThemeScopedVars('[DATA-THEME="inkstone"] .a { --glow: 1px; }')).toEqual([
      '[DATA-THEME="inkstone"] .a：--glow',
    ]);
    // data-theme 寫在外層 at-rule 的開頭，裡面的規則也限定主題
    expect(unknownThemeScopedVars('@scope ([data-theme="inkstone"]) { .a { --glow: 1px; } }')).toEqual([
      '@scope ([data-theme="inkstone"]) › .a：--glow',
    ]);
  });

  it("unknownThemeScopedVars 跟 H3 分工：宣告主題變數的歸 H3、名單外的歸 H5，同一條規則兩邊各報各的", () => {
    // @media 包住的主題區塊只宣告名單外的變數：H3 不報，H5 報
    const onlyUnknown = '@media print { html[data-theme="inkstone"] { --bg-popover: #eeeeee; } }';
    expect(unknownThemeScopedVars(onlyUnknown)).toEqual([
      '@media print › html[data-theme="inkstone"]：--bg-popover',
    ]);
    expect(misplacedThemeVarRules(onlyUnknown)).toEqual([]);

    // 同時宣告 --bg：H3 報 --bg，H5 只報名單外的那個
    const mixed = '@media print { html[data-theme="inkstone"] { --bg: #ffffff; --bg-popover: #eeeeee; } }';
    expect(misplacedThemeVarRules(mixed)).toEqual(['@media print › html[data-theme="inkstone"]：--bg']);
    expect(unknownThemeScopedVars(mixed)).toEqual([
      '@media print › html[data-theme="inkstone"]：--bg-popover',
    ]);

    // 主題區塊裡的巢狀規則也一樣：--bg-panel 歸 H3，--glow 歸 H5
    const nested =
      'html[data-theme="inkstone"] { --bg: #ffffff; & body { --bg-panel: #eeeeee; --glow: 1px; } }';
    expect(misplacedThemeVarRules(nested)).toEqual(['html[data-theme="inkstone"] › & body：--bg-panel']);
    expect(unknownThemeScopedVars(nested)).toEqual(['html[data-theme="inkstone"] › & body：--glow']);
  });

  it("unknownThemeScopedVars 對只宣告 THEME_VARS 的限定主題規則、不限定主題的規則回空", () => {
    const valid = `
/* html[data-theme="ghost"] { --glow: 1px; } 在註解裡，不算 */
html[data-theme="demo"] { --bg: #ffffff; /* --bg-popover: #eeeeee; 註解裡的不算 */ --fg: #000000; }
html[data-theme="dusk"] { --bg-panel: #1b1e2b; color-scheme: dark; }
html[data-theme="demo"] #toolbar { border-color: var(--line); }
.about-card { --card-bg: #ffffff; }
@media print { .about-card { --card-bg: #ffffff; } }
`;

    // 樣本裡確實有限定主題的規則，回空不是因為什麼都沒找到；.about-card 兩條不限定主題，不在裡面
    expect(themeScopedRules(valid).map(pathOf)).toEqual([
      'html[data-theme="demo"]',
      'html[data-theme="dusk"]',
      'html[data-theme="demo"] #toolbar',
    ]);
    expect(unknownThemeScopedVars(valid)).toEqual([]);
    // 對照：.about-card 的 --card-bg 改成限定主題就報。不限定主題的規則對每一套主題都有值，不歸 H5，
    // 值用到沒有 fallback 的底色時由 H2 管
    expect(unknownThemeScopedVars('html[data-theme="demo"] .about-card { --card-bg: #ffffff; }')).toEqual([
      'html[data-theme="demo"] .about-card：--card-bg',
    ]);
  });

  it("panelBgVarsOutsideThemeVars 抓得到 PANEL_BG_VARS 裡不在 THEME_VARS 的名字", () => {
    const themeVars = new Set(["--bg", "--bg-panel", "--bg-inset", "--fg"]);

    expect(panelBgVarsOutsideThemeVars(new Set(["--bg-panel", "--bg-popover"]), themeVars)).toEqual([
      "--bg-popover",
    ]);
    // 名字打錯、大小寫不同也算不在名單上
    expect(panelBgVarsOutsideThemeVars(new Set(["--bg-pannel", "--BG-INSET"]), themeVars)).toEqual([
      "--bg-pannel",
      "--BG-INSET",
    ]);
    expect(panelBgVarsOutsideThemeVars(new Set(["--bg-panel", "--bg-inset"]), themeVars)).toEqual([]);
  });

  it("bgVarsMissingFromPanelBgVars 抓得到 --bg- 開頭卻不在 PANEL_BG_VARS 的變數，--bg 本身不算", () => {
    const panelBgVars = new Set(["--bg-panel", "--bg-inset"]);

    const withPopover = new Set(["--bg", "--bg-panel", "--bg-inset", "--bg-popover", "--fg"]);
    expect(bgVarsMissingFromPanelBgVars(withPopover, panelBgVars)).toEqual(["--bg-popover"]);

    // --bg 不在 PANEL_BG_VARS 也不報：它不是 --bg- 開頭；--fg、--accent-bg 這類不是 --bg- 開頭的也不報
    const covered = new Set(["--bg", "--bg-panel", "--bg-inset", "--fg", "--accent-bg"]);
    expect(bgVarsMissingFromPanelBgVars(covered, panelBgVars)).toEqual([]);
  });
});
