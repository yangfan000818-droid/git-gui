import { invoke, isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

export function applyTitleBar(theme: string) {
  if (!/Mac/i.test(navigator.platform)) return;
  const style = theme === "transparent" ? "overlay" : "visible";
  const hidden = style === "overlay";
  document.body.toggleAttribute("data-titlebar-overlay", hidden);
  try {
    void getCurrentWindow()
      .setTitleBarStyle(style)
      .then(() => {
        if (!isTauri()) return;
        return invoke("set_title_hidden", { hidden }).catch((error) => {
          console.warn("无法切换窗口标题显示状态", error);
        });
      })
      .catch((error) => {
        console.warn("无法切换窗口标题栏样式", error);
      });
  } catch (error) {
    console.warn("无法切换窗口标题栏样式", error);
  }
}
