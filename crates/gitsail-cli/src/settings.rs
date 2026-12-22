use gitcore::IntegrationStrategy;
use serde::Deserialize;
use std::fs;
use std::path::PathBuf;

pub const SETTINGS_ENV: &str = "GITSAIL_SETTINGS_PATH";
const APP_IDENTIFIER: &str = "com.gitgui.app";

/// CLI 使用的全局更新/推送偏好(与 GitSail GUI 的 settings.json 对齐)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliSettings {
    pub update_strategy: IntegrationStrategy,
    pub ignore_whitespace: bool,
    pub silent_update: bool,
}

impl Default for CliSettings {
    fn default() -> Self {
        Self {
            update_strategy: IntegrationStrategy::Merge,
            ignore_whitespace: true,
            silent_update: true,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawSettings {
    update_strategy: Option<String>,
    ignore_whitespace: Option<bool>,
    silent_update: Option<bool>,
}

/// 从 `GITSAIL_SETTINGS_PATH` 或 GUI 默认数据目录加载设置;缺失/损坏时静默回退默认值。
pub fn load_settings() -> CliSettings {
    let Some(path) = settings_path() else {
        return CliSettings::default();
    };
    let Ok(content) = fs::read_to_string(path) else {
        return CliSettings::default();
    };
    parse_settings(&content)
}

fn settings_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var(SETTINGS_ENV) {
        if !custom.trim().is_empty() {
            return Some(PathBuf::from(custom));
        }
    }
    dirs::data_dir().map(|dir| dir.join(APP_IDENTIFIER).join("settings.json"))
}

pub fn parse_settings(content: &str) -> CliSettings {
    let defaults = CliSettings::default();
    let Ok(raw) = serde_json::from_str::<RawSettings>(content) else {
        return defaults;
    };
    let update_strategy = match raw.update_strategy.as_deref() {
        Some(s) if s.eq_ignore_ascii_case("rebase") => IntegrationStrategy::Rebase,
        Some(_) => IntegrationStrategy::Merge,
        None => defaults.update_strategy,
    };
    CliSettings {
        update_strategy,
        ignore_whitespace: raw.ignore_whitespace.unwrap_or(defaults.ignore_whitespace),
        silent_update: raw.silent_update.unwrap_or(defaults.silent_update),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_gui() {
        let s = CliSettings::default();
        assert_eq!(s.update_strategy, IntegrationStrategy::Merge);
        assert!(s.ignore_whitespace);
        assert!(s.silent_update);
    }

    #[test]
    fn parse_full_settings() {
        let raw = r#"{
            "update_strategy": "Rebase",
            "ignore_whitespace": false,
            "silent_update": false
        }"#;
        let s = parse_settings(raw);
        assert_eq!(s.update_strategy, IntegrationStrategy::Rebase);
        assert!(!s.ignore_whitespace);
        assert!(!s.silent_update);
    }

    #[test]
    fn parse_case_insensitive_and_unknown_strategy() {
        assert_eq!(
            parse_settings(r#"{"update_strategy":"rebase"}"#).update_strategy,
            IntegrationStrategy::Rebase
        );
        assert_eq!(
            parse_settings(r#"{"update_strategy":"merge"}"#).update_strategy,
            IntegrationStrategy::Merge
        );
        assert_eq!(
            parse_settings(r#"{"update_strategy":"weird"}"#).update_strategy,
            IntegrationStrategy::Merge
        );
    }

    #[test]
    fn parse_partial_and_invalid_json_falls_back_to_defaults() {
        let partial = parse_settings(r#"{"silent_update": false}"#);
        assert_eq!(partial.update_strategy, IntegrationStrategy::Merge);
        assert!(partial.ignore_whitespace);
        assert!(!partial.silent_update);

        let invalid = parse_settings("{not json");
        assert_eq!(invalid, CliSettings::default());
    }
}
