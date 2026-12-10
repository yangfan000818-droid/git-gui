import { getCurrentWindow } from "@tauri-apps/api/window";

export function applyTitleBar(theme: string, transparency: number) {
  if (!/Mac/i.test(navigator.platform)) return;
  const style =
    theme === "transparent" && transparency >= 100 ? "transparent" : "visible";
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
