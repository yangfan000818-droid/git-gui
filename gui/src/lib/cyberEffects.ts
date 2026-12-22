// 赛博透明主题的指针反光追踪：仅在 transparent + 动画开启时挂载，
// rAF 节流写入 --mx/--my，切出主题或关闭动画时立即解绑并清理。

const TARGET_SELECTOR = [
  // 容器舱体
  ".command-deck",
  ".file-list",
  ".commit-list",
  ".commit-area",
  ".diff-file",
  ".commit-header",
  ".repo-group",
  ".conflict-banner",
  ".toast",
  ".diff-view > .placeholder",
  // 交互控件
  ".current-path",
  ".current-path-empty",
  ".btn-refresh",
  ".tab-btn",
  ".btn-remote",
  ".btn-commit",
  ".sub-btn",
  ".repo-branch-btn",
  ".cl-add-btn",
  ".cb-btn",
  ".st-save",
  ".st-cancel",
  ".btn-primary",
  ".btn-act-merge",
  ".btn-browse",
  ".ub-install",
  ".btn-action",
  ".theme-card",
  ".more-item",
  ".bp-btn",
  ".project-btn",
].join(",");

export function installCyberEffects(): () => void {
  if (typeof document === "undefined") return () => {};
  const body = document.body;
  let active = false;
  let raf = 0;
  let pending: PointerEvent | null = null;
  let lastTargets = new Set<HTMLElement>();

  function clearTarget(el: HTMLElement) {
    el.style.removeProperty("--mx");
    el.style.removeProperty("--my");
  }

  function clearAll() {
    for (const el of lastTargets) clearTarget(el);
    lastTargets.clear();
  }

  function onPointerMove(event: PointerEvent) {
    if (!active) return;
    pending = event;
    if (raf) return;
    raf = requestAnimationFrame(() => {
      raf = 0;
      const ev = pending;
      pending = null;
      if (!ev) return;
      const nextTargets = new Set<HTMLElement>();
      let node = ev.target instanceof Element ? ev.target : null;
      while (node) {
        if (node instanceof HTMLElement && node.matches(TARGET_SELECTOR)) {
          nextTargets.add(node);
        }
        node = node.parentElement;
      }
      for (const el of lastTargets) {
        if (!nextTargets.has(el)) clearTarget(el);
      }
      for (const target of nextTargets) {
        const rect = target.getBoundingClientRect();
        if (!rect.width || !rect.height) continue;
        target.style.setProperty("--mx", `${ev.clientX - rect.left}px`);
        target.style.setProperty("--my", `${ev.clientY - rect.top}px`);
      }
      lastTargets = nextTargets;
    });
  }

  function shouldRun() {
    return (
      body.dataset.theme === "transparent" &&
      body.dataset.animations !== "false"
    );
  }

  function attach() {
    document.addEventListener("pointermove", onPointerMove, { passive: true });
    document.addEventListener("pointerleave", clearAll);
    window.addEventListener("blur", clearAll);
  }

  function detach() {
    document.removeEventListener("pointermove", onPointerMove);
    document.removeEventListener("pointerleave", clearAll);
    window.removeEventListener("blur", clearAll);
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
    pending = null;
    clearAll();
  }

  function sync() {
    const next = shouldRun();
    if (next === active) return;
    active = next;
    if (active) attach();
    else detach();
  }

  const observer = new MutationObserver(sync);
  observer.observe(body, {
    attributes: true,
    attributeFilter: ["data-theme", "data-animations"],
  });
  sync();

  return () => {
    observer.disconnect();
    detach();
  };
}
