//! Shared transaction protocol. Platform adapters implement preparation and
//! commit; only a new, healthy application may confirm an installed version.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Stage {
    Checking,
    Downloading,
    Verified,
    Preparing,
    Prepared,
    Cleanup,
    AwaitingExit,
    Installing,
    AwaitingValidation,
    Finished,
}
impl Stage {
    pub(super) fn parse(value: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(value.into())).ok()
    }
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::Downloading => "downloading",
            Self::Verified => "verified",
            Self::Preparing => "preparing",
            Self::Prepared => "prepared",
            Self::Cleanup => "cleanup",
            Self::AwaitingExit => "awaiting-exit",
            Self::Installing => "installing",
            Self::AwaitingValidation => "awaiting-validation",
            Self::Finished => "finished",
        }
    }
    pub(super) fn program_untouched(self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Downloading
                | Self::Verified
                | Self::Preparing
                | Self::Prepared
                | Self::Cleanup
        )
    }
    pub(super) fn permits(self, next: Self) -> bool {
        // Repeating a durable write is idempotent. Going backwards can hide a
        // partial install and must never make an operation look retryable.
        (next as u8) >= (self as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_distinguishes_staging_from_destructive_work() {
        for stage in [
            Stage::Checking,
            Stage::Downloading,
            Stage::Verified,
            Stage::Preparing,
            Stage::Prepared,
            Stage::Cleanup,
        ] {
            assert!(stage.program_untouched());
        }
        for stage in [
            Stage::AwaitingExit,
            Stage::Installing,
            Stage::AwaitingValidation,
        ] {
            assert!(!stage.program_untouched());
        }
        assert!(!Stage::Installing.permits(Stage::Prepared));
        assert!(Stage::Installing.permits(Stage::AwaitingValidation));
        assert!(Stage::parse("unknown").is_none());
    }

    /// `as_str` is what a journal record and the status page write, and
    /// `parse` is what reads them back. A variant whose label is missing from
    /// this match would panic, and one whose label collides with another's
    /// would make a record read back as a *different* stage — a recovery
    /// question ("is the program untouched?") answered wrongly. So the table
    /// is checked in both directions, over every variant.
    #[test]
    fn every_stage_writes_the_label_it_reads_back_from() {
        let stages = [
            Stage::Checking,
            Stage::Downloading,
            Stage::Verified,
            Stage::Preparing,
            Stage::Prepared,
            Stage::Cleanup,
            Stage::AwaitingExit,
            Stage::Installing,
            Stage::AwaitingValidation,
            Stage::Finished,
        ];
        for stage in stages {
            let label = stage.as_str();
            assert_eq!(
                Stage::parse(label),
                Some(stage),
                "the label {label:?} reads back as its own stage"
            );
        }
        let labels: std::collections::BTreeSet<&str> =
            stages.iter().map(|stage| stage.as_str()).collect();
        assert_eq!(
            labels.len(),
            stages.len(),
            "no two stages share a label: {labels:?}"
        );
    }
}
