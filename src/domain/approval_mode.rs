use serde::{Deserialize, Serialize};

/// How an `approval` node treats the item that reaches it.
///
/// `Gate` (the default) parks the whole graph in `awaiting_approval`, as it
/// always has. `Queue` parks only the item (spec or idea) and lets the graph
/// take its next item; the engine falls back to `Gate` for an item whose
/// working tree holds uncommitted tracked changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    Gate,
    Queue,
}

impl ApprovalMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gate => "gate",
            Self::Queue => "queue",
        }
    }

    /// Strict parse: only the two lowercase names are accepted.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "gate" => Some(Self::Gate),
            "queue" => Some(Self::Queue),
            _ => None,
        }
    }

    /// Infallible DB reader: an unknown stored value reads as `Gate`, the
    /// behaviour every graph had before this setting existed.
    pub fn from_str(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Gate)
    }
}

#[cfg(test)]
mod tests {
    use super::ApprovalMode;

    #[test]
    fn parse_accepts_only_lowercase_names() {
        assert_eq!(ApprovalMode::parse("gate"), Some(ApprovalMode::Gate));
        assert_eq!(ApprovalMode::parse("queue"), Some(ApprovalMode::Queue));
        assert_eq!(ApprovalMode::parse("Queue"), None);
        assert_eq!(ApprovalMode::parse(""), None);
    }

    #[test]
    fn unknown_stored_value_reads_as_gate() {
        assert_eq!(ApprovalMode::from_str("bogus"), ApprovalMode::Gate);
        assert_eq!(ApprovalMode::Queue.as_str(), "queue");
    }
}
