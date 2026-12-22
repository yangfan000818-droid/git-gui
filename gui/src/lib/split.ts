/** 可拖拽分栏的纯计算与持久化辅助。 */

export function clampSplitWidth(
  width: number,
  min: number,
  max: number,
): number {
  const upper = Math.max(min, max);
  if (!Number.isFinite(width)) return min;
  return Math.min(upper, Math.max(min, width));
}

export function readStoredWidth(
  key: string,
  min: number,
  max: number,
): number | null {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(key);
    if (!raw) return null;
    const n = Number(raw);
    if (!Number.isFinite(n)) return null;
    return clampSplitWidth(n, min, max);
  } catch {
    return null;
  }
}

export function storeWidth(key: string, width: number): void {
  try {
    if (typeof localStorage === "undefined") return;
    localStorage.setItem(key, String(Math.round(width)));
  } catch {
    // localStorage 不可用时仅本会话生效
  }
}

export function clearStoredWidth(key: string): void {
  try {
    if (typeof localStorage === "undefined") return;
    localStorage.removeItem(key);
  } catch {
    // 忽略
  }
}

export interface SplitResizeOptions {
  event: PointerEvent;
  startWidth: number;
  min: number;
  max: () => number;
  onResize: (width: number) => void;
  onEnd: (width: number) => void;
}

/** 绑定一次指针拖拽：按水平位移调整左侧面板宽度，结束后解绑。 */
export function beginSplitResize({
  event,
  startWidth,
  min,
  max,
  onResize,
  onEnd,
}: SplitResizeOptions): void {
  const startX = event.clientX;
  let width = startWidth;
  const move = (ev: PointerEvent) => {
    width = clampSplitWidth(
      startWidth + (ev.clientX - startX),
      min,
      Math.max(min, max()),
    );
    onResize(width);
  };
  const finish = () => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", finish);
    window.removeEventListener("pointercancel", finish);
    document.body.classList.remove("split-resizing");
    onEnd(width);
  };
  event.preventDefault();
  document.body.classList.add("split-resizing");
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", finish);
  window.addEventListener("pointercancel", finish);
}
