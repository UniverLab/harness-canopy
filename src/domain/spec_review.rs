use serde::{Deserialize, Serialize};

/// The built-in adversarial spec review's verdict state for a spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpecReviewState {
    #[default]
    Unreviewed,
    InReview,
    Approved,
    Rejected,
    ReviewError,
}

impl SpecReviewState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreviewed => "unreviewed",
            Self::InReview => "in_review",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::ReviewError => "review_error",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "in_review" => Self::InReview,
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            "review_error" => Self::ReviewError,
            _ => Self::Unreviewed,
        }
    }

    pub fn is_runnable(self) -> bool {
        matches!(self, Self::Approved)
    }
}

/// Classification the reviewer assigns to an approved spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecReviewTier {
    Trivial,
    Normal,
}

impl SpecReviewTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trivial => "trivial",
            Self::Normal => "normal",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "trivial" => Some(Self::Trivial),
            "normal" => Some(Self::Normal),
            _ => None,
        }
    }
}

/// One finding reported by the spec reviewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecReviewFinding {
    pub severity: String,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::GraphSpecReviewMode;

    #[test]
    fn resolves_enabled_truth_table() {
        use GraphSpecReviewMode::{Disabled, Enabled, Inherit};
        assert!(Inherit.resolves_enabled(true));
        assert!(!Inherit.resolves_enabled(false));
        assert!(Enabled.resolves_enabled(true));
        assert!(Enabled.resolves_enabled(false));
        assert!(!Disabled.resolves_enabled(true));
        assert!(!Disabled.resolves_enabled(false));
    }

    #[test]
    fn strict_parse_accepts_only_lowercase_names() {
        use GraphSpecReviewMode::{Disabled, Enabled, Inherit};
        assert_eq!(GraphSpecReviewMode::parse("inherit"), Some(Inherit));
        assert_eq!(GraphSpecReviewMode::parse("enabled"), Some(Enabled));
        assert_eq!(GraphSpecReviewMode::parse("disabled"), Some(Disabled));
        assert_eq!(GraphSpecReviewMode::parse(""), None);
        assert_eq!(GraphSpecReviewMode::parse("Enabled"), None);
        assert_eq!(GraphSpecReviewMode::parse("INHERIT"), None);
        assert_eq!(GraphSpecReviewMode::parse("on"), None);
    }

    #[test]
    fn as_str_and_from_str_round_trip_with_inherit_fallback() {
        for mode in [
            GraphSpecReviewMode::Inherit,
            GraphSpecReviewMode::Enabled,
            GraphSpecReviewMode::Disabled,
        ] {
            assert_eq!(GraphSpecReviewMode::from_str(mode.as_str()), mode);
        }
        assert_eq!(
            GraphSpecReviewMode::from_str("bogus"),
            GraphSpecReviewMode::Inherit
        );
        assert_eq!(
            GraphSpecReviewMode::from_str(""),
            GraphSpecReviewMode::Inherit
        );
    }

    #[test]
    fn serde_uses_snake_case_and_defaults_to_inherit() {
        let mode: GraphSpecReviewMode = serde_json::from_str("\"enabled\"").unwrap();
        assert_eq!(mode, GraphSpecReviewMode::Enabled);
        assert_eq!(serde_json::to_string(&mode).unwrap(), "\"enabled\"");
        assert_eq!(GraphSpecReviewMode::default(), GraphSpecReviewMode::Inherit);
    }
}

/// Per-graph override for the global `spec_review.enabled` switch.
/// `Inherit` (the default) follows the global setting; `Enabled` and
/// `Disabled` opt the graph in or out regardless of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphSpecReviewMode {
    #[default]
    Inherit,
    Enabled,
    Disabled,
}

impl GraphSpecReviewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    /// Strict parse: only the three lowercase names are accepted.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "inherit" => Some(Self::Inherit),
            "enabled" => Some(Self::Enabled),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }

    /// Infallible DB reader: unknown or legacy values fall back to `Inherit`.
    pub fn from_str(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Inherit)
    }

    /// Resolve the effective review state against the global switch.
    pub fn resolves_enabled(self, global_enabled: bool) -> bool {
        match self {
            Self::Inherit => global_enabled,
            Self::Enabled => true,
            Self::Disabled => false,
        }
    }
}
