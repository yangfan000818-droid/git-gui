/** HistoryView 的纯计算辅助：行宽估算、悬浮卡片夹紧、仓库短名格式化。 */

export type CommitRefKind = "Head" | "Local" | "Remote" | "Tag";

export interface CommitRef {
  name: string;
  kind: CommitRefKind;
}

export interface AnchorRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface PopoverSize {
  width: number;
  height: number;
}

export interface ViewportSize {
  width: number;
  height: number;
}

const ASCII_CHAR_PX = 7.6;
const WIDE_CHAR_PX = 13;
const ROW_PAD_X = 16;
const ITEM_GAP = 6;
const REF_ASCII_PX = 6.6;
const REF_WIDE_PX = 12;
const REF_PAD_X = 14;
const REF_GAP = 4;
const REPO_ASCII_PX = 6.6;
const REPO_WIDE_PX = 12;
const REPO_EXTRA_PX = 16; // 色点 + 胶囊内边距 + 间距

function isWideCodePoint(cp: number): boolean {
  return (
    cp >= 0x1100 &&
    (cp <= 0x115f ||
      cp === 0x2329 ||
      cp === 0x232a ||
      (cp >= 0x2e80 && cp <= 0xa4cf && cp !== 0x303f) ||
      (cp >= 0xac00 && cp <= 0xd7a3) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xfe10 && cp <= 0xfe19) ||
      (cp >= 0xfe30 && cp <= 0xfe6f) ||
      (cp >= 0xff00 && cp <= 0xff60) ||
      (cp >= 0xffe0 && cp <= 0xffe6) ||
      (cp >= 0x1f300 && cp <= 0x1faff) ||
      (cp >= 0x20000 && cp <= 0x3fffd))
  );
}

function measureText(text: string, asciiPx: number, widePx: number): number {
  let width = 0;
  for (const ch of Array.from(text ?? "")) {
    const cp = ch.codePointAt(0) ?? 0;
    width += isWideCodePoint(cp) ? widePx : asciiPx;
  }
  return width;
}

/**
 * 估算一条提交在单行消息布局下所需的像素宽度：
 * CJK/全角约 13px，ASCII 约 7.6px，并计入 SHA、refs 胶囊、仓库标签、间距与内边距。
 */
export function estimateRowWidth(
  entry: { sha: string; message: string },
  refs: CommitRef[] = [],
  repoLabel = "",
): number {
  let width = ROW_PAD_X;
  width += measureText(entry.sha ?? "", ASCII_CHAR_PX, WIDE_CHAR_PX) + ITEM_GAP;
  if (repoLabel) {
    width +=
      measureText(repoLabel, REPO_ASCII_PX, REPO_WIDE_PX) +
      REPO_EXTRA_PX +
      ITEM_GAP;
  }
  for (const ref of refs ?? []) {
    width +=
      measureText(ref.name ?? "", REF_ASCII_PX, REF_WIDE_PX) +
      REF_PAD_X +
      REF_GAP;
  }
  width += measureText(entry.message ?? "", ASCII_CHAR_PX, WIDE_CHAR_PX);
  return Math.ceil(width);
}

/**
 * 把悬浮卡片定位在锚点行附近（优先下方，空间不足翻到上方），并夹紧在视口边界内。
 */
export function clampPopoverPosition(
  anchor: AnchorRect,
  size: PopoverSize,
  viewport: ViewportSize,
  gap = 8,
): { x: number; y: number } {
  const width = Math.max(0, size.width);
  const height = Math.max(0, size.height);

  // 水平：默认与锚点左边对齐，左右夹紧在视口内（卡片比视口还宽时贴左边界）。
  const maxX = Math.max(0, viewport.width - width);
  const x = Math.min(Math.max(anchor.left, 0), maxX);

  // 垂直：优先放在锚点下方；下方放不下则尝试上方，仍放不下则贴视口内边缘。
  let y = anchor.bottom + gap;
  if (y + height > viewport.height) {
    const above = anchor.top - gap - height;
    y = above >= 0 ? above : viewport.height - height;
  }
  const maxY = Math.max(0, viewport.height - height);
  y = Math.min(Math.max(y, 0), maxY);

  return { x, y };
}

/**
 * 多仓图态副行短仓库名：取标签最后一段；标签为空视为「主仓」。
 */
export function formatRepoShortLabel(label: string, path: string): string {
  const raw = (label ?? "").trim();
  if (!raw) return "主仓";
  const segments = raw.split(/[\\/]+/).filter(Boolean);
  if (segments.length > 0) return segments[segments.length - 1];
  const pathSegments = (path ?? "")
    .trim()
    .split(/[\\/]+/)
    .filter(Boolean);
  return pathSegments.length ? pathSegments[pathSegments.length - 1] : "主仓";
}
