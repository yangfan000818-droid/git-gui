import { describe, expect, it } from "vitest";
import {
  hasConflictMarkers,
  manualDraft,
  mergeResult,
  nlTerm,
  regionResultText,
  splitLines,
  swapRegionSides,
  type MergeRegion,
} from "./mergeText";

const conflict = (
  ours: string[],
  theirs: string[],
  base: string[] = [],
): MergeRegion => ({ kind: "Conflict", ours, base, theirs });
const unchanged = (lines: string[]): MergeRegion => ({
  kind: "Unchanged",
  ours: lines,
  base: lines,
  theirs: lines,
});

describe("nlTerm", () => {
  it("空串原样返回", () => expect(nlTerm("")).toBe(""));
  it("已有换行不重复补", () => expect(nlTerm("a\n")).toBe("a\n"));
  it("缺换行补一个", () => expect(nlTerm("a")).toBe("a\n"));
});

describe("regionResultText", () => {
  const oursOnly: MergeRegion = {
    kind: "OursOnly",
    ours: ["new\n"],
    base: ["old\n"],
    theirs: ["old\n"],
  };
  const theirsOnly: MergeRegion = {
    kind: "TheirsOnly",
    ours: ["old\n"],
    base: ["old\n"],
    theirs: ["new\n"],
  };
  const bothSame: MergeRegion = {
    kind: "BothSame",
    ours: ["same\n"],
    base: ["old\n"],
    theirs: ["same\n"],
  };

  it("单边更改:applied 取改动侧,ignored 回到 base", () => {
    expect(regionResultText(oursOnly, "applied", "")).toBe("new\n");
    expect(regionResultText(oursOnly, "ignored", "")).toBe("old\n");
    expect(regionResultText(theirsOnly, "applied", "")).toBe("new\n");
    expect(regionResultText(theirsOnly, "ignored", "")).toBe("old\n");
    expect(regionResultText(bothSame, "applied", "")).toBe("same\n");
    expect(regionResultText(bothSame, "ignored", "")).toBe("old\n");
  });

  it("冲突:取左 / 取右 / 未决", () => {
    const r = conflict(["o\n"], ["t\n"]);
    expect(regionResultText(r, "left", "")).toBe("o\n");
    expect(regionResultText(r, "right", "")).toBe("t\n");
    expect(regionResultText(r, "undecided", "")).toBe("");
  });

  it("冲突取两者:ours 末行无换行(文件末尾)时补换行", () => {
    const r = conflict(["o"], ["t"]);
    expect(regionResultText(r, "both", "")).toBe("o\nt");
  });

  it("冲突取两者(先右后左):theirs 在前、ours 在后", () => {
    const r = conflict(["o\n"], ["t\n"]);
    expect(regionResultText(r, "both_reversed", "")).toBe("t\no\n");
  });

  it("冲突取两者(先右后左):theirs 末行无换行时补换行,ours 末尾保持原样", () => {
    const r = conflict(["o"], ["t"]);
    expect(regionResultText(r, "both_reversed", "")).toBe("t\no");
    expect(
      regionResultText(conflict(["o\n"], ["t"]), "both_reversed", ""),
    ).toBe("t\no\n");
    expect(
      regionResultText(conflict(["o"], ["t\n"]), "both_reversed", ""),
    ).toBe("t\no");
  });

  it("冲突 edited 使用编辑文本", () => {
    const r = conflict(["o\n"], ["t\n"]);
    expect(regionResultText(r, "edited", "x\n")).toBe("x\n");
  });
});

describe("mergeResult", () => {
  it("保留末段手工编辑的换行选择，切换到整文件模式时结果一致", () => {
    const regions = [conflict(["o"], ["t"]), conflict(["deleted"], [])];
    for (const value of ["final", "final\n"]) {
      expect(mergeResult(regions, ["edited", "right"], [value])).toBe(value);
      expect(manualDraft(regions, ["edited", "right"], [value])).toBe(value);
    }
  });

  // 回归 cdb5187:块内手动编辑删掉末尾换行后,下一段整段粘到这一行末尾。
  it("编辑块末尾缺换行时,下一段不粘到同一行", () => {
    const regions = [
      conflict(["const base = a;\n"], ["const base = b;\n"]),
      unchanged(["return base;\n"]),
    ];
    const text = mergeResult(
      regions,
      ["edited", "applied"],
      ["const base = (a - b) * 2; // 手动合并", ""],
    );
    expect(text).toBe("const base = (a - b) * 2; // 手动合并\nreturn base;\n");
  });

  it("按区域顺序拼接各自的结果", () => {
    const regions = [
      unchanged(["head\n"]),
      conflict(["o\n"], ["t\n"]),
      unchanged(["tail\n"]),
    ];
    expect(mergeResult(regions, ["applied", "right", "applied"], [])).toBe(
      "head\nt\ntail\n",
    );
  });
});

describe("swapRegionSides", () => {
  it("变基时交换左右版本并同步单边区域类型", () => {
    const regions: MergeRegion[] = [
      { kind: "OursOnly", ours: ["target\n"], base: ["b\n"], theirs: ["b\n"] },
      { kind: "TheirsOnly", ours: ["b\n"], base: ["b\n"], theirs: ["local\n"] },
      conflict(["target conflict\n"], ["local conflict\n"]),
    ];
    const displayed = swapRegionSides(regions);
    expect(displayed).toEqual([
      {
        kind: "TheirsOnly",
        ours: ["b\n"],
        base: ["b\n"],
        theirs: ["target\n"],
      },
      { kind: "OursOnly", ours: ["local\n"], base: ["b\n"], theirs: ["b\n"] },
      conflict(["local conflict\n"], ["target conflict\n"]),
    ]);
    expect(mergeResult(displayed, ["applied", "applied", "left"], [])).toBe(
      "target\nlocal\nlocal conflict\n",
    );
    expect(
      manualDraft(displayed, ["applied", "applied", "undecided"], [], true),
    ).toContain(
      "<<<<<<< theirs\nlocal conflict\n||||||| base\n=======\ntarget conflict\n>>>>>>> ours\n",
    );
  });
});

describe("manualDraft", () => {
  it("未决冲突写成 zdiff3 标记,已决区域用结果文本", () => {
    const regions = [
      unchanged(["head\n"]),
      conflict(["o"], ["t"], ["b"]),
      conflict(["o2\n"], ["t2\n"]),
    ];
    const draft = manualDraft(regions, ["applied", "undecided", "left"], []);
    expect(draft).toBe(
      "head\n" +
        "<<<<<<< ours\no\n||||||| base\nb\n=======\nt\n>>>>>>> theirs\n" +
        "o2\n",
    );
    expect(hasConflictMarkers(draft)).toBe(true);
  });

  it("both_reversed 在 manualDraft 中与 mergeResult 结果一致(含换行边界)", () => {
    const regions = [
      unchanged(["head\n"]),
      conflict(["o"], ["t"]),
      unchanged(["tail\n"]),
    ];
    for (const reversed of [false, true]) {
      const draft = manualDraft(
        regions,
        ["applied", "both_reversed", "applied"],
        [],
        reversed,
      );
      expect(draft).toBe("head\nt\no\ntail\n");
      expect(draft).toBe(
        mergeResult(regions, ["applied", "both_reversed", "applied"], []),
      );
      expect(hasConflictMarkers(draft)).toBe(false);
    }
  });
});

describe("hasConflictMarkers", () => {
  it("只认行首的 7 个标记符", () => {
    expect(hasConflictMarkers("a\n<<<<<<< ours\n")).toBe(true);
    expect(hasConflictMarkers(">>>>>>> theirs")).toBe(true);
    expect(hasConflictMarkers("x <<<<<<< y\n")).toBe(false);
    expect(hasConflictMarkers("<<<<<< six\n")).toBe(false);
  });
});

describe("splitLines", () => {
  it("空串无行", () => expect(splitLines("")).toEqual([]));
  it("末尾换行不产生额外空行", () =>
    expect(splitLines("a\nb\n")).toEqual(["a", "b"]));
  it("保留中间空行", () =>
    expect(splitLines("a\n\nb")).toEqual(["a", "", "b"]));
});
