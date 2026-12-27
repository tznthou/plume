import { describe, expect, it } from "vitest";
import { baseName, MD_EXT } from "../src/path-utils";

describe("path-utils", () => {
  it("test_baseName_bothSeparators_returnsLastSegment", () => {
    expect(baseName("/tmp/筆記.md")).toBe("筆記.md");
    expect(baseName("C:\\notes\\a.md")).toBe("a.md");
    expect(baseName("C:\\notes/sub\\b.md")).toBe("b.md");
    expect(baseName("a.md")).toBe("a.md");
  });

  it("test_baseName_trailingSeparator_returnsEmptyString", () => {
    expect(baseName("/tmp/notes/")).toBe("");
    expect(baseName("C:\\notes\\")).toBe("");
  });

  it("test_mdExt_matchesOnlyMarkdownExtensionAtEnd", () => {
    expect(MD_EXT.test("a.md")).toBe(true);
    expect(MD_EXT.test("A.MARKDOWN")).toBe(true);
    expect(MD_EXT.test("a.md.txt")).toBe(false);
    expect(MD_EXT.test("amd")).toBe(false);
  });
});
