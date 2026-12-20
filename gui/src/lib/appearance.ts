import type { AppearanceSettings } from "./gitTypes";
import { applyTitleBar } from "./titleBar";

export const DEFAULT_APPEARANCE: AppearanceSettings = {
  theme: "neon-dark",
  density: "comfortable",
  font_size: "medium",
  animations_enabled: true,
  scanline_enabled: true,
  glow_intensity: "medium",
  background_transparency: 30,
};

/** 把透明度百分比规范到 0–100，非法值回退默认值。 */
export function normalizeTransparency(value: unknown): number {
  if (value === null || value === undefined || value === "") {
    return DEFAULT_APPEARANCE.background_transparency;
  }
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return DEFAULT_APPEARANCE.background_transparency;
  return Math.min(100, Math.max(0, n));
}

/** 透明度百分比 → 窗口背景 alpha（0% = 不透明 1，100% = 全透明 0）。 */
export function windowBackgroundAlpha(transparency: unknown): number {
  return 1 - normalizeTransparency(transparency) / 100;
}

export interface AppearanceState {
  attributes: Record<string, string>;
  windowBgAlpha: string;
}

/** 纯计算：由设置生成 body data-* 属性与 --window-bg-alpha。 */
export function buildAppearanceState(
  settings: Partial<AppearanceSettings> | null | undefined,
): AppearanceState {
  const s = settings ?? {};
  const theme = s.theme || DEFAULT_APPEARANCE.theme;
  return {
    attributes: {
      "data-theme": theme,
      "data-density": s.density || DEFAULT_APPEARANCE.density,
      "data-font-size": s.font_size || DEFAULT_APPEARANCE.font_size,
      "data-animations":
        (s.animations_enabled ?? DEFAULT_APPEARANCE.animations_enabled)
          ? "true"
          : "false",
      "data-scanline":
        (s.scanline_enabled ?? DEFAULT_APPEARANCE.scanline_enabled)
          ? "true"
          : "false",
      "data-glow": s.glow_intensity || DEFAULT_APPEARANCE.glow_intensity,
    },
    windowBgAlpha: String(
      windowBackgroundAlpha(
        s.background_transparency ?? DEFAULT_APPEARANCE.background_transparency,
      ),
    ),
  };
}

/** 统一应用外观设置（主窗口 / 冲突窗口 / 设置预览共用）。 */
export function applyAppearance(
  settings: Partial<AppearanceSettings> | null | undefined,
): void {
  if (typeof document === "undefined") return;
  const { attributes, windowBgAlpha } = buildAppearanceState(settings);
  const body = document.body;
  for (const [name, value] of Object.entries(attributes)) {
    body.setAttribute(name, value);
  }
  body.style.setProperty("--window-bg-alpha", windowBgAlpha);
  applyTitleBar(attributes["data-theme"]);
}
