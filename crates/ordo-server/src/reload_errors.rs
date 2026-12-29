//! Reload failures that are still open, for the readiness probe and metrics.
//!
//! One entry per source (a rule file, the rules directory, the tenant config).
//! It goes away when that same source loads again or is deleted, so a good
//! file never hides a broken one.

use crate::metrics;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// A rule file; the source is `<file>`, or `<tenant>/<file>` with tenants.
pub const RULE: &str = "rule";
/// The rules directory itself could not be read.
pub const RULES_DIR: &str = "rules_dir";
/// The tenant configuration file.
pub const TENANT_CONFIG: &str = "tenant_config";

/// Parse errors can quote the file, so keep what the probe returns short.
const MAX_MESSAGE_CHARS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadError {
    pub kind: &'static str,
    /// Names the file, never its path on the server: the probe is not behind
    /// the API token.
    pub source: String,
    pub message: String,
    /// Epoch seconds of the most recent failure
    pub timestamp_seconds: u64,
}

impl ReloadError {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "kind": self.kind,
            "source": self.source,
            "message": self.message,
            "timestamp_seconds": self.timestamp_seconds,
        })
    }
}

#[derive(Debug, Default)]
pub struct ReloadErrors {
    open: Mutex<BTreeMap<(&'static str, String), ReloadError>>,
}

impl ReloadErrors {
    /// Remember that `source` failed to load.
    pub fn record(&self, kind: &'static str, source: &str, error: impl std::fmt::Display) {
        let timestamp_seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        metrics::LAST_RELOAD_ERROR_TIMESTAMP.set(timestamp_seconds as f64);
        let error = ReloadError {
            kind,
            source: source.to_string(),
            message: error.to_string().chars().take(MAX_MESSAGE_CHARS).collect(),
            timestamp_seconds,
        };
        self.open.lock().insert((kind, source.to_string()), error);
    }

    /// `source` loaded again, or is gone.
    pub fn clear(&self, kind: &'static str, source: &str) {
        self.open.lock().remove(&(kind, source.to_string()));
    }

    /// Forget the sources of `kind` that a full scan did not find broken.
    pub fn retain(&self, kind: &'static str, broken: &[String]) {
        self.open
            .lock()
            .retain(|(k, source), _| *k != kind || broken.contains(source));
    }

    /// Every open failure.
    pub fn list(&self) -> Vec<ReloadError> {
        self.open.lock().values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources(errors: &ReloadErrors) -> Vec<String> {
        errors.list().into_iter().map(|e| e.source).collect()
    }

    #[test]
    fn a_source_is_cleared_only_by_itself() {
        let errors = ReloadErrors::default();
        errors.record(RULE, "a.json", "bad");
        errors.record(RULE, "b.json", "bad");
        errors.record(TENANT_CONFIG, "tenants.json", "bad");

        errors.clear(RULE, "c.json");
        errors.clear(RULE, "tenants.json");
        assert_eq!(sources(&errors), ["a.json", "b.json", "tenants.json"]);

        errors.clear(RULE, "a.json");
        assert_eq!(sources(&errors), ["b.json", "tenants.json"]);

        errors.retain(RULE, &[]);
        assert_eq!(sources(&errors), ["tenants.json"]);
    }

    #[test]
    fn the_latest_failure_of_a_source_replaces_the_previous_one() {
        let errors = ReloadErrors::default();
        errors.record(RULE, "a.json", "first");
        errors.record(RULE, "a.json", "é".repeat(1000));
        let open = errors.list();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].message, "é".repeat(MAX_MESSAGE_CHARS));
    }
}
