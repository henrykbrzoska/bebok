use serde_json::Value;

/// `verify.frontend` policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrontendVerify {
    #[default]
    Auto,
    Ask,
    Off,
}

impl FrontendVerify {
    pub fn from_config(section: &Value) -> Self {
        section
            .get("frontend")
            .and_then(Value::as_str)
            .and_then(Self::parse)
            .unwrap_or_default()
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "ask" => Some(Self::Ask),
            "off" | "none" | "never" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }

    pub fn auto_allows_browser(self) -> bool {
        self == Self::Auto
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_every_mode_case_insensitively() {
        assert_eq!(
            FrontendVerify::from_config(&json!({ "frontend": "ask" })),
            FrontendVerify::Ask
        );
        assert_eq!(
            FrontendVerify::from_config(&json!({ "frontend": " OFF " })),
            FrontendVerify::Off
        );
        assert_eq!(
            FrontendVerify::from_config(&json!({ "frontend": "Auto" })),
            FrontendVerify::Auto
        );
    }

    #[test]
    fn only_auto_relaxes_browser_permissions() {
        assert!(FrontendVerify::Auto.auto_allows_browser());
        assert!(!FrontendVerify::Ask.auto_allows_browser());
        assert!(!FrontendVerify::Off.auto_allows_browser());
    }
}
