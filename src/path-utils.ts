// 路徑字串的共用小工具。刻意不 import 任何專案模組，誰都能用而不會繞出循環相依。

export const MD_EXT = /\.(md|markdown)$/i;

// Windows 路徑為反斜線，兩種分隔符都要切。
// 路徑以分隔符結尾時回空字串，要不要退回整串由呼叫端決定（冊會退回，其他不會）。
export function baseName(path: string): string {
  return path.split(/[/\\]/).pop() ?? path;
}
