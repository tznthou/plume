# CHANGELOG

[中文](CHANGELOG.md)

This file tracks notable changes to Plume. Format inspired by [Keep a Changelog](https://keepachangelog.com); versions follow [SemVer](https://semver.org).

## [Unreleased]

## [0.17.2] - 2026-12-29

### Changed

- Saving over an existing file now needs room on the disk for a whole extra copy of the new content. The old way emptied the original first and then wrote, so on a nearly full disk some files could still just squeeze in; the same save may now fail with a "no space" error, and the original stays as it was

### Fixed

- The list of approved Codex folders is now written to a temporary file in full and only then swapped in. If the app was force-quit or the disk filled up mid-write, it used to leave a half-written file behind, and on the next launch every Codex folder lost its approval
- If the approved-folder list cannot be saved when you open or remove a Codex folder, you now get an error and the folder stays as it was. It used to fail silently: opening seemed to work this time, but after restarting the app the folder was still in the sidebar and listed no files
- The language packs and theme templates seeded on first launch are now also written in full before they appear. An interrupted write used to leave a half-written file, and since the file then existed, it was never seeded again
- When a custom theme did not set the panel color (`--bg-panel`), the elements that float over the content (the context menu, the export menu, toolbar button tooltips, the settings panel, the keyboard shortcuts panel and the "Exit Fullscreen" button) got a transparent background and overlapped the text beneath them. These elements now use the theme's background color (`--bg`) instead; a theme that does not set `--bg` either behaves as before. The built-in themes and the bundled theme templates all set `--bg-panel`, so they look the same as before
- Pressing `⌘Q` or choosing "Quit Plume" from the menu now asks whether to save when there are unsaved changes, just like the window's close button; if the window is minimized, it is restored first. It used to quit right away, and unsaved text was lost
- A failed save no longer empties the original file. The new content is now written in full to a temporary file, and only then is the system asked to swap it in, so if the disk is full or the write fails partway, the original stays as it was. The original used to be emptied first, so a failure at that point lost it. A few files can still only be written in place; see Known limitations below
- After saving to a tab's own file fails, the tab is marked unsaved and closing it asks again. A tab without edits used to still look saved after a failed save, and could be closed without a question
- Text typed while a save is in progress is no longer treated as saved. The tab stays unsaved; if you were closing the tab, closing the window or quitting at the time, that stops, and closing again asks again. That text used to disappear on close without a question
- If a tab is closed from elsewhere while closing the window is asking about unsaved tabs one by one, it is now skipped. The app used to ask about it anyway, and choosing to save wrote another tab's content into its file
- When the recent files list cannot be written to disk, opening, saving and closing are no longer interrupted. "Open Failed" used to appear even though the file could be read
- In the Codex dropdown, "Switch Codex…" and "No Codex Yet" now follow the interface language. They used to be in Traditional Chinese whatever language you chose

### Security

- Five frontend packages are updated to versions that fix published security advisories; they turn Markdown into what you see, block malicious content and draw mermaid diagrams: dompurify 3.4.9 → 3.5.2 (GHSA-cmwh-pvxp-8882, GHSA-55q2-fjhq-7xh7, GHSA-c2j3-45gr-mqc4, GHSA-6688-9rhm-gjv2, GHSA-c6gr-qvv4-5v3f, GHSA-cg2g-xh64-v4q7, GHSA-mrv2-3pqr-j5jr, GHSA-qm7q-q8h9-jg8q, GHSA-hrxw-jjj6-2g2j), markdown-it 14.2.0 → 14.4.1 (GHSA-r7fv-28h4-cvq7, GHSA-vfgh-jcmw-g37q, GHSA-gfr2-rv44-r23c, GHSA-253c-mchw-3w2r), linkify-it 5.0.1 → 5.0.5 (GHSA-v245-v573-v5vm), mermaid 11.15.0 → 11.17.2 (GHSA-c4c3-pg64-4m4v, GHSA-6x64-9x62-f2gx, GHSA-3rrr-jr9j-h3q3, GHSA-2v8p-3f2j-5mp7, GHSA-rhh3-jpg6-66xh), es-toolkit 1.47.1 → 1.54.0 (GHSA-mc5p-3gj7-h877). v0.17.1 ships the old versions
- Two Rust dependencies are updated to versions that fix memory safety problems: anyhow 1.0.102 → 1.0.105 (RUSTSEC-2026-0190), tokio 1.52.3 → 1.54.2 (RUSTSEC-2026-0386). v0.17.1 ships the old versions

### Known limitations

- Language packs or theme templates already corrupted before this version are not repaired automatically: the app cannot tell a half-written file from one you were halfway through editing. Delete that file and it is seeded again on the next launch
- On Windows, if antivirus software happens to hold the temporary file of the approved-folder list, opening or removing a Codex folder may show an error. This is inferred from the code and has not been tested on Windows
- Seeding language packs and theme templates needs a file system with hard link support. The app folder lives on the system disk, so this rarely matters; on a drive without hard links, such as FAT or exFAT, seeding fails: the interface falls back to the app's built-in text, and the theme templates do not appear in the list
- Apart from the floating elements above, places that use variables such as the panel, secondary text and border colors still have no value when a custom theme leaves those variables out: backgrounds show the color beneath them, text keeps the color of the element around it, and borders and dividers disappear or take the text color. There are deliberately no global defaults for them: global defaults would override the colors that some custom themes setting only a few variables get by inheritance, and make those themes harder to read than they are now
- Quitting from the Dock, logging out or shutting down on macOS, and logging out or shutting down on Windows, still do not ask, and unsaved changes are lost. This has to wait for support in the underlying window library Plume uses
- Some files cannot be saved by swapping the original, for example when the folder does not allow new files, the file may not be deleted, or another program has it open on Windows. These are written in place instead: the app first checks that there is enough room, but if the write fails partway, the original may still be damaged. If that happens, the error message tells you to save a copy first
- Network drives have not been tested. Judging from public source code, if an SMB network drive on macOS wrongly reports that it is out of space, files that have to be written in place cannot be saved, and the original is untouched; NFS cannot report its free space, so those files are written in place as before
- On Windows, the question before quitting, normal saving, and saving a file that another program has open have been tested by hand with the packaged app; a full disk or a save that fails partway has not been tried on a real Windows machine
- Exporting HTML still empties the old file before writing. If exporting over an existing file fails, the old copy is damaged and has to be exported again
- If the app is force-quit during a save, it may leave temporary files behind, with names like `plume-save` or `plume-unsaved-….md` on macOS and `.plume-save….tmp` on Windows. On Windows, if this happens in the middle of the swap, the original may be left under a name like `.plume-backup….tmp`. These files are not cleaned up or restored automatically
- If a file has hard links (several file names sharing the same content), only the name you opened has the new content after saving; the other names keep the old content
- On macOS, a file hidden with `chflags hidden` is no longer hidden after saving. Saving to an external disk leaves a hidden folder named `.TemporaryItems`, created by the system, at the root of that disk

## [0.17.1] - 2026-12-12

### Security

- Three Rust dependencies are updated to versions that fix published security advisories: cookie 0.18.1 → 0.18.4 (RUSTSEC-2026-0594), serde_json 1.0.150 → 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659), url 2.5.8 → 2.5.9 (RUSTSEC-2026-0592). The supply chain check (cargo audit) flagged these advisories while v0.17.0 was being released; v0.16.1 and v0.17.0 both ship the old versions

## [0.17.0] - 2026-12-12

### Added

- The settings panel has a new "Custom Themes" row with two new buttons; "Open Themes Folder", previously in the "Design" row, has moved here too, so the "Design" row no longer wraps in the English and Japanese interfaces. Until now, adding a custom theme meant opening the themes folder and dropping a file in by hand
- "Import Theme File…" picks a `.css` file, copies it into the themes folder and switches to it. If the file is copied but cannot be loaded (for example, it is not UTF-8 encoded, or it loads external resources with `@import` or URLs), you get a notice instead of nothing happening
- "Copy Current Theme as Template" takes the colors and fonts of the Night Flight or Inkstone theme you are using, writes them to `vol-de-nuit-custom.css` / `inkstone-custom.css`, and opens the themes folder so you can edit the file. It does not switch to the template: a template holds colors and fonts only, without the built-in themes' paper texture, dial, seal and other details, so it would look plainer than the original
- Templates exist for Night Flight and Inkstone only. While Office 97 or a custom theme is active, "Copy Current Theme as Template" is disabled; with "Auto", it copies whichever of the two is currently showing
- Importing refuses to overwrite: if the themes folder already has a file with that name, you get an error and the file is left alone. Copying a template is stricter: "make sure no such file exists" and "write the file" are one indivisible step, so even a file another program writes under that name at the same instant is never overwritten. Template file names are fixed, so a file with the same name is most likely a custom theme you have already edited. Both report a failed write as a failure instead of passing for success

### Changed

- Read mode's column width now follows the reading font size. It used to be capped at 800px, so a larger font only meant fewer words per line, never a wider page. It is now 56em: about 868px at the default 15.5px, about 1344px at 24px. Compose mode keeps its 800px cap
- Secondary buttons in the settings panel now look disabled when they are (for example, while an update check is running)
- The settings panel is wider (380px → 480px)

### Fixed

- After switching the interface language, the update check result in the settings panel (checking, up to date, new version available, check failed) now switches to the new language too. It used to stay in the language that was active when you pressed "Check for Updates"
- Custom themes in the themes folder that load external resources with `@import` or URLs no longer appear in the theme list. The safety check rejects such a theme as a whole, yet it used to stay listed, and choosing it left the interface without a theme
- If such a theme was already selected, the app now falls back to Night Flight at startup instead of opening without a theme every time

### Known limitations

- Importing has a tiny window between its same-name check and the write: if another program creates a file with that name in exactly that instant, the file is overwritten. Copying a template has no such window
- "Copy Current Theme as Template" needs a file system with hard link support to guarantee it never overwrites. The themes folder lives on the system disk, so this rarely matters; on a drive without hard links, such as FAT or exFAT, copying always reports an error

## [0.16.1] - 2026-07-28

The app is byte-for-byte the same experience as 0.16.0. This release exists for one reason: so that Apple Silicon users can actually download an installer.

### Fixed

- The v0.16.0 download page was missing the Apple Silicon `.dmg` and `.app.tar.gz`. Three platform jobs were racing to create the release — x64 created one, Apple Silicon queried a second later, still couldn't see it, and created another. One version, two releases, with the Apple Silicon files stranded in a draft nobody could reach. Creating the release is now a single job that runs first; the platform jobs only upload, so there is nothing left to race over
- That rework was exercised end to end with a throwaway version tag before shipping this one: six artifacts present, one release per tag. The lesson from last time was that all five CI jobs went green while two artifacts silently went missing — a green run proves no step failed, not that everything shipped

### Changed

- Build toolchain versions are now declared inside the repo: Node in `.node-version`, Rust in `rust-toolchain.toml` (1.97.1), with CI reading both files directly. When building from source, `rustup` and `nvm`/`fnm` pick up the right versions on their own — no more matching numbers by hand against the docs

## [0.16.0] - 2026-07-27

### Added

- Simplified Chinese and Japanese locale packs, bringing the built-in set to four. Simplified Chinese uses mainland vocabulary rather than a character-shape conversion (新建／打开／保存／导出／撤销／粘贴／字号／标签页) and mainland quotation conventions; Japanese maps serif/sans to 明朝体/ゴシック体, and the night theme reuses the Japanese title of Saint-Exupéry's *Vol de Nuit*
- Locale tests now scan the `locales/` directory dynamically and assert that the frontend registry and the Rust seed list both keep up — miss any one of the three and that language silently breaks in some contexts

### Fixed

- The native menu hard-coded Traditional glyphs for the three writing modes, so switching to Simplified Chinese or Japanese left the menu showing 參／閱 while the toolbar showed 参／阅 (参／閲 in Japanese) — two different glyphs under one interface language. Glyphs now follow the language; the English interface keeps the CJK glyph, which is the recognition feature, with the English word as its footnote

### Security

- Filenames in the locales directory became object keys on the frontend without validation. That directory is user-writable and has a UI entry point, so dropping in a `__proto__.json` polluted `Object.prototype` at startup (Tauri's `freezePrototype` defaults to off and this project does not enable it). Prototype pollution is a known route to defeating sanitizers, and DOMPurify is precisely this project's XSS defense — inside a webview where XSS reaches IPC. Dangerous keys are now rejected in Rust, with a second guard on the frontend merge

### Known limitations

- The Japanese pack has not been reviewed by a native speaker; some wording (the product term 冊, and the three writing modes 撰／参／閲) is still unconfirmed

## [0.15.0] - 2026-07-26

### Added

- Tab hotkeys: `⌘⇧[` / `⌘⇧]` cycle through tabs, `⌘W` closes the current one, and a new Tabs menu carries them. Tabs were previously mouse-only unless you first moved focus to the tab strip — while writing, focus lives in the editor, so there was no keyboard route at all
- Honor the system "reduce motion" preference: interface transitions drop to zero (WCAG 2.3.3)

### Fixed

- The shortcut overlay and the settings panel both declared `aria-modal` without any focus management: focus never entered the panel, Tab walked out into the toolbar behind it, and closing left focus wherever it had wandered. Declaring a modal without trapping focus is worse than not declaring one — the screen reader hides the background as instructed while the keyboard is still standing in it. Focus is now held inside the panel (Tab cycles) and returned to where it started on close
- `<html lang>` did not follow the interface language, leaving screen readers to pronounce English UI with a Chinese voice
- The shortcut overlay overflowed short windows with no way to scroll, clipped at both top and bottom
- The shortcut overlay title was untranslated in the Traditional Chinese interface (since v0.12)
- Status bar gauges carried their accessible labels on elements with no semantics, where assistive tech ignores them

## [0.14.1] - 2026-07-26

### Security

- Custom theme CSS sanitizer rewritten from "strip in place" to "detect and reject the whole file": the in-place approach had bypassable exfiltration paths, and rewriting could corrupt legitimate CSS. The new fail-close design errs toward refusing to load, locked in by 19 attack-payload regression tests on the Rust side

### Fixed

- Inkstone theme: export dropdown hidden behind the tab bar, making Export PDF unreachable (stacking-context bug present since v0.11)

### Changed

- i18n source of truth consolidated into a single `locales/*.json` (embedded at compile time on both sides), fixing 25 keys that had drifted TS-only since v0.13 — seeded language-pack files are now complete
- "Open language pack / themes folder" now uses the official opener plugin API instead of hand-rolled per-platform commands
- Release CI now runs Rust tests (previously only frontend Vitest)

## [0.14.0] - 2026-07-24

### Added

- Per-tab editor history: each tab retains its own undo/redo stack, cursor position, and selection — switching away and back never loses edit history
- Context menu: right-click in the editor offers Cut/Copy/Paste/Select All; right-click in the preview offers Copy/Select All. Replaces the previous "disable native context menu" approach while still preventing the browser Reload that would destroy in-memory content
- Mermaid diagram PDF export: PDF export now lazy-loads mermaid to render diagrams as SVG instead of exporting raw source text
- Office 97 theme in menu: the built-in theme menu now includes Office 97, with full i18n support

### Fixed

- Preview/TOC/stats not updating after tab switch: `EditorView.setState()` does not trigger CM6 updateListener — added manual changeListeners firing
- Focus/Typewriter mode consistency across tabs: dimming state and menu checkbox stay in sync after tab switches

## [0.13.1] - 2026-07-23

### Fixed

- Office 97 theme export dropdown layout misalignment
- Missing TOC button SVG icon

## [0.13.0] - 2026-07-23

### Added

- Icon toolbar: all toolbar buttons replaced with SVG icons + tooltips for a cleaner look
- Settings panel: gear icon opens an overlay with theme selection, language switching, version display, and update checker
- Custom themes: users can place CSS files in `app_local_data_dir/themes/` to create custom themes. Three built-in templates included (Emerald Forest, Nordic Frost, Office 97)
- Update checker: one-click check for latest GitHub release in the settings panel, with platform- and architecture-aware download links
- Version injection: `__APP_VERSION__` injected at build time from `package.json` (dev) or CI tag (release), displayed in settings panel

### Security

- Custom theme CSS sanitization: `sanitize_theme_css()` blocks CSS exfiltration — only `data:` URIs allowed, external `url()` and `@import` stripped (case-insensitive + comment-prefix bypass protection)
- CSP additions: `connect-src https://api.github.com` (update checker), `img-src data:` (theme retro icons)
- `import_theme_file` rejects same-name overwrites, protecting existing custom themes
- `build.rs` ACL declarations fully synced with `invoke_handler` (11 commands)

### Fixed

- IPC serialization: `CustomTheme` struct now has `#[serde(rename_all = "camelCase")]`, fixing silent custom theme failure
- Settings overlay reduced-motion: `hideSettings()` falls back correctly when `transitionend` never fires
- Shortcuts overlay reduced-motion: same fix applied to `shortcuts.ts`
- Update checker timeout: 10s AbortController covers full response including body parsing
- macOS architecture detection: replaced unreliable `navigator.userAgent` with build-time `__APP_ARCH__` (CI injects from `matrix.rust-targets`); explicit x64 DMG matching for Intel Mac
- Removed dead code: `toggleTheme()` function and test, unused `#btn-toc` listener

### Acknowledgements

- Thanks to [@is90057](https://github.com/is90057) for contributing PR #17 (toolbar icon refactor, settings panel, custom themes, update checker)

## [0.12.0] - 2026-07-18

### Added

- Multi-language support (i18n): language selector with instant UI switching and persisted preference across sessions. Toolbar, native menus, dialogs, keyboard shortcuts overlay, and status bar are fully localized
- Locale pack system: Rust backend loads JSON locale files from `app_local_data_dir/locales/`, supporting user-customizable translations. Ships with Traditional Chinese and English
- Local image preview: relative image paths in Markdown render in the preview pane via Tauri's asset protocol for secure local file access
- Codex deletion: delete button in the codex sidebar removes a codex from the menu (does not delete the actual folder); switching to a missing codex prompts removal

### Security

- Asset protocol enabled without global scope — only dynamically authorized paths are accessible via asset URLs
- `grant_scope` remains single-file authorization, not directory-wide
- Three new custom commands: `load_locales`, `open_locales_dir`, `delete_codex_folder` (seven total)

### Acknowledgements

- Thanks to [@is90057](https://github.com/is90057) for contributing PR #16 (i18n architecture, language selector, localized dialogs, local image preview, codex import/delete)

## [0.11.0] - 2026-07-14

### Added

- Multi-tab editing: open multiple Markdown files simultaneously with tab switching, closing, dirty-state indicators (dot), and scroll-position restoration. Window close confirms each unsaved tab individually
- Export dropdown: the export button is now a dropdown menu with separate "Export HTML" and "Export PDF" options
- Context menu prevention: disables the native webview context menu to prevent accidental "Reload" which would destroy all in-memory editor content

### Acknowledgements

- Thanks to [@is90057](https://github.com/is90057) for contributing PR #15 (tab component + export dropdown). PDF export retains the v0.10.0 native print approach (vector PDF, selectable text); html2pdf.js dependency removed

## [0.10.0] - 2026-07-13

### Added

- PDF export: File > Export PDF (Cmd+P) produces vector PDF via the native macOS print dialog — text is selectable, searchable, and copyable, with zero external dependencies. Use the "PDF" dropdown at the bottom-left of the print dialog and choose "Save as PDF"

### Technical details

- Uses Tauri webview print IPC (`core:webview:allow-print`) instead of `window.print()` (unsupported in WKWebView)
- Exported content passes through the existing DOMPurify pipeline; security boundary unchanged
- KaTeX math exports as MathML (consistent with HTML export)
- Mermaid diagrams export as source text in this release; rendering support planned for a future version

## [0.9.1] - 2026-06-26

### Security

- Codex folder listing now sits behind an authorization gate (closing an XSS arbitrary-path enumeration gap): a new Rust command `pick_codex_root` holds the native folder picker on the Rust side, so only a folder the user picked by hand is approved for listing — the frontend cannot inject arbitrary paths. Approved folders are written to a private file (not via the store plugin or fs scope, so XSS cannot tamper with it) and persist across restarts; `list_codex_files` now accepts only approved codices. The load-bearing wall is unchanged — listing still opens no fs scope, and clicking a file still goes through the existing per-file grant (`grant_scope`). Custom commands go from three to four

### Changed

- After upgrading to this version, switching to a Codex you opened in an older version asks you to pick it once more via "Open Codex Folder" (the new authorization mechanism needs you to re-confirm the folder); it is remembered from then on

## [0.9.0] - 2026-06-23

### Added

- Codex folder file management: open a folder as a "Codex" — the sidebar lists every `.md` underneath in a nested tree, click to open. Mount several codices at once and switch via a dropdown, with each switch re-listing to reflect changes on disk. Read-only browsing — creating/deleting/renaming is left to your file manager; the app never takes directory write access. Open it from the toolbar "冊" button or File ▸ Open Codex Folder

### Changed

- Vol de Nuit fox illustration: when the Codex sidebar is open in Read or Split mode, the bottom-left fox moves to the bottom-right and mirrors horizontally so it no longer sits over the file tree; Compose mode (no sidebar) keeps it bottom-left

### Fixed

- Opening a Codex in Compose did nothing: Compose hides the sidebar, so opening a Codex there built the tree but left it hidden — it looked unresponsive. Opening a Codex now switches to Split and reveals the sidebar, since browsing a folder means leaving the immersive writing state

### Security

- Codex folder browsing uses a read-only listing: a new Rust command `list_codex_files` recursively returns the `.md` paths under a Codex and never opens a directory fs scope. "Can list a directory" stays separate from "can read its contents" — clicking a file still goes through the existing per-file grant (`grant_scope`), keeping the XSS load-bearing wall at zero added exposure. Custom commands go from two (`grant_scope`, `get_opened_urls`) to three

## [0.8.0] - 2026-06-19

### Added

- Three writing modes (Compose / Split / Read): the toolbar is now a three-way segmented switch, replacing the old read/edit toggle. **Compose** hides the preview and centers the editor for distraction-free writing; **Split** keeps the side-by-side editor and preview; **Read** hides the editor and centers the preview. New files open in Compose, existing files in Read, and Cmd/Ctrl+E jumps straight to Compose
- The View menu mirrors the three modes, marking the current one with ●

### Changed

- Positioning grows from "read-first, write-second" into reading and writing as equals: writing is no longer a sidecar to reading but its own immersive state (Compose), shaped by the same subtraction that defines the reading view
- Focus mode and Typewriter mode now belong to Compose only — disabled elsewhere and switched off automatically when you leave. In a split pane the preview drowns them out; they only earn their keep in immersive writing

### Fixed

- macOS app signing: added an ad-hoc signing config, fixing the "damaged app" Gatekeeper block that previously forced a manual `xattr` workaround after installing the dmg (0.7.0 dmgs remain affected; fixed from 0.8.0 — ad-hoc signing, not Apple notarization)

## [0.7.0] - 2026-06-18

### Added

- Native menu bar: native menus on macOS/Windows (Plume, File, Edit, View, Help) — file, edit, and view actions all have menu items with accelerators; Focus / Typewriter modes stay in sync as checked menu states
- Keyboard shortcuts overlay (Cmd+/): a floating cheat sheet listing every shortcut, showing ⌘ or Ctrl automatically per platform
- Auto theme: the theme toggle gains an "Auto" state that follows the system light/dark setting, switching between Vol de Nuit (dark) and Inkstone (light); the three states cycle Vol de Nuit → Inkstone → Auto
- Reading font preferences: in read mode, choose the body font (Default, Serif, Sans, Mono) and adjust size with ⌘=, ⌘-, ⌘0 to enlarge, shrink, or reset

## [0.6.0] - 2026-06-16

### Added

- Focus mode (Cmd+Shift+F): only the paragraph under the cursor is fully visible — the rest fades to 25% opacity. Paragraph boundaries follow blank lines and track the cursor in real time
- Typewriter mode (Cmd+T): the cursor line stays vertically centered at all times — text scrolls up as you type. Works even at the top of the document (50vh top padding + scrollPastEnd bottom padding)
- Copy as HTML (Cmd+Shift+C): renders the editor's Markdown to HTML and copies it to the clipboard, ready to paste into a CMS or blog editor. Documents with math are automatically converted to MathML
- Front matter hiding: YAML front matter blocks (wrapped in `---`) are stripped from the preview
- Footnotes: `[^1]` footnote syntax renders with a footnote section at the bottom of the preview — click a reference to jump to it
- Math rendering: inline `$...$` and display `$$...$$` math via KaTeX, lazy-loaded — files without math never load KaTeX

### Security

- KaTeX export path now has DOMPurify sanitization: `renderMathForExport` MathML output is sanitized the same way as the preview path
- KaTeX configured with `trust: false` + `maxSize: 20` to prevent malicious LaTeX macros

### Performance

- Release profile enables LTO + strip + codegen-units 1 + panic abort, shrinking the binary from ~11 MB to ~4.9 MB (−55%)

## [0.5.0] - 2026-06-15

### Added

- Mermaid diagram rendering: embed diagrams via ` ```mermaid ` fenced blocks — flowchart, sequence, class, ER, Gantt and more render as SVG in the preview pane. Read-only support: makes other people's diagrams visible without needing to edit them
- Diagram theme sync: dark (Vol de Nuit) and light (Inkstone) themes automatically switch mermaid color scheme; toggling the app theme redraws diagrams immediately

### Technical Notes

- mermaid.js is lazy-loaded: dynamically imported only when a mermaid block is first encountered — files without mermaid pay no bundle cost
- Security: mermaid runs with `securityLevel: "strict"` (internal DOMPurify + HTML encoding); post-render `cloneNode(true)` strips `addEventListener` bindings without a second DOMPurify pass (DOMPurify v3.1.7+ foreignObject mXSS mitigation strips diagram text labels)

## [0.4.0] - 2026-06-15

### Added

- Read-only mode as default: files open in full-width reading view (preview centered, max 800px). Click "編輯" in the toolbar or press Cmd/Ctrl+E to switch back to split-pane editing. New files go straight to edit mode
- Folder drop: drag a folder onto Plume and it automatically opens its README.md (case-insensitive match) — drop a project folder and see its README instantly
- Table of Contents (TOC): in read mode, click "目錄" to open a sidebar listing all h1–h6 headings with hierarchical indentation. Click any heading to smooth-scroll to it. Updates automatically on each edit
- Fullscreen reading: in read mode, click "全螢幕" to hide the toolbar and status bar, leaving just content and scrolling. A ✕ button at the top-right corner or Escape exits fullscreen. The TOC sidebar remains usable

### Security

- README paths discovered inside folders are canonicalized to resolve symlinks before granting fs scope, consistent with the direct-file security model
- Removed `data:` from CSP `img-src` — the noise texture lives in CSS `background-image` (not `<img>`), so the removal doesn't affect functionality but hardens defense-in-depth against potential DOMPurify SVG bypasses

### Changed

- The night-flight fox illustration repositions to the bottom-right corner (mirrored) in read mode to complement the full-width preview layout
- Inkstone panel background color unified into a `--bg-bar` CSS variable, replacing three hardcoded color values

## [0.3.0] - 2026-06-13

### Added

- Drag-and-drop file open: drop a `.md` file onto the window to open it. A themed accent-color border appears while hovering (instrument gold under Vol de Nuit, cinnabar under Inkstone), and unsaved changes trigger a save-or-discard dialog first
- OS file association: right-click a `.md` in Finder → "Open With" → Plume, or set Plume as the default handler. Double-clicking a `.md` launches Plume with the file loaded; doing so while Plume is already running opens the file in the existing window (macOS)

### Security

- Drag-and-drop and file-association paths bypass the dialog-based scope and instead go through a per-file Rust validation gate: the file must exist, be a regular file (not a directory or device), and its extension must still be `.md`/`.markdown` after resolving symlinks
- URLs received via `RunEvent::Opened` are filtered to markdown files on the Rust side before reaching the frontend

### Known Limitations

- Windows warm-start (double-clicking another `.md` while Plume is running) opens a second window instead of reusing the existing one — this requires `tauri-plugin-single-instance` to forward file paths to the running instance. macOS is unaffected (`RunEvent::Opened` handles warm-start natively)

## [0.2.1] - 2026-06-12

### Fixed

- Opening a file no longer leaves the preview stuck at the previous file's scroll position — previously, scrolling the preview to the bottom and then opening another file kept the new file's preview pinned to the bottom

### Security

- The exported HTML `<title>` is now escaped: it was the one interpolation point that bypassed sanitization. Impact is limited (the exported file opens in an external browser and can't reach the app's IPC), but it restores the "every output is sanitized" guarantee

### Accessibility

- Status-bar gauges (characters / lines / render time) and the unsaved indicator now expose screen-reader labels
- Inkstone active-line text contrast nudged to meet WCAG AA (it dipped just below the threshold at the darkest part of the active line)

## [0.2.0] - 2026-06-12

### Added

- Two themes: **Vol de Nuit** (dark, default) and **Inkstone** (light). Vol de Nuit reads like a night-flight instrument panel; Inkstone is ink-on-rice-paper monochrome with a single cinnabar accent. One click in the toolbar to switch, and the choice survives restarts
- Status bar with live numbers: character count, line count, and render time in milliseconds (the actual time from keystroke to preview update, not a vanity metric). The unsaved indicator is themed too — a drooping gauge needle under Vol de Nuit, a cinnabar seal that fades once you save under Inkstone
- Night-flight illustrations: a watercolor mail biplane drifting over the preview and a fox keeping watch at the editor's corner. Pure decoration — pointer events pass straight through, so they never get in the way of editing

### Changed

- Editor syntax colors and preview code highlighting now follow the active theme — previously hardwired to GitHub colors, which glared in the dark
- Exported HTML **keeps** the GitHub style on purpose: documents you hand to other people shouldn't inherit your app skin
- CSP now whitelists the two Google Fonts domains (style and font only; scripts stay local). Theme fonts load from the CDN and fall back to system fonts offline

## [0.1.0] - 2026-06-11

### Added

- First release: a desktop Markdown tool with the editor on the left and live preview on the right
- Render pipeline: markdown-it parsing + DOMPurify sanitization, 50ms debounce — typing feels instant
- File handling: new/open/save/save-as, a recent-files list that survives restarts, and three-way unsaved-changes protection (including window-close interception)
- Standalone HTML export: inline styles, opens offline, zero external resources
- Shortcuts: Cmd (macOS) / Ctrl (Windows) + N / O / S / Shift+S
- Cross-platform builds: macOS (Apple Silicon / Intel) and Windows x64
