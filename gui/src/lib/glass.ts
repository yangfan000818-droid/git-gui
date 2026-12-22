import { invoke, isTauri } from "@tauri-apps/api/core";

// 与 themes.css 中的浮层对应。分支子菜单在面板内，共用面板的系统材质。
const surfaces =
  ':is([role="dialog"], .update-overlay) > :first-child, .more-menu, details[open] > .root-menu, .toast';

export function watchGlassRegions() {
  if (!isTauri() || !/Mac/i.test(navigator.platform)) return;

  const body = document.body;
  let panels: HTMLElement[] = [];
  let pending = 0;
  let previous = "";

  function sync() {
    pending = 0;
    const regions = panels.flatMap((panel) => {
      const { x, y, width, height } = panel.getBoundingClientRect();
      if (!width || !height) return [];
      const style = getComputedStyle(panel);
      const radius = parseFloat(style.borderTopLeftRadius) || 0;
      // 仅透明赛博主题的斜切浮层定义 --glass-chamfer；其余主题为 0。
      const rawChamfer = parseFloat(style.getPropertyValue("--glass-chamfer"));
      const chamfer =
        Number.isFinite(rawChamfer) && rawChamfer > 0 ? rawChamfer : 0;
      return [{ x, y, width, height, radius, chamfer }];
    });
    const next = JSON.stringify(regions);
    if (next === previous) return;
    previous = next;
    void invoke("set_glass_regions", { regions })
      .then(() => {
        if (previous === next)
          body.toggleAttribute("data-native-glass", regions.length > 0);
      })
      .catch((error) => {
        if (previous !== next) return;
        previous = "";
        body.removeAttribute("data-native-glass");
        console.warn("无法设置弹窗磨砂效果", error);
      });
  }

  function schedule() {
    if (!pending) pending = requestAnimationFrame(sync);
  }

  const resize = new ResizeObserver(schedule);
  function refresh() {
    const next =
      body.dataset.theme === "transparent"
        ? Array.from(body.querySelectorAll<HTMLElement>(surfaces))
        : [];
    if (next.length !== panels.length || next.some((p, i) => p !== panels[i])) {
      resize.disconnect();
      panels = next;
      for (const panel of panels) resize.observe(panel);
    }
    schedule();
  }

  // 忽略历史列表、diff 等内容刷新，避免每次 DOM 变化都全页查找。
  const observer = new MutationObserver((records) => {
    for (const record of records) {
      if (
        record.type === "attributes" ||
        panels.some((panel) => !panel.isConnected)
      ) {
        refresh();
        return;
      }
      for (const node of record.addedNodes) {
        if (
          node instanceof HTMLElement &&
          (node.matches(surfaces) || node.querySelector(surfaces))
        ) {
          refresh();
          return;
        }
      }
    }
  });
  observer.observe(body, {
    childList: true,
    subtree: true,
    attributeFilter: ["data-theme", "open"],
  });
  window.addEventListener("resize", schedule);
  body.addEventListener("animationend", schedule);
  refresh();

  return () => {
    observer.disconnect();
    resize.disconnect();
    window.removeEventListener("resize", schedule);
    body.removeEventListener("animationend", schedule);
    cancelAnimationFrame(pending);
    panels = [];
    sync();
  };
}
