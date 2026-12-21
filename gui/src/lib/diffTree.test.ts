import { describe, expect, it } from "vitest";
import {
  buildCompressedDiffTree,
  computeFileMarks,
  diffStats,
  flattenTreeFiles,
  isDeletedFileDiff,
  type FileDiff,
} from "./diffTree";

function makeFile(
  path: string,
  hunks: FileDiff["hunks"] = [],
  header_raw = "",
  binary = false,
): FileDiff {
  return { path, binary, hunks, header_raw };
}

describe("buildCompressedDiffTree & flattenTreeFiles", () => {
  it("压缩连续单子目录且保留混合目录不误压缩", () => {
    const files = [
      makeFile("src/scheme/models/SchemeDetail.ts"),
      makeFile("src/scheme/models/SchemeItem.ts"),
      makeFile("src/utils/a.ts"),
      makeFile("src/index.ts"),
    ];
    const tree = buildCompressedDiffTree(files);
    expect(tree).toHaveLength(1);
    expect(tree[0].name).toBe("src");
    expect(tree[0].path).toBe("src");
    // 目录在前、文件在后
    expect(tree[0].children.map((c) => c.name)).toEqual([
      "scheme/models",
      "utils",
      "index.ts",
    ]);
    expect(tree[0].children[0].path).toBe("src/scheme/models");
    expect(tree[0].children[0].children.map((c) => c.name)).toEqual([
      "SchemeDetail.ts",
      "SchemeItem.ts",
    ]);

    expect(flattenTreeFiles(tree).map((f) => f.path)).toEqual([
      "src/scheme/models/SchemeDetail.ts",
      "src/scheme/models/SchemeItem.ts",
      "src/utils/a.ts",
      "src/index.ts",
    ]);
  });

  it("根目录直接包含文件与单链目录时顺序正确", () => {
    const files = [
      makeFile("README.md"),
      makeFile("a/b/c/deep.ts"),
      makeFile("a/b/sibling.ts"),
    ];
    const tree = buildCompressedDiffTree(files);
    expect(tree.map((n) => n.name)).toEqual(["a/b", "README.md"]);
    expect(tree[0].children.map((n) => n.name)).toEqual(["c", "sibling.ts"]);
    expect(flattenTreeFiles(tree).map((f) => f.path)).toEqual([
      "a/b/c/deep.ts",
      "a/b/sibling.ts",
      "README.md",
    ]);
  });
});

describe("diffStats", () => {
  it("统计多个 hunk 的新增与删除行数", () => {
    const file = makeFile("a.ts", [
      {
        old_start: 1,
        new_start: 1,
        heading: "",
        raw: "",
        lines: [
          { kind: "Context", content: "ctx" },
          { kind: "Added", content: "a1" },
          { kind: "Added", content: "a2" },
          { kind: "Removed", content: "r1" },
        ],
      },
      {
        old_start: 10,
        new_start: 11,
        heading: "",
        raw: "",
        lines: [{ kind: "Removed", content: "r2" }],
      },
    ]);
    expect(diffStats(file)).toEqual({ added: 2, removed: 2 });
  });
});

describe("isDeletedFileDiff", () => {
  it("识别 deleted file mode", () => {
    const f = makeFile(
      "old.ts",
      [],
      "diff --git a/old.ts b/old.ts\ndeleted file mode 100644\nindex 111..000\n",
    );
    expect(isDeletedFileDiff(f)).toBe(true);
  });

  it("识别 +++ /dev/null 且只有删除行", () => {
    const f = makeFile(
      "old.ts",
      [
        {
          old_start: 1,
          new_start: 0,
          heading: "",
          raw: "",
          lines: [{ kind: "Removed", content: "gone" }],
        },
      ],
      "--- a/old.ts\n+++ /dev/null\n",
    );
    expect(isDeletedFileDiff(f)).toBe(true);
  });

  it("普通修改文件返回 false", () => {
    const f = makeFile(
      "keep.ts",
      [
        {
          old_start: 1,
          new_start: 1,
          heading: "",
          raw: "",
          lines: [
            { kind: "Removed", content: "old" },
            { kind: "Added", content: "new" },
          ],
        },
      ],
      "--- a/keep.ts\n+++ b/keep.ts\n",
    );
    expect(isDeletedFileDiff(f)).toBe(false);
  });
});

describe("computeFileMarks", () => {
  it("区分纯新增、修改带旧行、首行前删除与行后删除并生成有序锚点", () => {
    const f = makeFile("demo.ts", [
      {
        old_start: 1,
        new_start: 1,
        heading: "",
        raw: "",
        lines: [
          { kind: "Removed", content: "top-removed" },
          { kind: "Context", content: "line1" },
          { kind: "Removed", content: "old2" },
          { kind: "Added", content: "new2" },
          { kind: "Added", content: "new3" },
        ],
      },
      {
        old_start: 10,
        new_start: 10,
        heading: "",
        raw: "",
        lines: [
          { kind: "Added", content: "added10" },
          { kind: "Context", content: "line11" },
          { kind: "Removed", content: "deleted-after-11" },
        ],
      },
    ]);

    const { lineMarks, deletedAt, changeAnchors } = computeFileMarks(f);
    expect(deletedAt.get(0)).toEqual(["top-removed"]);
    expect(lineMarks.get(2)).toEqual({ kind: "modified", old: ["old2"] });
    expect(lineMarks.get(3)).toEqual({ kind: "modified", old: ["old2"] });
    expect(lineMarks.get(10)).toEqual({ kind: "added", old: [] });
    expect(deletedAt.get(11)).toEqual(["deleted-after-11"]);
    expect(changeAnchors).toEqual([0, 2, 10, 11]);
  });
});
