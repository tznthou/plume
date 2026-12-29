# Plume — 發版流程（RELEASING）

推 `vX.Y.Z` tag 會觸發 `.github/workflows/release.yml`：先檢查版號與 CHANGELOG，再建置三個平台（macOS Apple Silicon、macOS Intel、Windows x64），全部成功後自動公開發佈。下文的 `X.Y.Z` 換成實際版號。

> **推 tag 就是發版。** 中間沒有人工核准的關卡：Preflight 通過、三平台都綠，release 就公開了。不要拿推 tag 來試 workflow。

## 前置條件

- main 最新一次的 CI（workflow「CI」）是綠的：

  ```sh
  gh run list --workflow ci.yml --branch main --limit 1
  ```

  只改 `.md` 的變更不跑 CI，所以列出來的可能是更早的 commit：那是最近一次動到其他檔案的那輪，綠的就可以。

- 兩份 CHANGELOG 的 `## [Unreleased]` 底下，這次要發的條目都已經寫好（慣例見文末）。Preflight 只檢查版號標題存在，不檢查標題底下有沒有內容：段落是空的也照樣發佈，release notes 會缺那個語言的說明。

## 步驟

### 1. 從 main 開分支

```sh
git switch main
git pull
git switch -c release/vX.Y.Z
```

### 2. 改版號（五個檔、六處）

| 檔案 | 位置 |
|---|---|
| `package.json` | `"version"` |
| `package-lock.json` | 兩處：頂層的 `"version"`，與 `packages[""]` 底下的 `"version"` |
| `src-tauri/tauri.conf.json` | `"version"` |
| `src-tauri/Cargo.toml` | `[package]` 段的 `version` |
| `src-tauri/Cargo.lock` | `name = "plume"` 那一項的 `version`（用下方指令更新） |

`src-tauri/Cargo.lock` 不手改。改完 `src-tauri/Cargo.toml` 後執行下面這行，它只會更新 plume 那一項的 `version`，其他依賴不動：

```sh
cargo update --workspace --manifest-path src-tauri/Cargo.toml
```

Preflight 不檢查 `src-tauri/Cargo.lock`，但 PR 的 CI（job「Rust (cargo test + clippy)」）用 `--locked` 跑 `cargo test` 與 `cargo clippy`，漏改的話 bump PR 會紅燈，錯誤訊息是 `cannot update the lock file ... because --locked was passed to prevent this`。

### 3. 更新兩份 CHANGELOG

`CHANGELOG.md` 與 `CHANGELOG_EN.md` 做法相同：`## [Unreleased]` 標題留著、底下留空，在它正下方插入新版號標題。原本在 Unreleased 底下的條目就此歸到新版號底下。

```markdown
## [Unreleased]

## [X.Y.Z] - YYYY-MM-DD

### 修復

- …
```

條目事先寫好的話，每份 CHANGELOG 只多兩行（版號標題與一個空行）。這時 `git diff --stat` 應是 7 個檔、10 行新增、6 行刪除。

### 4. Commit、開 PR、merge

```sh
git add package.json package-lock.json src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock CHANGELOG.md CHANGELOG_EN.md
git commit -m "chore: bump version to vX.Y.Z"
git push -u origin release/vX.Y.Z
gh pr create --base main --fill
```

PR 的 CI 綠了之後，用 merge commit 合併（不用 squash）：

```sh
gh pr merge --merge
```

### 5. 在 merge commit 上打 tag、推上去

```sh
git switch main
git pull
git log -1 --oneline    # 應是這個 PR 的 merge commit
git tag vX.Y.Z          # lightweight tag：不加 -a、-m
git push origin vX.Y.Z
```

- 只推這一個 tag，不用 `git push --tags`：它會把本機所有還沒推上去的 tag 一起推，其中的 `v*` tag 都可能觸發發版；而一次推超過三個 tag 時，GitHub 不產生 push 事件，連這次要發的版都不會觸發。
- 名稱含 `-` 的 tag（例如 `vX.Y.Z-rc.1`）一樣會觸發，通過 Preflight、三平台都綠就公開發佈。workflow 不會把它標成 pre-release。
- 確認是 lightweight tag：`git cat-file -t vX.Y.Z` 印出 `commit`（annotated tag 會印出 `tag`）。

## 推 tag 之後的確認

```sh
gh run list --workflow release.yml --limit 1
gh run watch <run-id>
```

1. **`create-release`**
   - step「Preflight: versions and CHANGELOG match the tag」通過。run 跑完後可再確認 log 有 `Preflight passed for X.Y.Z`：

     ```sh
     gh run view <run-id> --log | grep 'Preflight passed'
     ```

   - step「Create or reuse draft release」印出 `Created draft release <id> for vX.Y.Z`。第一次推這個 tag 卻印出 `Reusing existing release`，表示這個 tag 已經有舊的 release（例如先前失敗留下的 draft），見下方「某個平台建置失敗」。
2. **`build`**：三個平台全綠。每個平台建置前會先跑 `npm run test` 與 `cargo test`。
3. **`publish`**：step「Compose release notes from CHANGELOG」組出 release notes，step「Publish release with notes once all platforms are uploaded」把 draft 轉成正式發佈。
4. **Release 本身**：

   ```sh
   gh release view vX.Y.Z
   ```

   - 不是 draft。
   - 六個產物：macOS 兩個架構各一個 `.dmg` 與 `.app.tar.gz`，Windows 的 `.exe` 與 `.msi`。
   - 說明依序是中文段落、英文段落、安裝說明。缺哪個語言，就是那份 CHANGELOG 的 `## [X.Y.Z]` 底下沒有內容；兩份都缺時，`publish` 的 log 有 `No CHANGELOG section for X.Y.Z` 的 warning。

**`audit`**（job「Cargo audit (supply chain)」）與上述 job 平行執行，紅燈不擋 draft 與發佈，只是信號。紅燈時看 log 是哪個依賴、哪則 advisory。v0.17.1 就是 v0.17.0 發版時 audit 抓到 advisory 後補發的 patch 版。

## 出錯時

失敗 step 的 log：

```sh
gh run view <run-id> --log-failed
```

列出某個 tag 的所有 release（含 draft）：

```sh
gh api repos/<owner>/<repo>/releases --paginate --jq '.[] | select(.tag_name == "vX.Y.Z") | {id, draft, created_at}'
```

刪掉 tag（遠端與本機）：

```sh
git push origin --delete vX.Y.Z
git tag -d vX.Y.Z
```

### Preflight 失敗

現象：`create-release` 紅燈，錯誤指出哪個檔的版號不等於 tag 版號，或哪份 CHANGELOG 找不到以 `## [X.Y.Z]` 開頭的標題。這時還沒建 draft，`build` 與 `publish` 都不會跑，沒有任何東西公開。

Preflight 讀的是 tag 指向的那個 commit，重跑同一個 run 只會再失敗一次。

- tag 名稱打錯、檔案沒錯：刪掉錯的 tag，推正確的 tag。
- 檔案有錯：開 PR 修正並 merge 進 main，刪掉 tag，在新的 merge commit 重打同名 tag 再推（回到步驟 5）。

### 同一個 tag 有多個 release

現象：step「Create or reuse draft release」紅燈，錯誤為「找到 N 個 tag 為 vX.Y.Z 的 release。同 tag 多個 release 需人工清理後再重跑。」workflow 在這裡刻意停下：有多個時挑哪一個是隨機的，可能挑到產物不全的那份。

處理：在 GitHub 的 Releases 頁面刪掉多餘的 release，再重跑：

```sh
gh run rerun <run-id>
```

全部刪掉的話，`create-release` 會重建一個 draft，三平台重新上傳。

### 某個平台建置失敗

現象：某個 `build` job 紅燈，其他平台照樣跑完（`fail-fast: false`）。`publish` 不會執行，release 停在 draft，不對外公開；已成功平台的產物已經上傳到這個 draft。

- **不需要改程式碼**（例如 runner 暫時性錯誤）：只重跑失敗的 job：

  ```sh
  gh run rerun <run-id> --failed
  ```

  這會沿用原本的 commit，重跑失敗的平台與 `publish`；成功的平台不重跑，產物留在 draft，`publish` 用的 release id 是 `create-release` 上一次的輸出。失敗平台重新上傳時，draft 裡的同名產物會被取代。（依據：GitHub 文件「Re-running workflows and jobs」；tauri-action v1 的 `src/upload-release-assets.ts`，v1 是會移動的 tag，查證時指向 `2bdb934`。）

- **需要改程式碼**（例如 `npm run test` 或 `cargo test` 失敗）：
  1. 開 PR 修正並 merge 進 main。
  2. 在 Releases 頁面刪掉這個 tag 的 draft。不刪的話，重推 tag 後「Create or reuse draft release」會沿用它：同名產物會被取代，但舊 draft 裡檔名不同的產物會留下來。刪掉重來，draft 裡就只有新 commit 建出來的產物。
  3. 刪掉 tag，在新的 merge commit 重打同名 tag 再推（回到步驟 5）。

### 發佈後才發現 release notes 有誤

`publish` 讀的是 tag 指向那個 commit 的 CHANGELOG，重跑結果不變。CHANGELOG 的修正走一般 PR 進 main，Release 頁面上的說明直接編輯：

```sh
gh release edit vX.Y.Z --notes-file <檔案>
```

## CHANGELOG 慣例

- 中文寫在 `CHANGELOG.md`、英文寫在 `CHANGELOG_EN.md`，兩份逐條對應。
- 新條目寫在兩份的 `## [Unreleased]` 底下，發版時才歸到版號下（步驟 3）。
- 段落名：

  | `CHANGELOG.md` | `CHANGELOG_EN.md` |
  |---|---|
  | 新增 | Added |
  | 變更 | Changed |
  | 修復 | Fixed |
  | 安全 | Security |
  | 已知限制 | Known limitations |
  | 致謝 | Acknowledgements |

- 記：
  - 使用者看得到、或會影響使用者與建置者的變更。
  - 依賴套件的安全更新，放「安全」／Security。
  - 修的是還沒發佈過的功能時，不寫成「修復」，直接併進那個功能在「新增」底下的條目。例：v0.17.0「新增」裡「複製範本的保護更嚴格…」那一句。
- 不記：
  - 只動 CI workflow、app 執行檔不變的變更。
  - 只加測試的變更。
- 每條是一個 `- ` 開頭的項目，結尾不加句號。
