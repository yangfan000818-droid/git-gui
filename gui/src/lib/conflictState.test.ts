import { describe, expect, it } from "vitest";
import {
  canUndoKind,
  classifyContinueOutcome,
  detectStaleReason,
  isContentKind,
  resolveCommandFor,
} from "./conflictState";
import type { ConflictKind, ConflictState } from "./gitTypes";

const ALL_KINDS: ConflictKind[] = [
  "BothModified",
  "ModifyDelete",
  "DeleteModify",
  "AddAdd",
  "Binary",
  "Submodule",
  "Symlink",
  "AddedByUs",
  "AddedByThem",
  "BothDeleted",
];

describe("isContentKind / canUndoKind", () => {
  it("仅 BothModified 与 AddAdd 可三栏逐块合并", () => {
    expect(ALL_KINDS.filter(isContentKind)).toEqual(["BothModified", "AddAdd"]);
  });

  it("仅两侧版本都存在的类型支持撤销解决", () => {
    expect(ALL_KINDS.filter(canUndoKind)).toEqual([
      "BothModified",
      "AddAdd",
      "Binary",
      "Submodule",
      "Symlink",
    ]);
  });
});

describe("resolveCommandFor", () => {
  it("覆盖全部 10 种冲突类型", () => {
    for (const k of [
      "BothModified",
      "AddAdd",
      "Binary",
      "Submodule",
      "Symlink",
    ] as const) {
      expect(resolveCommandFor(k, "yours")).toEqual({
        cmd: "resolve_conflict_take_side",
        extra: { side: "Ours" },
      });
      expect(resolveCommandFor(k, "theirs")).toEqual({
        cmd: "resolve_conflict_take_side",
        extra: { side: "Theirs" },
      });
    }
    for (const k of ["ModifyDelete", "AddedByUs"] as const) {
      expect(resolveCommandFor(k, "yours").cmd).toBe("resolve_conflict_keep");
      expect(resolveCommandFor(k, "theirs").cmd).toBe(
        "resolve_conflict_remove",
      );
    }
    for (const k of ["DeleteModify", "AddedByThem"] as const) {
      expect(resolveCommandFor(k, "yours").cmd).toBe("resolve_conflict_remove");
      expect(resolveCommandFor(k, "theirs").cmd).toBe("resolve_conflict_keep");
    }
    expect(resolveCommandFor("BothDeleted", "yours").cmd).toBe(
      "resolve_conflict_remove",
    );
    expect(resolveCommandFor("BothDeleted", "theirs").cmd).toBe(
      "resolve_conflict_remove",
    );
  });
});

describe("classifyContinueOutcome", () => {
  it("正确区分 Resolved / Conflicted / StashRestoreConflict / SubmoduleSyncFailed", () => {
    expect(classifyContinueOutcome("Resolved")).toEqual({ kind: "resolved" });
    expect(
      classifyContinueOutcome({ Conflicted: { files: ["a.txt"] } }),
    ).toEqual({ kind: "conflicted", files: ["a.txt"] });
    expect(
      classifyContinueOutcome({ StashRestoreConflict: { files: ["g.txt"] } }),
    ).toEqual({ kind: "stash_restore_conflict", files: ["g.txt"] });
    expect(
      classifyContinueOutcome({ SubmoduleSyncFailed: { error: "boom" } }),
    ).toEqual({ kind: "submodule_sync_failed", error: "boom" });
  });
});

describe("detectStaleReason", () => {
  const base = {
    kind: "Merge" as const,
    files: [
      { path: "a.txt", kind: "BothModified" as const },
      { path: "b.txt", kind: "BothModified" as const },
    ],
    autostashLabel: "gitcore-autostash:1-1-0",
    resolvedPaths: new Set<string>(),
  };

  it("状态一致或仅排除了本窗口已解决文件时不误报", () => {
    const latest: ConflictState = {
      kind: "Merge",
      files: [{ path: "b.txt", kind: "BothModified" }],
      autostash: { label: "gitcore-autostash:1-1-0" },
    };
    expect(
      detectStaleReason({ ...base, resolvedPaths: new Set(["a.txt"]) }, latest),
    ).toBe("");
  });

  it("捕获 B7 全部过期场景", () => {
    // 1. 外部解决部分文件
    expect(
      detectStaleReason(base, {
        kind: "Merge",
        files: [{ path: "b.txt", kind: "BothModified" }],
        autostash: { label: "gitcore-autostash:1-1-0" },
      }),
    ).toContain("已在别处解决");
    // 2. 外部解决全部文件
    expect(
      detectStaleReason(base, {
        kind: "Merge",
        files: [],
        autostash: { label: "gitcore-autostash:1-1-0" },
      }),
    ).toContain("所有待解决冲突");
    // 3. None -> Merge
    expect(
      detectStaleReason(
        { ...base, kind: "None", autostashLabel: null },
        {
          kind: "Merge",
          files: base.files,
          autostash: null,
        },
      ),
    ).toContain("已变化");
    // 4. Merge -> Rebase
    expect(
      detectStaleReason(base, {
        kind: "Rebase",
        files: base.files,
        autostash: { label: "gitcore-autostash:1-1-0" },
      }),
    ).toContain("已变化");
    // 5. Merge -> None
    expect(
      detectStaleReason(base, {
        kind: "None",
        files: [],
        autostash: null,
      }),
    ).toContain("在别处结束");
    // 6. 新增文件
    expect(
      detectStaleReason(base, {
        kind: "Merge",
        files: [...base.files, { path: "c.txt", kind: "AddAdd" }],
        autostash: { label: "gitcore-autostash:1-1-0" },
      }),
    ).toContain("1 个新的冲突文件");
    // 7. 同路径但 autostash 代次变化
    expect(
      detectStaleReason(base, {
        kind: "Merge",
        files: base.files,
        autostash: { label: "gitcore-autostash:1-2-1" },
      }),
    ).toContain("新的暂存/整合上下文");
    // 8. 同路径冲突类型变化
    expect(
      detectStaleReason(base, {
        kind: "Merge",
        files: [
          { path: "a.txt", kind: "Binary" },
          { path: "b.txt", kind: "BothModified" },
        ],
        autostash: { label: "gitcore-autostash:1-1-0" },
      }),
    ).toContain("冲突类型已变化");
  });
});
