import { describe, expect, it } from "vitest";
import {
  buildAppearanceState,
  DEFAULT_APPEARANCE,
  normalizeTransparency,
  windowBackgroundAlpha,
} from "./appearance";

describe("normalizeTransparency", () => {
  it("夹紧到 0–100", () => {
    expect(normalizeTransparency(-20)).toBe(0);
    expect(normalizeTransparency(0)).toBe(0);
    expect(normalizeTransparency(42)).toBe(42);
    expect(normalizeTransparency(100)).toBe(100);
    expect(normalizeTransparency(140)).toBe(100);
  });

  it("非法值回退默认透明度", () => {
    expect(normalizeTransparency(undefined)).toBe(
      DEFAULT_APPEARANCE.background_transparency,
    );
    expect(normalizeTransparency(null)).toBe(
      DEFAULT_APPEARANCE.background_transparency,
    );
    expect(normalizeTransparency("abc")).toBe(
      DEFAULT_APPEARANCE.background_transparency,
    );
    expect(normalizeTransparency(Number.NaN)).toBe(
      DEFAULT_APPEARANCE.background_transparency,
    );
  });

  it("接受数字字符串", () => {
    expect(normalizeTransparency("25")).toBe(25);
  });
});

describe("windowBackgroundAlpha", () => {
  it("0% 不透明、100% 全透明", () => {
    expect(windowBackgroundAlpha(0)).toBe(1);
    expect(windowBackgroundAlpha(100)).toBe(0);
    expect(windowBackgroundAlpha(30)).toBeCloseTo(0.7);
  });

  it("越界值按夹紧后的透明度计算", () => {
    expect(windowBackgroundAlpha(-10)).toBe(1);
    expect(windowBackgroundAlpha(150)).toBe(0);
  });
});

describe("buildAppearanceState", () => {
  it("空设置回退默认外观", () => {
    const state = buildAppearanceState(undefined);
    expect(state.attributes).toEqual({
      "data-theme": "neon-dark",
      "data-density": "comfortable",
      "data-font-size": "medium",
      "data-animations": "true",
      "data-scanline": "true",
      "data-glow": "medium",
    });
    expect(state.windowBgAlpha).toBe("0.7");
  });

  it("映射所有外观开关与透明度", () => {
    const state = buildAppearanceState({
      theme: "transparent",
      density: "compact",
      font_size: "large",
      animations_enabled: false,
      scanline_enabled: false,
      glow_intensity: "strong",
      background_transparency: 100,
    });
    expect(state.attributes).toEqual({
      "data-theme": "transparent",
      "data-density": "compact",
      "data-font-size": "large",
      "data-animations": "false",
      "data-scanline": "false",
      "data-glow": "strong",
    });
    expect(state.windowBgAlpha).toBe("0");
  });

  it("保留显式 false 的开关而不回退默认 true", () => {
    const state = buildAppearanceState({
      theme: "dracula",
      animations_enabled: false,
      scanline_enabled: false,
    });
    expect(state.attributes["data-animations"]).toBe("false");
    expect(state.attributes["data-scanline"]).toBe("false");
    expect(state.attributes["data-density"]).toBe("comfortable");
  });

  it("透明度字符串输入也可解析", () => {
    const state = buildAppearanceState({
      background_transparency: "60" as unknown as number,
    });
    expect(state.windowBgAlpha).toBe("0.4");
  });
});
