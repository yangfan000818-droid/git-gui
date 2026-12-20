import { getCurrentWindow } from "@tauri-apps/api/window";

export function applyTitleBar(theme: string) {
  if (!/Mac/i.test(navigator.platform)) return;
  const style = theme === "transparent" ? "overlay" : "visible";
  document.body.toggleAttribute("data-titlebar-overlay", style === "overlay");
  try {
    void getCurrentWindow()
      .setTitleBarStyle(style)
      .catch((error) => {
        console.warn("无法切换窗口标题栏样式", error);
      });
  } catch (error) {
    console.warn("无法切换窗口标题栏样式", error);
  }
}
