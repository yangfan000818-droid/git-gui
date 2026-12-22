import { describe, expect, it } from "vitest";
import {
  clampPopoverPosition,
  estimateRowWidth,
  formatRepoShortLabel,
  type CommitRef,
} from "./historyHelpers";

describe("estimateRowWidth", () => {
  it("按 CJK 与 ASCII 字符宽度估算，混合文本介于两者之间", () => {
    const base = { sha: "abc1234", message: "" };
    const ascii = estimateRowWidth({ ...base, message: "a".repeat(20) });
    const cjk = estimateRowWidth({ ...base, message: "提".repeat(20) });
    const mixed = estimateRowWidth({
      ...base,
      message: "a".repeat(10) + "提".repeat(10),
    });

    expect(cjk).toBeGreaterThan(ascii);
    expect(mixed).toBeGreaterThan(ascii);
    expect(mixed).toBeLessThan(cjk);
    // CJK 约 13px，ASCII 约 7.6px，20 字差异约 108px
    expect(cjk - ascii).toBeGreaterThanOrEqual(100);
  });

  it("长提交消息能真实触发横向溢出（超过常见 420px 单栏宽度）", () => {
    const shas = {
      sha: "abc1234",
      message: "修复历史视图里的横向滚动、悬浮预览与多仓可读性的交互体验问题",
    };
    expect(estimateRowWidth(shas)).toBeGreaterThan(420);
    expect(
      estimateRowWidth({ sha: "abc1234", message: "x".repeat(80) }),
    ).toBeGreaterThan(420);
  });

  it("refs 胶囊与仓库标签会增加所需宽度", () => {
    const entry = { sha: "abc1234", message: "normal commit" };
    const noRefs = estimateRowWidth(entry);
    const oneRef = estimateRowWidth(entry, [{ name: "main", kind: "Head" }]);
    const longRefs: CommitRef[] = [
      { name: "feature/very-long-branch-name", kind: "Local" },
      { name: "origin/main", kind: "Remote" },
      { name: "v1.2.3", kind: "Tag" },
      { name: "HEAD", kind: "Head" },
    ];
    const withLongRefs = estimateRowWidth(entry, longRefs);
    const withRepo = estimateRowWidth(entry, [], "submodules/very-long-module");

    expect(oneRef).toBeGreaterThan(noRefs);
    expect(withLongRefs).toBeGreaterThan(oneRef);
    expect(withLongRefs - oneRef).toBeGreaterThan(80);
    expect(withRepo).toBeGreaterThan(noRefs);
  });

  it("空 refs 与省略 refs 一致，空消息只保留固定开销", () => {
    const entry = { sha: "", message: "" };
    expect(estimateRowWidth(entry, [])).toBe(estimateRowWidth(entry));
    expect(estimateRowWidth(entry)).toBeGreaterThanOrEqual(0);
  });
});

describe("clampPopoverPosition", () => {
  const viewport = { width: 1000, height: 700 };
  const size = { width: 300, height: 200 };
  const anchor = { left: 100, top: 100, right: 500, bottom: 144 };

  it("空间充足时显示在锚点下方并左对齐", () => {
    expect(clampPopoverPosition(anchor, size, viewport, 8)).toEqual({
      x: 100,
      y: 152,
    });
  });

  it("下方空间不足时翻到锚点上方", () => {
    const low = { left: 100, top: 600, right: 500, bottom: 644 };
    expect(clampPopoverPosition(low, size, viewport, 8)).toEqual({
      x: 100,
      y: 392,
    });
  });

  it("贴近视口边缘时夹紧左右与上下边界", () => {
    const rightEdge = { left: 950, top: 100, right: 990, bottom: 144 };
    expect(clampPopoverPosition(rightEdge, size, viewport).x).toBe(700);

    const leftEdge = { left: -40, top: 100, right: 20, bottom: 144 };
    expect(clampPopoverPosition(leftEdge, size, viewport).x).toBe(0);

    const tinyViewport = { width: 400, height: 300 };
    const bottomAnchor = { left: 50, top: 260, right: 200, bottom: 296 };
    const pos = clampPopoverPosition(bottomAnchor, size, tinyViewport);
    expect(pos.x).toBeGreaterThanOrEqual(0);
    expect(pos.x + size.width).toBeLessThanOrEqual(tinyViewport.width);
    expect(pos.y).toBeGreaterThanOrEqual(0);
    expect(pos.y + size.height).toBeLessThanOrEqual(tinyViewport.height);
  });

  it("卡片大于视口时贴左上角，不出现负坐标", () => {
    const pos = clampPopoverPosition(
      anchor,
      { width: 1200, height: 900 },
      viewport,
    );
    expect(pos).toEqual({ x: 0, y: 0 });
  });
});

describe("formatRepoShortLabel", () => {
  it("空标签或纯空白回退为主仓", () => {
    expect(formatRepoShortLabel("", "/repo/main")).toBe("主仓");
    expect(formatRepoShortLabel("   ", "/repo/main")).toBe("主仓");
  });

  it("多级标签取最后一段，兼容斜杠与反斜杠", () => {
    expect(formatRepoShortLabel("submodules/api", "/repo/submodules/api")).toBe(
      "api",
    );
    expect(
      formatRepoShortLabel("packages/web/admin/", "/repo/packages/web/admin"),
    ).toBe("admin");
    expect(formatRepoShortLabel("a\\b\\core", "/repo/a/b/core")).toBe("core");
    expect(formatRepoShortLabel("origin/main", "/repo")).toBe("main");
  });

  it("标签只有分隔符时退回路径最后一段，两者都空则主仓", () => {
    expect(formatRepoShortLabel("/", "/repo/app")).toBe("app");
    expect(formatRepoShortLabel("/", "")).toBe("主仓");
  });
});
