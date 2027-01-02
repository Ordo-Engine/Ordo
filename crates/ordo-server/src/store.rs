//! Rule storage
//!
//! In-memory rule storage with optional file-based persistence.
//! When a rules directory is specified, rules are automatically persisted to disk.
//! Supports version management with automatic backup of previous versions.

use crate::metrics;
use crate::reload_errors::{ReloadErrors, RULE, RULES_DIR};
use crate::sync::event::SyncEvent;
use crate::sync::file_watcher::RecentWrites;
use crate::wal::{WalManager, WalOpKind};
use once_cell::sync::Lazy;
use ordo_core::context::{Value, EXTERNAL_DATA_KEY};
use ordo_core::prelude::{
    CapabilityInvoker, CompiledRuleSet, ExecutionOptions, ExecutionResult, MetricSink,
    RuleExecutor, RuleSet, RuleSetResolver, TraceConfig,
};
use ordo_core::signature::{strip_signature, RuleVerifier, SignatureConfig};
use ordo_studio_format::text::{summary, Document};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

/// Pre-compiled regex for version file detection
static VERSION_FILE_REGEX: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\.v\d+$").expect("Invalid version file regex pattern"));

/// Supported file formats for rule persistence
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FileFormat {
    Json,
    Yaml,
}

impl FileFormat {
    /// Get file extension for this format
    fn extension(&self) -> &'static str {
        match self {
            FileFormat::Json => "json",
            FileFormat::Yaml => "yaml",
        }
    }

    /// Detect format from file extension
    fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|ext| ext.to_str())
            .and_then(|ext| match ext.to_lowercase().as_str() {
                "json" => Some(FileFormat::Json),
                "yaml" | "yml" => Some(FileFormat::Yaml),
                _ => None,
            })
    }
}

/// Endings of rule files. When a rule has several files, the first one of this
/// list is the one that counts.
const RULE_EXTENSIONS: [&str; 4] = ["json", "yaml", "yml", "ordo"];

/// Whether `path` is a ruleset in the Ordo rule language. Compiled rulesets end
/// in `.ordo` too: they are told apart by their header and, as ever, are not
/// loaded from the rules directory.
fn is_rule_text(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ordo"))
        && matches!(CompiledRuleSet::is_compiled_file(path), Ok(false))
}

/// Whether the store loads this file.
fn is_rule_file(path: &Path) -> bool {
    FileFormat::from_path(path).is_some() || is_rule_text(path)
}

/// Another file of the same rule, next to `path`.
fn other_file(path: &Path) -> Option<PathBuf> {
    RULE_EXTENSIONS
        .iter()
        .map(|ext| path.with_extension(ext))
        .find(|other| other != path && other.is_file() && is_rule_file(other))
}

/// Why an `.ordo` file is not used.
fn has_other_file(other: &Path) -> io::Error {
    let other = other.file_name().unwrap_or_default().to_string_lossy();
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "not loaded: the same rule is in {other}, which is used. Keep one of the two files"
        ),
    )
}

/// Read a ruleset in the Ordo rule language. Errors name the line.
fn ruleset_from_text(content: &str) -> Result<RuleSet, String> {
    let studio = Document::parse(content)
        .and_then(|document| {
            let studio = document.to_studio()?;
            let broken = document.broken_references();
            broken.is_empty().then_some(studio).ok_or(broken)
        })
        .map_err(|diagnostics| summary(&diagnostics))?;
    RuleSet::try_from(studio).map_err(|e| e.to_string())
}

/// Validate that a ruleset name or tenant id is safe to use as a single
/// filesystem path component.
///
/// Rejects empty values and anything containing path separators (`/`, `\`),
/// parent references (`..`), NUL bytes, or characters outside a conservative
/// `[A-Za-z0-9._-]` allow-list. This prevents path-traversal and cross-tenant
/// clobbering when the value is later joined onto the rules directory.
fn validate_path_component(kind: &str, value: &str) -> io::Result<()> {
    if value.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} must not be empty"),
        ));
    }
    if value.contains("..") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} '{value}' is invalid: must not contain '..'"),
        ));
    }
    if let Some(bad) = value
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{kind} '{value}' is invalid: forbidden character {bad:?} (allowed: A-Za-z0-9._-)"
            ),
        ));
    }
    Ok(())
}

/// Validate a `(tenant_id, name)` pair used to build persistence paths.
fn validate_tenant_and_name(tenant_id: &str, name: &str) -> io::Result<()> {
    validate_path_component("tenant id", tenant_id)?;
    validate_path_component("ruleset name", name)?;
    Ok(())
}

/// Deserialize a ruleset from JSON in either shape: the engine format (`steps`
/// is an object keyed by step id) or the Studio format that Studio, the CLI and
/// the rule packs write (`steps` is a list). Studio rulesets are converted
/// without a concept catalog.
pub fn ruleset_from_json(value: serde_json::Value) -> Result<RuleSet, String> {
    if is_studio_format(&value) {
        let studio: ordo_studio_format::StudioRuleSet = serde_json::from_value(value)
            .map_err(|e| format!("invalid Studio-format ruleset: {e}"))?;
        RuleSet::try_from(studio).map_err(|e| e.to_string())
    } else {
        serde_json::from_value(value).map_err(|e| e.to_string())
    }
}

fn is_studio_format(value: &serde_json::Value) -> bool {
    value.get("steps").is_some_and(serde_json::Value::is_array)
}

/// Studio-format fallback for a file the engine format rejected. `None` when
/// the file is not a Studio ruleset, so the original error is reported.
fn studio_from_text(content: &str, format: FileFormat) -> Option<Result<RuleSet, String>> {
    let value: serde_json::Value = match format {
        FileFormat::Json => serde_json::from_str(content).ok()?,
        FileFormat::Yaml => serde_yaml::from_str(content).ok()?,
    };
    is_studio_format(&value).then(|| ruleset_from_json(value))
}

/// Snapshot of the rulesets a request may call through `call_rule_set`,
/// taken under the store lock so execution needs no lock.
pub struct CalledRuleSets(HashMap<String, Arc<RuleSet>>);

impl RuleSetResolver for CalledRuleSets {
    fn resolve(&self, name: &str) -> Option<Arc<RuleSet>> {
        self.0.get(name).cloned()
    }
}

/// What one request needs from the store to run a ruleset, read in a single
/// lock hold: the ruleset, the tenant's external data and the rulesets it calls.
pub struct ExecTarget {
    pub ruleset: Arc<RuleSet>,
    /// External data exposed to rules as `$data`; `Null` when the tenant has none.
    data: Value,
    calls: Option<CalledRuleSets>,
}

impl ExecTarget {
    /// Add the tenant's external data to `input` as the `$data` field.
    pub fn inject_data(&self, input: &mut Value) {
        if self.data.is_null() {
            return;
        }
        if let Value::Object(map) = input {
            map.insert(Arc::from(EXTERNAL_DATA_KEY), self.data.clone());
        }
    }

    /// Run the ruleset on an input that already went through `inject_data`.
    pub fn run(
        &self,
        executor: &RuleExecutor,
        input: Value,
        options: Option<&ExecutionOptions>,
    ) -> ordo_core::error::Result<ExecutionResult> {
        match &self.calls {
            Some(calls) => executor.execute_with_resolver(&self.ruleset, input, options, calls),
            None => executor.execute_with_options(&self.ruleset, input, options),
        }
    }

    /// `inject_data` followed by `run`.
    pub fn execute(
        &self,
        executor: &RuleExecutor,
        mut input: Value,
        options: Option<&ExecutionOptions>,
    ) -> ordo_core::error::Result<ExecutionResult> {
        self.inject_data(&mut input);
        self.run(executor, input, options)
    }
}

/// Whether two rulesets mean the same, however they were written down: field
/// order, omitted defaults and expression spelling do not count. The tenant is
/// left out, the store sets it.
#[cfg(any(feature = "nats-sync", test))]
pub fn same_content(a: &RuleSet, b: &RuleSet) -> bool {
    fn normalized(ruleset: &RuleSet) -> Option<serde_json::Value> {
        let mut value = serde_json::to_value(ruleset).ok()?;
        value
            .get_mut("config")?
            .as_object_mut()?
            .remove("tenant_id");
        Some(value)
    }
    normalized(a).is_some_and(|a| normalized(b) == Some(a))
}

/// Parse a ruleset received via NATS sync and make sure this engine can run it,
/// with the same checks as a local write and a load from disk.
#[cfg(any(feature = "nats-sync", test))]
pub fn parse_synced_ruleset(ruleset_json: &str) -> io::Result<RuleSet> {
    let invalid = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
    let mut ruleset: RuleSet =
        serde_json::from_str(ruleset_json).map_err(|e| invalid(e.to_string()))?;
    ruleset
        .validate()
        .map_err(|errors| invalid(format!("Validation failed: {}", errors.join(", "))))?;
    ruleset
        .compile()
        .map_err(|e| invalid(format!("Expression compilation failed: {e}")))?;
    Ok(ruleset)
}

/// What a ruleset received via NATS sync changed in the store.
#[cfg(any(feature = "nats-sync", test))]
#[derive(Debug, PartialEq, Eq)]
pub enum SyncPut {
    /// The store already had this content.
    Unchanged,
    Created,
    Updated {
        from_version: String,
    },
}

/// Rule storage with optional file persistence and version management
pub struct RuleStore {
    /// Stored rulesets (in-memory cache)
    rulesets: HashMap<String, Arc<RuleSet>>,
    /// Executor instance
    executor: RuleExecutor,
    /// Rules directory for persistence (None = pure in-memory mode)
    rules_dir: Option<PathBuf>,
    /// Multi-tenancy enabled
    multi_tenancy_enabled: bool,
    /// Default tenant id (used when tenant is not specified)
    default_tenant: String,
    /// Default format for new rules
    default_format: FileFormat,
    /// Maximum number of historical versions to keep per rule
    max_versions: usize,
    /// Optional signature verifier for rule loading
    signature_verifier: Option<RuleVerifier>,
    /// Allow unsigned local rules when signature verification is enabled
    allow_unsigned_local: bool,
    /// Channel for publishing sync events (set when NATS sync is enabled).
    /// `put_for_tenant` / `delete_for_tenant` send events here; the NATS
    /// publisher task consumes them.
    sync_tx: Option<mpsc::UnboundedSender<SyncEvent>>,
    /// Maximum number of rulesets per tenant (None = unlimited).
    max_rules_per_tenant: Option<usize>,
    /// Maximum total number of rulesets across all tenants (None = unlimited).
    max_total_rules: Option<usize>,
    /// External reference data store (keyed by tenant:name)
    data: HashMap<String, Arc<ordo_core::context::Value>>,
    /// Self-write tracker — paths written by this process are recorded here
    /// so the file watcher can skip redundant reloads.
    recent_writes: Option<Arc<RecentWrites>>,
    /// Write-Ahead Log manager (None = WAL disabled or no rules_dir).
    wal: Option<Arc<WalManager>>,
    /// Rule files that are on disk but did not load
    reload_errors: ReloadErrors,
}

/// Version information for a rule
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionInfo {
    /// Version sequence number (1, 2, 3, ...)
    pub seq: u32,
    /// RuleSet version string from config
    pub version: String,
    /// Creation timestamp (ISO 8601 format)
    pub created_at: String,
}

/// Response for version list API
#[derive(Debug, Clone, Serialize)]
pub struct VersionListResponse {
    /// Rule name
    pub name: String,
    /// Current version string
    pub current_version: String,
    /// List of historical versions (newest first)
    pub versions: Vec<VersionInfo>,
}

impl RuleStore {
    fn build_executor(
        metric_sink: Option<Arc<dyn MetricSink>>,
        capability_invoker: Option<Arc<dyn CapabilityInvoker>>,
    ) -> RuleExecutor {
        let mut executor = match metric_sink {
            Some(metric_sink) => {
                RuleExecutor::with_trace_and_metrics(TraceConfig::minimal(), metric_sink)
            }
            None => RuleExecutor::with_trace(TraceConfig::minimal()),
        };
        if let Some(capability_invoker) = capability_invoker {
            executor.set_capability_invoker(capability_invoker);
        }
        executor
    }

    /// Create a new in-memory store (no persistence)
    pub fn new() -> Self {
        Self {
            rulesets: HashMap::new(),
            executor: Self::build_executor(None, None),
            rules_dir: None,
            multi_tenancy_enabled: false,
            default_tenant: "default".to_string(),
            default_format: FileFormat::Json,
            max_versions: 10,
            signature_verifier: None,
            allow_unsigned_local: true,
            sync_tx: None,
            max_rules_per_tenant: None,
            max_total_rules: None,
            data: HashMap::new(),
            recent_writes: None,
            wal: None,
            reload_errors: ReloadErrors::default(),
        }
    }

    /// Create a new in-memory store with a custom metric sink
    pub fn new_with_metrics(metric_sink: Arc<dyn MetricSink>) -> Self {
        Self::new_with_metrics_and_capabilities(metric_sink, None)
    }

    pub fn new_with_metrics_and_capabilities(
        metric_sink: Arc<dyn MetricSink>,
        capability_invoker: Option<Arc<dyn CapabilityInvoker>>,
    ) -> Self {
        Self {
            rulesets: HashMap::new(),
            executor: Self::build_executor(Some(metric_sink), capability_invoker),
            rules_dir: None,
            multi_tenancy_enabled: false,
            default_tenant: "default".to_string(),
            default_format: FileFormat::Json,
            max_versions: 10,
            signature_verifier: None,
            allow_unsigned_local: true,
            sync_tx: None,
            max_rules_per_tenant: None,
            max_total_rules: None,
            data: HashMap::new(),
            recent_writes: None,
            wal: None,
            reload_errors: ReloadErrors::default(),
        }
    }

    /// Create a store with file persistence enabled
    #[allow(dead_code)]
    pub fn new_with_persistence(rules_dir: PathBuf) -> Self {
        Self::new_with_persistence_and_versions(rules_dir, 10)
    }

    /// Create a store with file persistence and custom max versions
    pub fn new_with_persistence_and_versions(rules_dir: PathBuf, max_versions: usize) -> Self {
        Self {
            rulesets: HashMap::new(),
            executor: Self::build_executor(None, None),
            rules_dir: Some(rules_dir),
            multi_tenancy_enabled: false,
            default_tenant: "default".to_string(),
            default_format: FileFormat::Json,
            max_versions,
            signature_verifier: None,
            allow_unsigned_local: true,
            sync_tx: None,
            max_rules_per_tenant: None,
            max_total_rules: None,
            data: HashMap::new(),
            recent_writes: None,
            wal: None,
            reload_errors: ReloadErrors::default(),
        }
    }

    /// Create a store with file persistence, custom max versions, and metric sink
    pub fn new_with_persistence_and_metrics(
        rules_dir: PathBuf,
        max_versions: usize,
        metric_sink: Arc<dyn MetricSink>,
    ) -> Self {
        Self::new_with_persistence_and_metrics_and_capabilities(
            rules_dir,
            max_versions,
            metric_sink,
            None,
        )
    }

    pub fn new_with_persistence_and_metrics_and_capabilities(
        rules_dir: PathBuf,
        max_versions: usize,
        metric_sink: Arc<dyn MetricSink>,
        capability_invoker: Option<Arc<dyn CapabilityInvoker>>,
    ) -> Self {
        Self {
            rulesets: HashMap::new(),
            executor: Self::build_executor(Some(metric_sink), capability_invoker),
            rules_dir: Some(rules_dir),
            multi_tenancy_enabled: false,
            default_tenant: "default".to_string(),
            default_format: FileFormat::Json,
            max_versions,
            signature_verifier: None,
            allow_unsigned_local: true,
            sync_tx: None,
            max_rules_per_tenant: None,
            max_total_rules: None,
            data: HashMap::new(),
            recent_writes: None,
            wal: None,
            reload_errors: ReloadErrors::default(),
        }
    }

    /// Enable multi-tenancy support and set default tenant
    pub fn enable_multi_tenancy(&mut self, default_tenant: String) {
        self.multi_tenancy_enabled = true;
        self.default_tenant = default_tenant;
    }

    /// Set the maximum number of versions to keep
    #[allow(dead_code)]
    pub fn set_max_versions(&mut self, max_versions: usize) {
        self.max_versions = max_versions;
    }

    /// Set store resource limits.
    ///
    /// - `max_rules_per_tenant`: maximum rulesets a single tenant may own (`None` = unlimited).
    /// - `max_total_rules`: maximum rulesets across all tenants combined (`None` = unlimited).
    pub fn set_resource_limits(
        &mut self,
        max_rules_per_tenant: Option<usize>,
        max_total_rules: Option<usize>,
    ) {
        self.max_rules_per_tenant = max_rules_per_tenant;
        self.max_total_rules = max_total_rules;
    }

    /// Count rulesets owned by a specific tenant.
    fn count_for_tenant(&self, tenant_id: &str) -> usize {
        if self.multi_tenancy_enabled {
            let prefix = format!("{}/", tenant_id);
            self.rulesets
                .keys()
                .filter(|k| k.starts_with(&prefix))
                .count()
        } else {
            self.rulesets.len()
        }
    }

    /// Configure signature verification for local rule loading
    pub fn set_signature_verifier(&mut self, verifier: RuleVerifier, allow_unsigned_local: bool) {
        self.signature_verifier = Some(verifier);
        self.allow_unsigned_local = allow_unsigned_local;
    }

    /// Set the self-write tracker so that file watcher can skip reloads
    /// for files this process just persisted.
    pub fn set_recent_writes(&mut self, recent_writes: Arc<RecentWrites>) {
        self.recent_writes = Some(recent_writes);
    }

    /// Attach a WAL manager.  After this call, every `put_for_tenant` and
    /// `delete_for_tenant` will record a prepare/commit entry in the WAL.
    pub fn set_wal(&mut self, wal: Arc<WalManager>) {
        self.wal = Some(wal);
    }

    /// Check if persistence is enabled
    pub fn persistence_enabled(&self) -> bool {
        self.rules_dir.is_some()
    }

    fn normalize_tenant<'a>(&'a self, tenant_id: Option<&'a str>) -> &'a str {
        tenant_id
            .filter(|id| !id.is_empty())
            .unwrap_or(&self.default_tenant)
    }

    fn make_key(&self, tenant_id: &str, name: &str) -> String {
        if self.multi_tenancy_enabled {
            format!("{}/{}", tenant_id, name)
        } else {
            name.to_string()
        }
    }

    fn tenant_rules_dir(&self, tenant_id: &str) -> Option<PathBuf> {
        let base = self.rules_dir.as_ref()?;
        if self.multi_tenancy_enabled {
            Some(base.join(tenant_id))
        } else {
            Some(base.clone())
        }
    }

    /// Rule files that are on disk but did not load.
    pub fn reload_errors(&self) -> &ReloadErrors {
        &self.reload_errors
    }

    /// Name of a rule file in `reload_errors`: the file name, below its tenant
    /// if there are tenants. The watcher and a scan can spell the full path of
    /// one file differently, so it can't be the key.
    fn reload_source(&self, path: &Path) -> String {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        self.make_key(&self.tenant_id_from_path(path), &file)
    }

    /// The files of this rule were replaced or deleted by this process.
    fn clear_reload_errors(&self, tenant_id: &str, name: &str) {
        for ext in RULE_EXTENSIONS {
            let source = self.make_key(tenant_id, &format!("{name}.{ext}"));
            self.reload_errors.clear(RULE, &source);
        }
    }

    /// Whether a restart would load this rule: its file is there and not broken.
    #[cfg(any(feature = "nats-sync", test))]
    fn is_on_disk(&self, tenant_id: &str, name: &str) -> bool {
        let Some(dir) = self.tenant_rules_dir(tenant_id) else {
            return true; // No persistence configured
        };
        let mut files = RULE_EXTENSIONS
            .into_iter()
            .map(|ext| format!("{name}.{ext}"))
            .filter(|file| !file.ends_with(".ordo") || is_rule_text(&dir.join(file)));
        let broken = self.reload_errors.list();
        // The first one is the one that gets loaded.
        files
            .find(|file| dir.join(file).exists())
            .is_some_and(|file| {
                let source = self.make_key(tenant_id, &file);
                !broken.iter().any(|e| e.kind == RULE && e.source == source)
            })
    }

    /// Whether a path is external data (`data/<name>.json`) rather than a rule.
    pub fn is_data_file(&self, path: &Path) -> bool {
        let Some(dir) = path.parent() else {
            return false;
        };
        if dir.file_name() != Some("data".as_ref()) {
            return false;
        }
        // With tenants, `<rules_dir>/data/` holds the rules of a tenant "data".
        let rules_dir = self.rules_dir.as_deref().and_then(Path::file_name);
        !self.multi_tenancy_enabled || dir.parent().and_then(Path::file_name) != rules_dir
    }

    /// Load all rules from the configured directory
    ///
    /// This scans the rules directory and loads all .json, .yaml, .yml files and
    /// the .ordo files that hold text. If multiple files exist for the same rule
    /// name (different formats), JSON takes priority, and an .ordo file next to
    /// another one is an error. A file that does not load is skipped, logged
    /// and kept in `reload_errors`.
    pub fn load_from_dir(&mut self) -> io::Result<usize> {
        let mut broken = Vec::new();
        let result = self.scan_rules_dir(&mut broken);
        match &result {
            Ok(_) => {
                self.reload_errors.clear(RULES_DIR, ".");
                self.reload_errors.retain(RULE, &broken);
            }
            Err(e) => self.reload_errors.record(RULES_DIR, ".", e),
        }
        result
    }

    fn scan_rules_dir(&mut self, broken: &mut Vec<String>) -> io::Result<usize> {
        let rules_dir = match &self.rules_dir {
            Some(dir) => dir.clone(),
            None => {
                warn!("load_from_dir called but no rules directory configured");
                return Ok(0);
            }
        };

        if !rules_dir.exists() {
            info!("Creating rules directory: {:?}", rules_dir);
            fs::create_dir_all(&rules_dir)?;
            return Ok(0);
        }

        let mut loaded = 0;
        let mut seen_names: HashMap<String, PathBuf> = HashMap::new();

        let tenant_dirs: Vec<(String, PathBuf)> = if self.multi_tenancy_enabled {
            fs::read_dir(&rules_dir)?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    (name, e.path())
                })
                .collect()
        } else {
            vec![(self.default_tenant.clone(), rules_dir.clone())]
        };

        for (tenant_id, tenant_dir) in tenant_dirs {
            let entries: Vec<_> = fs::read_dir(&tenant_dir)?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_file())
                .filter(|e| is_rule_file(&e.path()))
                .collect();

            let mut entries: Vec<_> = entries.into_iter().map(|e| e.path()).collect();
            entries.sort_by_key(|a| {
                std::cmp::Reverse(a.extension().map(|e| e == "json").unwrap_or(false))
            });

            for path in entries {
                let file_stem = match path.file_stem().and_then(|s| s.to_str()) {
                    Some(name) => name.to_string(),
                    None => continue,
                };

                if Self::is_version_file(&file_stem) {
                    debug!("Skipping version file {:?}", path);
                    continue;
                }

                let key = self.make_key(&tenant_id, &file_stem);
                // An .ordo file is not skipped here but reported below.
                if seen_names.contains_key(&key) && !is_rule_text(&path) {
                    debug!(
                        "Skipping {:?} (already loaded from {:?})",
                        path,
                        seen_names.get(&key)
                    );
                    continue;
                }

                match self.load_current_file(&path) {
                    Ok(mut ruleset) => {
                        let name = ruleset.config.name.clone();
                        if name != file_stem {
                            warn!(
                                "Rule name '{}' doesn't match filename '{}', using filename",
                                name, file_stem
                            );
                        }
                        ruleset.config.tenant_id = Some(tenant_id.clone());
                        self.rulesets.insert(key.clone(), Arc::new(ruleset));
                        seen_names.insert(key.clone(), path.clone());
                        loaded += 1;
                        info!(
                            "Loaded rule '{}' for tenant '{}' from {:?}",
                            file_stem, tenant_id, path
                        );
                    }
                    Err(e) => {
                        error!("Failed to load {:?}: {}", path, e);
                        // `--tenants-dir` can point into the rules directory.
                        if path.file_name() != Some("tenants.json".as_ref()) {
                            let source = self.reload_source(&path);
                            self.reload_errors.record(RULE, &source, &e);
                            broken.push(source);
                        }
                    }
                }
            }
        }

        info!("Loaded {} rules from {:?}", loaded, rules_dir);
        Ok(loaded)
    }

    /// Full sync from disk: loads/updates all rules AND removes rules that no
    /// longer exist on disk. Returns `(loaded, removed)`.
    ///
    /// Unlike `load_from_dir` (which only inserts/updates), this method
    /// compares the set of keys found on disk with the in-memory set and
    /// removes stale entries so memory always mirrors the directory contents.
    pub fn sync_from_dir(&mut self) -> io::Result<(usize, usize)> {
        let existing_keys: Vec<String> = self.rulesets.keys().cloned().collect();
        let loaded = self.load_from_dir()?;

        // `load_from_dir` inserts every key it finds on disk. Any key that was
        // in memory before but was NOT re-inserted is stale (deleted from disk).
        // We detect this by comparing the old key set with the current one:
        // keys present before but no longer matching a file on disk should be
        // removed. Since `load_from_dir` unconditionally inserts for every file
        // it finds, the simplest approach is to collect the disk keys during load.
        // However, to avoid changing `load_from_dir`'s signature, we use a
        // different strategy: collect the set of keys that *should* exist by
        // scanning the dir again (cheaply, just file stems — no parsing).
        let disk_keys = self.collect_disk_rule_keys();
        let mut removed = 0;
        for key in &existing_keys {
            if !disk_keys.contains(key) {
                self.rulesets.remove(key);
                removed += 1;
                info!("Removed stale rule '{}' (deleted from disk)", key);
            }
        }

        if removed > 0 {
            info!("Sync removed {} stale rules", removed);
        }
        Ok((loaded, removed))
    }

    /// Scan the rules directory and return the set of keys that correspond to
    /// rule files on disk, without actually parsing them. This is used by
    /// `sync_from_dir` to detect stale in-memory entries.
    fn collect_disk_rule_keys(&self) -> std::collections::HashSet<String> {
        let mut keys = std::collections::HashSet::new();
        let rules_dir = match &self.rules_dir {
            Some(dir) if dir.exists() => dir.clone(),
            _ => return keys,
        };

        let tenant_dirs: Vec<(String, PathBuf)> = if self.multi_tenancy_enabled {
            fs::read_dir(&rules_dir)
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    (name, e.path())
                })
                .collect()
        } else {
            vec![(self.default_tenant.clone(), rules_dir)]
        };

        for (tenant_id, tenant_dir) in tenant_dirs {
            let entries = match fs::read_dir(&tenant_dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if !path.is_file() || !is_rule_file(&path) {
                    continue;
                }
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    if Self::is_version_file(stem) {
                        continue;
                    }
                    keys.insert(self.make_key(&tenant_id, stem));
                }
            }
        }

        keys
    }

    /// Full sync of external data from disk: loads/updates all data AND removes
    /// entries that no longer exist on disk. Returns `(loaded, removed)`.
    pub fn sync_data_from_dir(&mut self) -> io::Result<(usize, usize)> {
        let existing_keys: Vec<String> = self.data.keys().cloned().collect();
        let loaded = self.load_data_from_dir()?;

        let disk_keys = self.collect_disk_data_keys();
        let mut removed = 0;
        for key in &existing_keys {
            if !disk_keys.contains(key) {
                self.data.remove(key);
                removed += 1;
                info!("Removed stale data '{}' (deleted from disk)", key);
            }
        }

        if removed > 0 {
            info!("Sync removed {} stale data entries", removed);
        }
        Ok((loaded, removed))
    }

    /// Scan data directories and return the set of data keys on disk.
    fn collect_disk_data_keys(&self) -> std::collections::HashSet<String> {
        let mut keys = std::collections::HashSet::new();
        let rules_dir = match &self.rules_dir {
            Some(dir) => dir.clone(),
            None => return keys,
        };

        let tenant_data_dirs: Vec<(String, PathBuf)> = if self.multi_tenancy_enabled {
            // With tenants, `rules_dir` already is `<rules-dir>/tenants`.
            let tenants_dir = rules_dir.clone();
            if !tenants_dir.exists() {
                return keys;
            }
            fs::read_dir(&tenants_dir)
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter_map(|e| {
                    let tenant_id = e.file_name().to_string_lossy().to_string();
                    let data_dir = e.path().join("data");
                    if data_dir.exists() {
                        Some((tenant_id, data_dir))
                    } else {
                        None
                    }
                })
                .collect()
        } else {
            let data_dir = rules_dir.join("data");
            if data_dir.exists() {
                vec![(self.default_tenant.clone(), data_dir)]
            } else {
                vec![]
            }
        };

        for (tenant_id, data_dir) in tenant_data_dirs {
            let entries = match fs::read_dir(&data_dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str());
                if ext != Some("json") && ext != Some("yaml") && ext != Some("yml") {
                    continue;
                }
                if let Some(name) = path.file_stem().and_then(|s| s.to_str()) {
                    keys.insert(self.make_data_key(&tenant_id, name));
                }
            }
        }

        keys
    }

    /// Load the file of a rule, as opposed to one of its old versions. An .ordo
    /// file is refused while the rule has another file: that one would count
    /// after a restart.
    fn load_current_file(&self, path: &Path) -> io::Result<RuleSet> {
        match other_file(path) {
            Some(other) if is_rule_text(path) => Err(has_other_file(&other)),
            _ => self.load_ruleset_file(path),
        }
    }

    /// `path` now holds a rule. Report an .ordo file this leaves unused.
    fn report_unused_text(&self, path: &Path) {
        let text = path.with_extension("ordo");
        if text != path && is_rule_text(&text) {
            let error = has_other_file(path);
            warn!("{:?}: {}", text, error);
            let source = self.reload_source(&text);
            self.reload_errors.record(RULE, &source, error);
        }
    }

    /// Check the signature of a local rule file, or that it may go without.
    fn verify_local(
        &self,
        value: &serde_json::Value,
        signature: Option<&SignatureConfig>,
    ) -> io::Result<()> {
        let Some(verifier) = &self.signature_verifier else {
            return Ok(());
        };
        if signature.is_none() && self.allow_unsigned_local {
            return Ok(());
        }
        verifier.verify_json_value(value, signature).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Signature verification failed: {}", e),
            )
        })
    }

    /// Load a single ruleset from a file
    fn load_ruleset_file(&self, path: &Path) -> io::Result<RuleSet> {
        let mut ruleset = if is_rule_text(path) {
            // Text cannot hold a signature, so it is an unsigned file. Where
            // those are refused, it is refused before it is read.
            self.verify_local(&serde_json::Value::Null, None)
                .map_err(|e| {
                    let hint =
                        "rule text cannot hold a signature: convert it to JSON and sign that";
                    io::Error::new(e.kind(), format!("{e}; {hint}"))
                })?;
            ruleset_from_text(&fs::read_to_string(path)?)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
        } else {
            self.read_json_or_yaml(path)?
        };

        // Validate the loaded ruleset
        ruleset.validate().map_err(|errors| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Validation failed: {}", errors.join(", ")),
            )
        })?;

        // Pre-compile all expressions for faster execution
        ruleset.compile().map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Expression compilation failed: {}", e),
            )
        })?;

        Ok(ruleset)
    }

    /// When signature verification is not needed, deserializes directly to RuleSet
    /// (skipping the intermediate serde_json::Value step) for better performance.
    fn read_json_or_yaml(&self, path: &Path) -> io::Result<RuleSet> {
        let format = FileFormat::from_path(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Unknown file format"))?;

        let content = fs::read_to_string(path)?;

        let needs_signature_check = self.signature_verifier.is_some();

        if needs_signature_check {
            // Signature verification requires intermediate serde_json::Value
            let mut json_value: serde_json::Value = match format {
                FileFormat::Json => serde_json::from_str(&content)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
                FileFormat::Yaml => serde_yaml::from_str(&content)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
            };

            let signature = strip_signature(&mut json_value)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

            self.verify_local(&json_value, signature.as_ref())?;

            ruleset_from_json(json_value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        } else {
            // Fast path: deserialize directly to RuleSet (no intermediate Value).
            // A Studio-format file fails here and is converted instead.
            let direct = match format {
                FileFormat::Json => serde_json::from_str(&content).map_err(|e| e.to_string()),
                FileFormat::Yaml => serde_yaml::from_str(&content).map_err(|e| e.to_string()),
            };
            match direct {
                Ok(ruleset) => Ok(ruleset),
                Err(err) => studio_from_text(&content, format)
                    .unwrap_or(Err(err))
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            }
        }
    }

    /// Persist a ruleset to disk
    pub(crate) fn persist_ruleset(
        &self,
        tenant_id: &str,
        name: &str,
        ruleset: &RuleSet,
    ) -> io::Result<()> {
        // Reject names/tenants that would escape the rules directory.
        validate_tenant_and_name(tenant_id, name)?;

        let rules_dir = match self.tenant_rules_dir(tenant_id) {
            Some(dir) => dir,
            None => return Ok(()), // No persistence configured
        };

        // Ensure directory exists
        if !rules_dir.exists() {
            fs::create_dir_all(&rules_dir)?;
        }

        let filename = format!("{}.{}", name, self.default_format.extension());
        let path = rules_dir.join(&filename);

        let content = match self.default_format {
            FileFormat::Json => serde_json::to_string_pretty(ruleset)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
            FileFormat::Yaml => serde_yaml::to_string(ruleset)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
        };

        // Write atomically: write to a temp file, fsync it, then rename.
        // fsync before rename guarantees the data is on disk before the
        // directory entry flips; fsync the parent directory afterwards so the
        // rename itself survives a power loss.
        let temp_path = rules_dir.join(format!(".{}.tmp", name));
        {
            let mut file = fs::File::create(&temp_path)?;
            file.write_all(content.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&temp_path, &path)?;

        // Best-effort durability of the rename. Directory fsync is supported on
        // Unix; on platforms that don't support it the error is ignored.
        if let Ok(dir) = fs::File::open(&rules_dir) {
            let _ = dir.sync_all();
        }

        // Record self-write so file watcher doesn't trigger a redundant reload
        if let Some(ref rw) = self.recent_writes {
            rw.record_write(path.clone(), content.as_bytes());
        }

        self.clear_reload_errors(tenant_id, name);
        self.report_unused_text(&path);
        debug!("Persisted rule '{}' to {:?}", name, path);
        Ok(())
    }

    /// Delete a ruleset file from disk
    pub(crate) fn delete_file(&self, tenant_id: &str, name: &str) -> io::Result<()> {
        // Reject names/tenants that would escape the rules directory.
        validate_tenant_and_name(tenant_id, name)?;

        let rules_dir = match self.tenant_rules_dir(tenant_id) {
            Some(dir) => dir,
            None => return Ok(()), // No persistence configured
        };

        // Try to delete any format
        for format in [FileFormat::Json, FileFormat::Yaml] {
            let filename = format!("{}.{}", name, format.extension());
            let path = rules_dir.join(&filename);
            if path.exists() {
                fs::remove_file(&path)?;
                if let Some(ref rw) = self.recent_writes {
                    rw.record_delete(path.clone());
                }
                debug!("Deleted rule file {:?}", path);
            }
        }

        // Also try .yml, and .ordo unless it is a compiled file
        let yml_path = rules_dir.join(format!("{}.yml", name));
        let text_path = rules_dir.join(format!("{}.ordo", name));
        let text_exists = is_rule_text(&text_path);
        for (path, exists) in [
            (yml_path.clone(), yml_path.exists()),
            (text_path, text_exists),
        ] {
            if exists {
                fs::remove_file(&path)?;
                if let Some(ref rw) = self.recent_writes {
                    rw.record_delete(path.clone());
                }
                debug!("Deleted rule file {:?}", path);
            }
        }
        self.clear_reload_errors(tenant_id, name);

        Ok(())
    }

    // ==================== Version Management ====================

    /// Check if a filename is a version file (e.g., "payment-check.v1")
    fn is_version_file(file_stem: &str) -> bool {
        // Match pattern: name.v{number}
        VERSION_FILE_REGEX.is_match(file_stem)
    }

    /// Extract the base name from a version filename
    #[allow(dead_code)]
    fn extract_base_name(file_stem: &str) -> &str {
        // "payment-check.v1" -> "payment-check"
        if let Some(pos) = file_stem.rfind(".v") {
            let suffix = &file_stem[pos + 2..];
            if suffix.chars().all(|c| c.is_ascii_digit()) {
                return &file_stem[..pos];
            }
        }
        file_stem
    }

    /// Get the next version sequence number for a rule
    fn get_next_version_seq(&self, tenant_id: &str, name: &str) -> io::Result<u32> {
        let versions = self.list_version_files(tenant_id, name)?;
        Ok(versions.iter().map(|(seq, _)| *seq).max().unwrap_or(0) + 1)
    }

    /// List all version files for a rule, returns (seq, path) sorted by seq descending
    fn list_version_files(&self, tenant_id: &str, name: &str) -> io::Result<Vec<(u32, PathBuf)>> {
        let rules_dir = match self.tenant_rules_dir(tenant_id) {
            Some(dir) => dir,
            None => return Ok(vec![]),
        };

        if !rules_dir.exists() {
            return Ok(vec![]);
        }

        let mut versions = Vec::new();
        let pattern = format!("{}.v", name);

        for entry in fs::read_dir(rules_dir)? {
            let entry = entry?;
            let path = entry.path();

            if !path.is_file() {
                continue;
            }

            let file_stem = match path.file_stem().and_then(|s| s.to_str()) {
                Some(s) => s,
                None => continue,
            };

            // Check if this is a version file for this rule
            if file_stem.starts_with(&pattern) {
                let seq_str = &file_stem[pattern.len()..];
                if let Ok(seq) = seq_str.parse::<u32>() {
                    versions.push((seq, path));
                }
            }
        }

        // Sort by seq descending (newest first)
        versions.sort_by_key(|v| std::cmp::Reverse(v.0));
        Ok(versions)
    }

    /// Backup the current version before updating
    fn backup_current_version(&self, tenant_id: &str, name: &str) -> io::Result<()> {
        let rules_dir = match self.tenant_rules_dir(tenant_id) {
            Some(dir) => dir,
            None => return Ok(()),
        };

        // Find current file
        let current_path = rules_dir.join(format!("{}.{}", name, self.default_format.extension()));
        if !current_path.exists() {
            // Try other formats
            for format in [FileFormat::Json, FileFormat::Yaml] {
                let path = rules_dir.join(format!("{}.{}", name, format.extension()));
                if path.exists() {
                    return self.backup_file(tenant_id, &path, name);
                }
            }
            // Also try .yml and .ordo
            let yml_path = rules_dir.join(format!("{}.yml", name));
            if yml_path.exists() {
                return self.backup_file(tenant_id, &yml_path, name);
            }
            let text_path = rules_dir.join(format!("{}.ordo", name));
            if is_rule_text(&text_path) {
                return self.backup_file(tenant_id, &text_path, name);
            }
            return Ok(()); // No current file to backup
        }

        self.backup_file(tenant_id, &current_path, name)
    }

    /// Backup a specific file as a version
    fn backup_file(&self, tenant_id: &str, current_path: &Path, name: &str) -> io::Result<()> {
        let rules_dir = match self.tenant_rules_dir(tenant_id) {
            Some(dir) => dir,
            None => return Ok(()),
        };

        let next_seq = self.get_next_version_seq(tenant_id, name)?;
        let ext = current_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("json");
        let version_filename = format!("{}.v{}.{}", name, next_seq, ext);
        let version_path = rules_dir.join(&version_filename);

        fs::copy(current_path, &version_path)?;
        debug!(
            "Backed up '{}' to {:?} (version {})",
            name, version_path, next_seq
        );

        Ok(())
    }

    /// Clean up old versions beyond the limit
    fn cleanup_old_versions(&self, tenant_id: &str, name: &str) -> io::Result<()> {
        if self.max_versions == 0 {
            return Ok(()); // Keep all versions
        }

        let versions = self.list_version_files(tenant_id, name)?;

        // Delete versions beyond the limit
        for (seq, path) in versions.iter().skip(self.max_versions) {
            fs::remove_file(path)?;
            debug!("Deleted old version {} of '{}': {:?}", seq, name, path);
        }

        Ok(())
    }

    /// Delete all version files for a rule
    fn delete_all_versions(&self, tenant_id: &str, name: &str) -> io::Result<()> {
        let versions = self.list_version_files(tenant_id, name)?;

        for (seq, path) in versions {
            fs::remove_file(&path)?;
            debug!("Deleted version {} of '{}': {:?}", seq, name, path);
        }

        Ok(())
    }

    /// List all versions of a rule
    pub fn list_versions_for_tenant(
        &self,
        tenant_id: &str,
        name: &str,
    ) -> io::Result<VersionListResponse> {
        let current = self.get_for_tenant(tenant_id, name);
        let current_version = current
            .as_ref()
            .map(|r| r.config.version.clone())
            .unwrap_or_default();

        let version_files = self.list_version_files(tenant_id, name)?;
        let mut versions = Vec::new();

        for (seq, path) in version_files {
            // Get file modification time
            let created_at = fs::metadata(&path)
                .and_then(|m| m.modified())
                .map(format_system_time)
                .unwrap_or_else(|_| "unknown".to_string());

            // Load version to get the version string
            let version = match self.load_ruleset_file(&path) {
                Ok(ruleset) => ruleset.config.version,
                Err(_) => "unknown".to_string(),
            };

            versions.push(VersionInfo {
                seq,
                version,
                created_at,
            });
        }

        Ok(VersionListResponse {
            name: name.to_string(),
            current_version,
            versions,
        })
    }

    pub fn list_versions(&self, name: &str) -> io::Result<VersionListResponse> {
        self.list_versions_for_tenant(&self.default_tenant, name)
    }

    /// Get a specific version of a rule
    pub fn get_version_for_tenant(
        &self,
        tenant_id: &str,
        name: &str,
        seq: u32,
    ) -> io::Result<Option<RuleSet>> {
        let versions = self.list_version_files(tenant_id, name)?;

        for (v_seq, path) in versions {
            if v_seq == seq {
                let ruleset = self.load_ruleset_file(&path)?;
                return Ok(Some(ruleset));
            }
        }

        Ok(None)
    }

    pub fn get_version(&self, name: &str, seq: u32) -> io::Result<Option<RuleSet>> {
        self.get_version_for_tenant(&self.default_tenant, name, seq)
    }

    /// Rollback to a specific version
    pub fn rollback_to_version_for_tenant(
        &mut self,
        tenant_id: &str,
        name: &str,
        seq: u32,
    ) -> io::Result<Option<(String, String)>> {
        // Get the version to rollback to
        let version_ruleset = match self.get_version_for_tenant(tenant_id, name, seq)? {
            Some(r) => r,
            None => return Ok(None),
        };

        // Get current version for response
        let from_version = self
            .get_for_tenant(tenant_id, name)
            .map(|r| r.config.version.clone())
            .unwrap_or_default();
        let to_version = version_ruleset.config.version.clone();
        let sync_json = if self.sync_tx.is_some() {
            serde_json::to_string(&version_ruleset).ok()
        } else {
            None
        };

        // Backup current version first
        self.backup_current_version(tenant_id, name)?;

        // Persist the rolled-back version as current
        self.persist_ruleset(tenant_id, name, &version_ruleset)?;

        // Update memory cache
        let key = self.make_key(tenant_id, name);
        self.rulesets.insert(key, Arc::new(version_ruleset));

        // Cleanup old versions
        self.cleanup_old_versions(tenant_id, name)?;

        info!(
            "Rolled back '{}' for tenant '{}' from {} to {} (seq {})",
            name, tenant_id, from_version, to_version, seq
        );

        if let (Some(tx), Some(json)) = (&self.sync_tx, sync_json) {
            let _ = tx.send(SyncEvent::RulePut {
                tenant_id: tenant_id.to_string(),
                name: name.to_string(),
                ruleset_json: json,
                version: to_version.clone(),
                release_execution_id: None,
                target_server_ids: None,
            });
        }

        Ok(Some((from_version, to_version)))
    }

    pub fn rollback_to_version(
        &mut self,
        name: &str,
        seq: u32,
    ) -> io::Result<Option<(String, String)>> {
        let tenant_id = self.default_tenant.clone();
        self.rollback_to_version_for_tenant(&tenant_id, name, seq)
    }

    /// Add or update a ruleset
    ///
    /// If persistence is enabled, the ruleset is also written to disk.
    /// If the rule already exists, the current version is backed up first.
    /// Expressions are automatically compiled for faster execution.
    pub fn put(&mut self, ruleset: RuleSet) -> Result<(), Vec<String>> {
        let tenant_id = self
            .normalize_tenant(ruleset.config.tenant_id.as_deref())
            .to_string();
        self.put_for_tenant(&tenant_id, ruleset)
    }

    pub fn put_for_tenant(
        &mut self,
        tenant_id: &str,
        mut ruleset: RuleSet,
    ) -> Result<(), Vec<String>> {
        // Reject names/tenants that would escape the rules directory before
        // any further work.
        if let Err(e) = validate_tenant_and_name(tenant_id, &ruleset.config.name) {
            return Err(vec![e.to_string()]);
        }

        // Validate before storing
        ruleset.validate()?;

        // Pre-compile all expressions for faster execution
        if let Err(e) = ruleset.compile() {
            return Err(vec![format!("Expression compilation error: {}", e)]);
        }

        let name = ruleset.config.name.clone();
        ruleset.config.tenant_id = Some(tenant_id.to_string());

        // Enforce resource limits for new rules only (updates are always allowed)
        let is_new = !self.exists_for_tenant(tenant_id, &name);
        if is_new {
            if let Some(max_per_tenant) = self.max_rules_per_tenant {
                if self.count_for_tenant(tenant_id) >= max_per_tenant {
                    return Err(vec![format!(
                        "Resource limit exceeded: tenant '{}' already has {} rulesets (max {})",
                        tenant_id,
                        self.count_for_tenant(tenant_id),
                        max_per_tenant
                    )]);
                }
            }
            if let Some(max_total) = self.max_total_rules {
                if self.rulesets.len() >= max_total {
                    return Err(vec![format!(
                        "Resource limit exceeded: store already contains {} rulesets (max {})",
                        self.rulesets.len(),
                        max_total
                    )]);
                }
            }
        }

        // ── WAL: record intent before any disk mutation ──────────────
        let wal_seq: Option<u64> = if let Some(ref wal) = self.wal {
            if self.rules_dir.is_some() {
                match serde_json::to_string(&ruleset) {
                    Ok(json) => match wal.prepare(WalOpKind::Put, tenant_id, &name, Some(&json)) {
                        Ok(seq) => Some(seq),
                        Err(e) => {
                            error!("WAL prepare failed for '{}': {}", name, e);
                            return Err(vec![format!("WAL prepare error: {}", e)]);
                        }
                    },
                    Err(e) => {
                        error!("Failed to serialize ruleset '{}' for WAL: {}", name, e);
                        return Err(vec![format!("Serialization error: {}", e)]);
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        // Backup current version if it exists (for version history)
        if self.rules_dir.is_some() && self.exists_for_tenant(tenant_id, &name) {
            if let Err(e) = self.backup_current_version(tenant_id, &name) {
                warn!("Failed to backup current version of '{}': {}", name, e);
                // Continue anyway - backup failure shouldn't block update
            }
        }

        // Persist to disk if enabled
        if let Err(e) = self.persist_ruleset(tenant_id, &name, &ruleset) {
            error!("Failed to persist rule '{}': {}", name, e);
            if let (Some(ref wal), Some(seq)) = (&self.wal, wal_seq) {
                wal.abort(seq, &WalOpKind::Put, tenant_id, &name);
            }
            return Err(vec![format!("Persistence error: {}", e)]);
        }

        // ── WAL: mark committed after successful disk write ───────────
        if let (Some(ref wal), Some(seq)) = (&self.wal, wal_seq) {
            if let Err(e) = wal.commit(seq, &WalOpKind::Put, tenant_id, &name) {
                // Non-fatal: the rename already succeeded.  On next startup the
                // uncommitted prepare entry will be replayed, which is idempotent.
                warn!("WAL commit failed for '{}' (non-fatal): {}", name, e);
            }
        }

        // Cleanup old versions beyond the limit
        if self.rules_dir.is_some() {
            if let Err(e) = self.cleanup_old_versions(tenant_id, &name) {
                warn!("Failed to cleanup old versions of '{}': {}", name, e);
            }
        }

        // Serialize for sync before moving into Arc
        let sync_json = if self.sync_tx.is_some() {
            serde_json::to_string(&ruleset).ok()
        } else {
            None
        };

        let version = ruleset.config.version.clone();
        let key = self.make_key(tenant_id, &name);
        self.rulesets.insert(key, Arc::new(ruleset));

        // Record store operation metric
        metrics::record_store_operation("put");

        // Publish sync event (non-blocking, best-effort)
        if let (Some(tx), Some(json)) = (&self.sync_tx, sync_json) {
            let _ = tx.send(SyncEvent::RulePut {
                tenant_id: tenant_id.to_string(),
                name,
                ruleset_json: json,
                version,
                release_execution_id: None,
                target_server_ids: None,
            });
        }

        Ok(())
    }

    /// Get a ruleset by name
    pub fn get(&self, name: &str) -> Option<Arc<RuleSet>> {
        self.get_for_tenant(&self.default_tenant, name)
    }

    pub fn get_for_tenant(&self, tenant_id: &str, name: &str) -> Option<Arc<RuleSet>> {
        metrics::record_store_operation("get");
        let key = self.make_key(tenant_id, name);
        self.rulesets.get(&key).cloned()
    }

    /// [`Self::exec_target_for_tenant`] for the default tenant.
    pub fn exec_target(&self, name: &str) -> Option<ExecTarget> {
        self.exec_target_for_tenant(&self.default_tenant, name)
    }

    /// Everything needed to run `name` for this tenant, or `None` if the
    /// ruleset does not exist.
    pub fn exec_target_for_tenant(&self, tenant_id: &str, name: &str) -> Option<ExecTarget> {
        let ruleset = self.get_for_tenant(tenant_id, name)?;
        let calls = self.called_rulesets_for_tenant(tenant_id, &ruleset);
        Some(ExecTarget {
            data: self.get_all_data_for_tenant(tenant_id),
            calls,
            ruleset,
        })
    }

    /// Rulesets that `ruleset` can reach through `call_rule_set`, looked up in
    /// this tenant. Returns `None` when the ruleset calls nothing, so plain
    /// rulesets pay only for a scan of their steps.
    pub fn called_rulesets_for_tenant(
        &self,
        tenant_id: &str,
        ruleset: &RuleSet,
    ) -> Option<CalledRuleSets> {
        let mut pending: Vec<String> = ruleset
            .called_rulesets()
            .into_iter()
            .map(str::to_string)
            .collect();
        if pending.is_empty() {
            return None;
        }
        let mut found = HashMap::new();
        while let Some(name) = pending.pop() {
            if found.contains_key(&name) {
                continue;
            }
            // A missing callee is left out; the executor reports it by name.
            if let Some(callee) = self.get_for_tenant(tenant_id, &name) {
                pending.extend(
                    callee
                        .called_rulesets()
                        .into_iter()
                        .filter(|n| !found.contains_key(*n))
                        .map(str::to_string),
                );
                found.insert(name, callee);
            }
        }
        Some(CalledRuleSets(found))
    }

    /// Delete a ruleset
    ///
    /// If persistence is enabled, the ruleset file and all version files are deleted from disk.
    #[cfg(test)]
    pub fn delete(&mut self, name: &str) -> io::Result<bool> {
        let tenant_id = self.default_tenant.clone();
        self.delete_for_tenant(&tenant_id, name)
    }

    /// Returns whether the ruleset existed. On an error it is still there: its
    /// file could not be removed, so a restart would have brought it back.
    pub fn delete_for_tenant(&mut self, tenant_id: &str, name: &str) -> io::Result<bool> {
        let key = self.make_key(tenant_id, name);
        if !self.rulesets.contains_key(&key) {
            return Ok(false);
        }

        // ── WAL: record delete intent before removing files ───────
        let wal_seq: Option<u64> = if let Some(ref wal) = self.wal {
            if self.rules_dir.is_some() {
                match wal.prepare(WalOpKind::Delete, tenant_id, name, None) {
                    Ok(seq) => Some(seq),
                    Err(e) => {
                        warn!("WAL prepare for delete of '{}' failed: {}", name, e);
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Err(e) = self.delete_file(tenant_id, name) {
            error!("Failed to delete rule file for '{}': {}", name, e);
            if let (Some(ref wal), Some(seq)) = (&self.wal, wal_seq) {
                wal.abort(seq, &WalOpKind::Delete, tenant_id, name);
            }
            return Err(e);
        }
        self.rulesets.remove(&key);
        metrics::record_store_operation("delete");

        // Delete all version files
        if let Err(e) = self.delete_all_versions(tenant_id, name) {
            error!("Failed to delete version files for '{}': {}", name, e);
        }

        // ── WAL: commit after successful file deletion ────────────
        if let (Some(ref wal), Some(seq)) = (&self.wal, wal_seq) {
            if let Err(e) = wal.commit(seq, &WalOpKind::Delete, tenant_id, name) {
                warn!(
                    "WAL commit for delete of '{}' failed (non-fatal): {}",
                    name, e
                );
            }
        }

        // Publish sync event (non-blocking, best-effort)
        if let Some(tx) = &self.sync_tx {
            let _ = tx.send(SyncEvent::RuleDeleted {
                tenant_id: tenant_id.to_string(),
                name: name.to_string(),
            });
        }

        Ok(true)
    }

    /// List all ruleset names
    pub fn list(&self) -> Vec<RuleSetInfo> {
        self.list_for_tenant(&self.default_tenant)
    }

    pub fn list_for_tenant(&self, tenant_id: &str) -> Vec<RuleSetInfo> {
        metrics::record_store_operation("list");
        self.rulesets
            .values()
            .filter(|rs| {
                if self.multi_tenancy_enabled {
                    rs.config.tenant_id.as_deref() == Some(tenant_id)
                } else {
                    // In non-multi-tenancy mode, match rules with no tenant or default tenant
                    rs.config.tenant_id.is_none()
                        || rs.config.tenant_id.as_deref() == Some(tenant_id)
                }
            })
            .map(|rs| RuleSetInfo {
                name: rs.config.name.clone(),
                version: rs.config.version.clone(),
                description: rs.config.description.clone(),
                step_count: rs.steps.len(),
            })
            .collect()
    }

    /// Check if a ruleset exists
    pub fn exists(&self, name: &str) -> bool {
        self.exists_for_tenant(&self.default_tenant, name)
    }

    pub fn exists_for_tenant(&self, tenant_id: &str, name: &str) -> bool {
        let key = self.make_key(tenant_id, name);
        self.rulesets.contains_key(&key)
    }

    /// Set the sync event channel for NATS publishing.
    ///
    /// After this is set, `put_for_tenant` and `delete_for_tenant` will
    /// send events to the channel so the NATS publisher can propagate them.
    pub fn set_sync_tx(&mut self, tx: mpsc::UnboundedSender<SyncEvent>) {
        self.sync_tx = Some(tx);
    }

    /// Apply a ruleset received via NATS sync, from [`parse_synced_ruleset`].
    ///
    /// Does nothing when the store already has the same content, in memory and on
    /// disk; the version alone says nothing about that. Otherwise replaces the
    /// ruleset, on disk first when persistence is enabled. Does **not** publish
    /// further sync events.
    #[cfg(any(feature = "nats-sync", test))]
    pub fn apply_sync_put(&mut self, tenant_id: &str, mut ruleset: RuleSet) -> io::Result<SyncPut> {
        ruleset.config.tenant_id = Some(tenant_id.to_string());

        let name = ruleset.config.name.clone();

        // Reject names/tenants that would escape the rules directory.
        validate_tenant_and_name(tenant_id, &name)?;

        let outcome = match self.get_for_tenant(tenant_id, &name) {
            Some(existing)
                if same_content(&existing, &ruleset) && self.is_on_disk(tenant_id, &name) =>
            {
                return Ok(SyncPut::Unchanged)
            }
            Some(existing) => SyncPut::Updated {
                from_version: existing.config.version.clone(),
            },
            None => SyncPut::Created,
        };

        // ── WAL: record intent before any disk mutation ──────────────
        // Mirrors the local `put_for_tenant` path so rules arriving via the
        // Studio→NATS publish path are equally crash-protected.
        let wal_seq: Option<u64> = if let Some(ref wal) = self.wal {
            if self.rules_dir.is_some() {
                let json = serde_json::to_string(&ruleset)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                match wal.prepare(WalOpKind::Put, tenant_id, &name, Some(&json)) {
                    Ok(seq) => Some(seq),
                    Err(e) => {
                        error!("WAL prepare failed for synced '{}': {}", name, e);
                        return Err(e);
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        if self.rules_dir.is_some() && self.exists_for_tenant(tenant_id, &name) {
            if let Err(e) = self.backup_current_version(tenant_id, &name) {
                warn!(
                    "Failed to backup current version of '{}' during sync apply: {}",
                    name, e
                );
            }
        }
        if let Err(e) = self.persist_ruleset(tenant_id, &name, &ruleset) {
            if let (Some(ref wal), Some(seq)) = (&self.wal, wal_seq) {
                wal.abort(seq, &WalOpKind::Put, tenant_id, &name);
            }
            return Err(io::Error::other(format!(
                "Failed to persist synced ruleset '{}': {}",
                name, e
            )));
        }

        // ── WAL: mark committed after successful disk write ───────────
        if let (Some(ref wal), Some(seq)) = (&self.wal, wal_seq) {
            if let Err(e) = wal.commit(seq, &WalOpKind::Put, tenant_id, &name) {
                // Non-fatal: the rename already succeeded. On next startup the
                // uncommitted prepare entry will be replayed, which is idempotent.
                warn!("WAL commit failed for synced '{}' (non-fatal): {}", name, e);
            }
        }

        if self.rules_dir.is_some() {
            if let Err(e) = self.cleanup_old_versions(tenant_id, &name) {
                warn!("Failed to cleanup synced versions of '{}': {}", name, e);
            }
        }
        let key = self.make_key(tenant_id, &name);
        self.rulesets.insert(key, Arc::new(ruleset));
        metrics::set_rules_count(self.rulesets.len() as i64);
        metrics::set_tenant_rules_count(tenant_id, self.list_for_tenant(tenant_id).len() as i64);

        Ok(outcome)
    }

    /// Apply a rule delete received via NATS sync without publishing another event.
    ///
    /// On an error the ruleset is still there: its file could not be removed, so a
    /// restart would have brought it back.
    #[cfg(any(feature = "nats-sync", test))]
    pub fn apply_sync_delete(&mut self, tenant_id: &str, name: &str) -> io::Result<bool> {
        let key = self.make_key(tenant_id, name);
        if !self.rulesets.contains_key(&key) {
            return Ok(false);
        }
        self.delete_file(tenant_id, name)?;
        self.rulesets.remove(&key);

        if let Err(e) = self.delete_all_versions(tenant_id, name) {
            warn!(
                "Failed to delete synced version files for '{}' (tenant '{}'): {}",
                name, tenant_id, e
            );
        }
        metrics::set_rules_count(self.rulesets.len() as i64);
        metrics::set_tenant_rules_count(tenant_id, self.list_for_tenant(tenant_id).len() as i64);

        Ok(true)
    }

    /// Delete every ruleset for a tenant without republishing sync events.
    #[cfg(any(feature = "nats-sync", test))]
    pub fn apply_sync_delete_tenant(&mut self, tenant_id: &str) -> io::Result<usize> {
        let names: Vec<String> = self
            .list_for_tenant(tenant_id)
            .into_iter()
            .map(|info| info.name)
            .collect();

        let mut removed = 0usize;
        for name in names {
            if self.apply_sync_delete(tenant_id, &name)? {
                removed += 1;
            }
        }

        if removed > 0 {
            if let Some(dir) = self.tenant_rules_dir(tenant_id) {
                if let Err(e) = fs::remove_dir(&dir) {
                    if e.kind() != io::ErrorKind::NotFound {
                        debug!(
                            "Tenant rules directory cleanup skipped for '{}' at {:?}: {}",
                            tenant_id, dir, e
                        );
                    }
                }
            }
        }

        Ok(removed)
    }

    /// Get executor reference
    pub fn executor(&self) -> &RuleExecutor {
        &self.executor
    }

    /// Get the rules directory path (if configured)
    pub fn rules_dir(&self) -> Option<&Path> {
        self.rules_dir.as_deref()
    }

    /// Hot-reload a single rule file from disk.
    ///
    /// Reads the file, parses/validates/compiles the ruleset, then atomically
    /// replaces the in-memory entry. Ongoing executions holding the old `Arc`
    /// are unaffected.
    pub fn reload_file(&mut self, path: &Path) -> io::Result<()> {
        if !is_rule_file(path) {
            // An .ordo file that was text may hold a compiled ruleset now.
            return match path.extension() {
                Some(ext) if ext == "ordo" => self.remove_by_path(path),
                _ => Ok(()),
            };
        }

        let file_stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid filename"))?
            .to_string();

        if Self::is_version_file(&file_stem) {
            return Ok(());
        }

        // Skip temp files produced by atomic writes
        if file_stem.starts_with('.') {
            return Ok(());
        }

        let tenant_id = self.tenant_id_from_path(path);

        let source = self.reload_source(path);
        let mut ruleset = match self.load_current_file(path) {
            Ok(ruleset) => ruleset,
            Err(e) => {
                self.reload_errors.record(RULE, &source, &e);
                return Err(e);
            }
        };
        self.reload_errors.clear(RULE, &source);
        self.report_unused_text(path);
        ruleset.config.tenant_id = Some(tenant_id.clone());

        let key = self.make_key(&tenant_id, &file_stem);
        info!(
            "Hot-reloaded rule '{}' (tenant '{}') from {:?}",
            file_stem, tenant_id, path
        );
        self.rulesets.insert(key, Arc::new(ruleset));
        metrics::set_rules_count(self.rulesets.len() as i64);

        Ok(())
    }

    /// Remove a rule whose backing file was deleted.
    ///
    /// Derives the rule key from the file path and removes the in-memory entry.
    /// If the rule has another file, that one is loaded instead: renaming
    /// `fees.json` to `fees.ordo` must not stop the rule, in whichever order
    /// the two changes are seen.
    pub fn remove_by_path(&mut self, path: &Path) -> io::Result<()> {
        let file_stem = match path.file_stem().and_then(|s| s.to_str()) {
            Some(s) => s.to_string(),
            None => return Ok(()),
        };

        if Self::is_version_file(&file_stem) || file_stem.starts_with('.') {
            return Ok(());
        }

        self.reload_errors.clear(RULE, &self.reload_source(path));
        if let Some(other) = other_file(path) {
            return self.reload_file(&other);
        }

        let tenant_id = self.tenant_id_from_path(path);
        let key = self.make_key(&tenant_id, &file_stem);

        if self.rulesets.remove(&key).is_some() {
            info!(
                "Removed rule '{}' (tenant '{}') — backing file deleted",
                file_stem, tenant_id
            );
            metrics::set_rules_count(self.rulesets.len() as i64);
        }

        Ok(())
    }

    /// Derive the tenant id from a file path by inspecting the parent directory.
    fn tenant_id_from_path(&self, path: &Path) -> String {
        if !self.multi_tenancy_enabled {
            return self.default_tenant.clone();
        }
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.default_tenant.clone())
    }

    /// Get the number of loaded rules
    pub fn len(&self) -> usize {
        self.rulesets.len()
    }

    /// Check if the store is empty
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.rulesets.is_empty()
    }

    // ==================== External Data Store ====================

    fn make_data_key(&self, tenant_id: &str, name: &str) -> String {
        format!("{}:{}", tenant_id, name)
    }

    /// Get the data directory path for a tenant
    fn data_dir_for_tenant(&self, tenant_id: &str) -> Option<PathBuf> {
        self.rules_dir.as_ref().map(|dir| {
            if self.multi_tenancy_enabled {
                dir.join(tenant_id).join("data")
            } else {
                dir.join("data")
            }
        })
    }

    /// Put external reference data for a tenant
    pub fn put_data_for_tenant(
        &mut self,
        tenant_id: &str,
        name: &str,
        value: ordo_core::context::Value,
    ) -> io::Result<()> {
        let key = self.make_data_key(tenant_id, name);

        // Persist to disk first, so a failed write doesn't leave stale in-memory data
        if let Some(data_dir) = self.data_dir_for_tenant(tenant_id) {
            fs::create_dir_all(&data_dir)?;
            let path = data_dir.join(format!("{}.json", name));
            let json = serde_json::to_string_pretty(&value)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            fs::write(&path, json)?;
            info!(
                "Persisted data '{}' for tenant '{}' to {:?}",
                name, tenant_id, path
            );
        }

        self.data.insert(key, Arc::new(value));

        Ok(())
    }

    /// Get external reference data for a tenant
    pub fn get_data_for_tenant(
        &self,
        tenant_id: &str,
        name: &str,
    ) -> Option<Arc<ordo_core::context::Value>> {
        let key = self.make_data_key(tenant_id, name);
        self.data.get(&key).cloned()
    }

    /// Delete external reference data for a tenant
    pub fn delete_data_for_tenant(&mut self, tenant_id: &str, name: &str) -> bool {
        let key = self.make_data_key(tenant_id, name);
        let existed = self.data.remove(&key).is_some();

        if existed {
            if let Some(data_dir) = self.data_dir_for_tenant(tenant_id) {
                let path = data_dir.join(format!("{}.json", name));
                if path.exists() {
                    if let Err(e) = fs::remove_file(&path) {
                        warn!("Failed to delete data file {:?}: {}", path, e);
                    }
                }
            }
        }

        existed
    }

    /// List all external reference data names for a tenant
    pub fn list_data_for_tenant(&self, tenant_id: &str) -> Vec<String> {
        let prefix = format!("{}:", tenant_id);
        self.data
            .keys()
            .filter_map(|k| k.strip_prefix(&prefix).map(|name| name.to_string()))
            .collect()
    }

    /// Get all data for a tenant merged into a single Value::Object
    pub fn get_all_data_for_tenant(&self, tenant_id: &str) -> ordo_core::context::Value {
        let prefix = format!("{}:", tenant_id);
        let mut map = std::collections::HashMap::new();
        for (k, v) in &self.data {
            if let Some(name) = k.strip_prefix(&prefix) {
                map.insert(name.to_string(), v.as_ref().clone());
            }
        }
        if map.is_empty() {
            Value::Null
        } else {
            Value::object(map)
        }
    }

    /// Load external data from the data directory during startup
    pub fn load_data_from_dir(&mut self) -> io::Result<usize> {
        let rules_dir = match &self.rules_dir {
            Some(dir) => dir.clone(),
            None => return Ok(0),
        };

        let mut loaded = 0;

        let tenant_data_dirs: Vec<(String, PathBuf)> = if self.multi_tenancy_enabled {
            // With tenants, `rules_dir` already is `<rules-dir>/tenants`.
            let tenants_dir = rules_dir.clone();
            if !tenants_dir.exists() {
                return Ok(0);
            }
            fs::read_dir(&tenants_dir)?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter_map(|e| {
                    let tenant_id = e.file_name().to_string_lossy().to_string();
                    let data_dir = e.path().join("data");
                    if data_dir.exists() {
                        Some((tenant_id, data_dir))
                    } else {
                        None
                    }
                })
                .collect()
        } else {
            let data_dir = rules_dir.join("data");
            if data_dir.exists() {
                vec![(self.default_tenant.clone(), data_dir)]
            } else {
                vec![]
            }
        };

        for (tenant_id, data_dir) in tenant_data_dirs {
            let entries = fs::read_dir(&data_dir)?;
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str());
                if ext != Some("json") && ext != Some("yaml") && ext != Some("yml") {
                    continue;
                }
                let name = match path.file_stem().and_then(|s| s.to_str()) {
                    Some(n) => n.to_string(),
                    None => continue,
                };

                let content = fs::read_to_string(&path)?;
                let value: ordo_core::context::Value = if ext == Some("json") {
                    serde_json::from_str(&content)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                } else {
                    serde_yaml::from_str(&content)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                };

                let key = self.make_data_key(&tenant_id, &name);
                self.data.insert(key, Arc::new(value));
                loaded += 1;
                info!(
                    "Loaded data '{}' for tenant '{}' from {:?}",
                    name, tenant_id, path
                );
            }
        }

        if loaded > 0 {
            info!("Loaded {} external data entries", loaded);
        }
        Ok(loaded)
    }
}

impl Default for RuleStore {
    fn default() -> Self {
        Self::new()
    }
}

/// RuleSet info for listing
#[derive(serde::Serialize)]
pub struct RuleSetInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub step_count: usize,
}

/// Format a SystemTime as ISO 8601 string
fn format_system_time(time: SystemTime) -> String {
    let datetime: chrono::DateTime<chrono::Utc> = time.into();
    datetime.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ordo_core::prelude::{RuleSet, Step, TerminalResult};
    use tempfile::TempDir;

    fn create_test_ruleset(name: &str) -> RuleSet {
        let mut ruleset = RuleSet::new(name, "start");
        ruleset.add_step(Step::terminal(
            "start",
            "Start",
            TerminalResult::new("OK").with_message("Test completed"),
        ));
        ruleset
    }

    #[test]
    fn test_validate_path_component_rejects_traversal() {
        // Parent references and separators must be rejected.
        assert!(validate_path_component("ruleset name", "..").is_err());
        assert!(validate_path_component("ruleset name", "../foo").is_err());
        assert!(validate_path_component("ruleset name", "a/b").is_err());
        assert!(validate_path_component("ruleset name", "a\\b").is_err());
        assert!(validate_path_component("ruleset name", "foo/../bar").is_err());
        assert!(validate_path_component("ruleset name", "a\0b").is_err());
        assert!(validate_path_component("ruleset name", "").is_err());
        assert!(validate_path_component("ruleset name", "a b").is_err());

        // Conservative allow-list passes.
        assert!(validate_path_component("ruleset name", "payment-check").is_ok());
        assert!(validate_path_component("ruleset name", "rule_v1.2.3").is_ok());
        assert!(validate_path_component("tenant id", "tenant-123").is_ok());
    }

    #[test]
    fn test_put_rejects_traversal_name() {
        let temp_dir = TempDir::new().unwrap();
        let mut store = RuleStore::new_with_persistence(temp_dir.path().to_path_buf());

        let ruleset = create_test_ruleset("../escape");
        let err = store.put(ruleset).unwrap_err();
        assert!(err[0].contains("escape") || err[0].contains(".."));
        // Nothing must have been written outside the rules dir.
        assert!(!store.exists("../escape"));
    }

    #[test]
    fn test_persist_ruleset_rejects_traversal() {
        let temp_dir = TempDir::new().unwrap();
        let store = RuleStore::new_with_persistence(temp_dir.path().to_path_buf());
        let ruleset = create_test_ruleset("ok");
        assert!(store
            .persist_ruleset("default", "../evil", &ruleset)
            .is_err());
        assert!(store.persist_ruleset("../evil", "ok", &ruleset).is_err());
        assert!(store.persist_ruleset("default", "ok", &ruleset).is_ok());
    }

    #[test]
    fn test_apply_sync_put_writes_through_wal() {
        use crate::wal::{WalEntryState, WalManager, WalOpKind};

        let temp_dir = TempDir::new().unwrap();
        let mut store = RuleStore::new_with_persistence(temp_dir.path().to_path_buf());

        let wal_dir = temp_dir.path().join("wal");
        let wal = Arc::new(WalManager::open(wal_dir, 64 * 1024 * 1024, 3).unwrap());
        store.set_wal(wal.clone());

        let ruleset = create_test_ruleset("synced-rule");
        store.apply_sync_put("default", ruleset).unwrap();

        let entries = wal.read_all_entries().unwrap();
        // Expect both a prepared and a committed entry for the sync put.
        assert!(entries.iter().any(|e| matches!(e.op, WalOpKind::Put)
            && matches!(e.state, WalEntryState::Prepared)
            && e.name == "synced-rule"));
        assert!(entries.iter().any(|e| matches!(e.op, WalOpKind::Put)
            && matches!(e.state, WalEntryState::Committed)
            && e.name == "synced-rule"));
        // No pending (uncommitted) entries should remain.
        assert_eq!(wal.pending_entry_count(), 0);
    }

    #[test]
    fn test_apply_sync_put_rejects_traversal() {
        let temp_dir = TempDir::new().unwrap();
        let mut store = RuleStore::new_with_persistence(temp_dir.path().to_path_buf());
        let ruleset = create_test_ruleset("../escape");
        assert!(store.apply_sync_put("default", ruleset).is_err());
    }

    /// `name` calls `callee` (if any) and returns `code` with the callee's code.
    fn calling_ruleset(name: &str, callee: Option<&str>, code: &str) -> RuleSet {
        let entry = if callee.is_some() { "call" } else { "done" };
        let output = if callee.is_some() {
            r#"[["callee_code", "$sub.code"]]"#
        } else {
            "[]"
        };
        let call_step = callee
            .map(|c| {
                format!(
                    r#""call": {{"id": "call", "name": "Call", "type": "action",
                        "actions": [{{"action": "call_rule_set", "ruleset_name": "{c}",
                                     "result_variable": "sub"}}],
                        "next_step": "done"}},"#
                )
            })
            .unwrap_or_default();
        RuleSet::from_json_compiled(&format!(
            r#"{{"config": {{"name": "{name}", "entry_step": "{entry}"}},
                "steps": {{{call_step}
                  "done": {{"id": "done", "name": "Done", "type": "terminal",
                           "result": {{"code": "{code}", "message": "", "output": {output}}}}}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn test_exec_target_resolves_calls_in_own_tenant() {
        let mut store = RuleStore::new();
        store.enable_multi_tenancy("default".to_string());
        for tenant in ["a", "b"] {
            store
                .put_for_tenant(tenant, calling_ruleset("parent", Some("child"), "P"))
                .unwrap();
            store
                .put_for_tenant(tenant, calling_ruleset("child", None, tenant))
                .unwrap();
        }
        let executor = RuleExecutor::new();
        for tenant in ["a", "b"] {
            let target = store.exec_target_for_tenant(tenant, "parent").unwrap();
            let result = target
                .execute(&executor, Value::object(Default::default()), None)
                .unwrap();
            assert_eq!(
                result.output.get_path("callee_code"),
                Some(&Value::string(tenant))
            );
        }
    }

    #[test]
    fn test_exec_target_follows_nested_and_recursive_calls() {
        let mut store = RuleStore::new();
        store
            .put(calling_ruleset("top", Some("middle"), "TOP"))
            .unwrap();
        store
            .put(calling_ruleset("middle", Some("leaf"), "MIDDLE"))
            .unwrap();
        store.put(calling_ruleset("leaf", None, "LEAF")).unwrap();
        // Calls itself: the snapshot must terminate, the executor's depth limit stops the run.
        store
            .put(calling_ruleset("loop", Some("loop"), "LOOP"))
            .unwrap();

        let executor = RuleExecutor::new();
        let top = store.exec_target("top").unwrap();
        let result = top
            .execute(&executor, Value::object(Default::default()), None)
            .unwrap();
        assert_eq!(
            result.output.get_path("callee_code"),
            Some(&Value::string("MIDDLE"))
        );

        let looping = store.exec_target("loop").unwrap();
        let err = looping
            .execute(&executor, Value::object(Default::default()), None)
            .unwrap_err();
        assert!(err.to_string().contains("max nesting depth"), "{err}");

        // A plain ruleset gets no snapshot at all.
        assert!(store.exec_target("leaf").unwrap().calls.is_none());
    }

    #[test]
    fn test_exec_target_injects_external_data() {
        let mut store = RuleStore::new();
        store.put(create_test_ruleset("plain")).unwrap();
        let mut input = Value::object(Default::default());
        store.exec_target("plain").unwrap().inject_data(&mut input);
        assert!(input.get_path("$data").is_none());

        store
            .put_data_for_tenant(
                "default",
                "limits",
                serde_json::from_str(r#"{"max": 5}"#).unwrap(),
            )
            .unwrap();
        store.exec_target("plain").unwrap().inject_data(&mut input);
        assert_eq!(input.get_path("$data.limits.max"), Some(&Value::int(5)));
    }

    #[test]
    fn test_in_memory_store() {
        let mut store = RuleStore::new();
        assert!(!store.persistence_enabled());

        let ruleset = create_test_ruleset("test-rule");
        store.put(ruleset).unwrap();

        assert!(store.exists("test-rule"));
        assert_eq!(store.len(), 1);

        store.delete("test-rule").unwrap();
        assert!(!store.exists("test-rule"));
    }

    #[test]
    fn test_persistence_store() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence(rules_dir.clone());
        assert!(store.persistence_enabled());

        // Add a rule
        let ruleset = create_test_ruleset("payment-check");
        store.put(ruleset).unwrap();

        // Verify file was created
        let file_path = rules_dir.join("payment-check.json");
        assert!(file_path.exists());

        // Create a new store and load from directory
        let mut store2 = RuleStore::new_with_persistence(rules_dir.clone());
        let loaded = store2.load_from_dir().unwrap();
        assert_eq!(loaded, 1);
        assert!(store2.exists("payment-check"));

        // Delete and verify file is removed
        store2.delete("payment-check").unwrap();
        assert!(!file_path.exists());
    }

    #[test]
    fn test_load_yaml_files() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        // Create a YAML rule file with correct structure
        let yaml_content = r#"
config:
  name: yaml-rule
  version: "1.0.0"
  description: YAML test rule
  entry_step: start
steps:
  start:
    id: start
    name: Start
    type: terminal
    result:
      code: OK
      message: YAML rule executed
"#;
        fs::write(rules_dir.join("yaml-rule.yaml"), yaml_content).unwrap();

        let mut store = RuleStore::new_with_persistence(rules_dir);
        let loaded = store.load_from_dir().unwrap();
        assert_eq!(loaded, 1);
        assert!(store.exists("yaml-rule"));
    }

    #[test]
    fn test_json_priority_over_yaml() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        // Create both JSON and YAML for the same rule
        let json_ruleset = create_test_ruleset("priority-test");
        let json_content = serde_json::to_string_pretty(&json_ruleset).unwrap();
        fs::write(rules_dir.join("priority-test.json"), &json_content).unwrap();

        let yaml_content = r#"
config:
  name: priority-test
  version: "2.0.0"
  description: YAML version (should be ignored)
  entry_step: start
steps:
  start:
    id: start
    name: Start
    type: terminal
    result:
      code: YAML
      message: From YAML
"#;
        fs::write(rules_dir.join("priority-test.yaml"), yaml_content).unwrap();

        let mut store = RuleStore::new_with_persistence(rules_dir);
        let loaded = store.load_from_dir().unwrap();
        assert_eq!(loaded, 1); // Only one should be loaded

        // JSON should take priority (version 1.0.0)
        let loaded_rule = store.get("priority-test").unwrap();
        assert_eq!(loaded_rule.config.version, "1.0.0");
    }

    #[test]
    fn test_empty_directory() {
        let temp_dir = TempDir::new().unwrap();
        let mut store = RuleStore::new_with_persistence(temp_dir.path().to_path_buf());
        let loaded = store.load_from_dir().unwrap();
        assert_eq!(loaded, 0);
    }

    #[test]
    fn test_nonexistent_directory_created() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().join("new_rules_dir");

        let mut store = RuleStore::new_with_persistence(rules_dir.clone());
        store.load_from_dir().unwrap();

        assert!(rules_dir.exists());
    }

    // ==================== Version Management Tests ====================

    fn create_test_ruleset_with_version(name: &str, version: &str) -> RuleSet {
        let mut ruleset = RuleSet::new(name, "start");
        ruleset.config.version = version.to_string();
        ruleset.add_step(Step::terminal(
            "start",
            "Start",
            TerminalResult::new("OK").with_message(format!("Version {}", version)),
        ));
        ruleset
    }

    #[test]
    fn test_version_backup_on_update() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);

        // Create initial version
        let v1 = create_test_ruleset_with_version("versioned-rule", "1.0.0");
        store.put(v1).unwrap();

        // Update to version 2
        let v2 = create_test_ruleset_with_version("versioned-rule", "2.0.0");
        store.put(v2).unwrap();

        // Check that version file was created
        let version_file = rules_dir.join("versioned-rule.v1.json");
        assert!(version_file.exists(), "Version backup file should exist");

        // Check current version is 2.0.0
        let current = store.get("versioned-rule").unwrap();
        assert_eq!(current.config.version, "2.0.0");
    }

    #[test]
    fn test_list_versions() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);

        // Create and update multiple times
        for i in 1..=4 {
            let ruleset = create_test_ruleset_with_version("multi-version", &format!("{}.0.0", i));
            store.put(ruleset).unwrap();
        }

        // List versions
        let versions = store.list_versions("multi-version").unwrap();

        assert_eq!(versions.current_version, "4.0.0");
        assert_eq!(versions.versions.len(), 3); // 3 historical versions (1, 2, 3)

        // Check versions are in descending order
        assert_eq!(versions.versions[0].seq, 3);
        assert_eq!(versions.versions[1].seq, 2);
        assert_eq!(versions.versions[2].seq, 1);
    }

    #[test]
    fn test_rollback() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);

        // Create versions
        for i in 1..=3 {
            let ruleset = create_test_ruleset_with_version("rollback-test", &format!("{}.0.0", i));
            store.put(ruleset).unwrap();
        }

        // Current is 3.0.0
        assert_eq!(store.get("rollback-test").unwrap().config.version, "3.0.0");

        // Rollback to version 1 (seq 1)
        let result = store.rollback_to_version("rollback-test", 1).unwrap();
        assert!(result.is_some());

        let (from, to) = result.unwrap();
        assert_eq!(from, "3.0.0");
        assert_eq!(to, "1.0.0");

        // Verify current is now 1.0.0
        assert_eq!(store.get("rollback-test").unwrap().config.version, "1.0.0");
    }

    #[test]
    fn test_rollback_publishes_sync_event() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        store.set_sync_tx(tx);

        for i in 1..=3 {
            let ruleset = create_test_ruleset_with_version("rollback-sync", &format!("{}.0.0", i));
            store.put(ruleset).unwrap();
        }

        while rx.try_recv().is_ok() {}

        let result = store.rollback_to_version("rollback-sync", 1).unwrap();
        assert!(result.is_some());

        match rx.try_recv().unwrap() {
            SyncEvent::RulePut {
                tenant_id,
                name,
                version,
                ..
            } => {
                assert_eq!(tenant_id, "default");
                assert_eq!(name, "rollback-sync");
                assert_eq!(version, "1.0.0");
            }
            other => panic!("unexpected sync event after rollback: {:?}", other),
        }
    }

    #[test]
    fn test_apply_sync_delete_tenant_removes_rules() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);
        store.enable_multi_tenancy("default".to_string());

        let mut alpha = create_test_ruleset_with_version("fraud", "1.0.0");
        alpha.config.tenant_id = Some("tenant-a".to_string());
        store.put(alpha).unwrap();

        let mut beta = create_test_ruleset_with_version("risk", "1.0.0");
        beta.config.tenant_id = Some("tenant-a".to_string());
        store.put(beta).unwrap();

        let mut other = create_test_ruleset_with_version("shared", "1.0.0");
        other.config.tenant_id = Some("tenant-b".to_string());
        store.put(other).unwrap();

        let removed = store.apply_sync_delete_tenant("tenant-a").unwrap();
        assert_eq!(removed, 2);
        assert!(store.list_for_tenant("tenant-a").is_empty());
        assert_eq!(store.list_for_tenant("tenant-b").len(), 1);
    }

    #[test]
    fn test_version_cleanup() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        // Only keep 3 versions
        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 3);

        // Create 6 versions
        for i in 1..=6 {
            let ruleset = create_test_ruleset_with_version("cleanup-test", &format!("{}.0.0", i));
            store.put(ruleset).unwrap();
        }

        // Should only have 3 historical versions (4, 5, 6 are kept, current is 6)
        let versions = store.list_versions("cleanup-test").unwrap();
        assert_eq!(versions.versions.len(), 3);

        // Oldest kept should be v3
        let seqs: Vec<u32> = versions.versions.iter().map(|v| v.seq).collect();
        assert!(seqs.contains(&5));
        assert!(seqs.contains(&4));
        assert!(seqs.contains(&3));
        assert!(!seqs.contains(&1)); // v1 should be deleted
        assert!(!seqs.contains(&2)); // v2 should be deleted
    }

    #[test]
    fn test_delete_removes_all_versions() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);

        // Create versions
        for i in 1..=3 {
            let ruleset =
                create_test_ruleset_with_version("delete-versions", &format!("{}.0.0", i));
            store.put(ruleset).unwrap();
        }

        // Verify version files exist
        assert!(rules_dir.join("delete-versions.v1.json").exists());
        assert!(rules_dir.join("delete-versions.v2.json").exists());

        // Delete the rule
        store.delete("delete-versions").unwrap();

        // All files should be gone
        assert!(!rules_dir.join("delete-versions.json").exists());
        assert!(!rules_dir.join("delete-versions.v1.json").exists());
        assert!(!rules_dir.join("delete-versions.v2.json").exists());
    }

    #[test]
    fn test_version_files_not_loaded_as_rules() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);

        // Create versions
        for i in 1..=3 {
            let ruleset = create_test_ruleset_with_version("load-test", &format!("{}.0.0", i));
            store.put(ruleset).unwrap();
        }

        // Create new store and load
        let mut store2 = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);
        let loaded = store2.load_from_dir().unwrap();

        // Should only load 1 rule (not the version files)
        assert_eq!(loaded, 1);
        assert!(store2.exists("load-test"));
        assert!(!store2.exists("load-test.v1")); // Version files should not be loaded as rules
    }

    // ==================== Hot Reload Tests ====================

    #[test]
    fn test_reload_file() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence(rules_dir.clone());

        // Create initial rule
        let ruleset = create_test_ruleset_with_version("reload-test", "1.0.0");
        store.put(ruleset).unwrap();
        assert_eq!(store.get("reload-test").unwrap().config.version, "1.0.0");

        // Manually write a new version to disk
        let mut updated = create_test_ruleset_with_version("reload-test", "2.0.0");
        updated.config.tenant_id = Some("default".to_string());
        let content = serde_json::to_string_pretty(&updated).unwrap();
        fs::write(rules_dir.join("reload-test.json"), content).unwrap();

        // Hot reload
        store
            .reload_file(&rules_dir.join("reload-test.json"))
            .unwrap();
        assert_eq!(store.get("reload-test").unwrap().config.version, "2.0.0");
    }

    #[test]
    fn test_remove_by_path() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence(rules_dir.clone());

        let ruleset = create_test_ruleset("remove-test");
        store.put(ruleset).unwrap();
        assert!(store.exists("remove-test"));

        store
            .remove_by_path(&rules_dir.join("remove-test.json"))
            .unwrap();
        assert!(!store.exists("remove-test"));
    }

    #[test]
    fn test_reload_skips_version_and_temp_files() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().to_path_buf();

        let mut store = RuleStore::new_with_persistence(rules_dir.clone());

        // Version file should be skipped
        assert!(store.reload_file(&rules_dir.join("rule.v1.json")).is_ok());
        assert_eq!(store.len(), 0);

        // Temp file should be skipped
        assert!(store.reload_file(&rules_dir.join(".rule.tmp")).is_ok());
        assert_eq!(store.len(), 0);
    }

    fn broken_sources(store: &RuleStore) -> Vec<String> {
        let open = store.reload_errors().list();
        open.into_iter().map(|e| e.source).collect()
    }

    #[test]
    fn test_reload_errors_follow_each_file() {
        let temp_dir = TempDir::new().unwrap();
        let dir = temp_dir.path().to_path_buf();
        let rule = |name: &str| create_test_ruleset(name).to_json().unwrap();
        fs::write(dir.join("a.json"), "{ not json").unwrap();
        fs::write(dir.join("b.yaml"), "config: 1").unwrap();
        fs::write(dir.join("good.json"), rule("good")).unwrap();

        // A scan succeeds as a whole, but remembers what it skipped.
        let mut store = RuleStore::new_with_persistence(dir.clone());
        assert_eq!(store.load_from_dir().unwrap(), 1);
        assert_eq!(broken_sources(&store), ["a.json", "b.yaml"]);
        let server_path = dir.to_string_lossy().to_string();
        for error in store.reload_errors().list() {
            assert!(!error.to_json().to_string().contains(&server_path));
        }

        // Another file that loads, or a new scan, does not hide them.
        store.reload_file(&dir.join("good.json")).unwrap();
        store.sync_from_dir().unwrap();
        assert_eq!(broken_sources(&store), ["a.json", "b.yaml"]);

        // Fixed, by its own reload.
        fs::write(dir.join("a.json"), rule("a")).unwrap();
        store.reload_file(&dir.join("a.json")).unwrap();
        assert_eq!(broken_sources(&store), ["b.yaml"]);

        // Deleted, seen by the watcher.
        fs::remove_file(dir.join("b.yaml")).unwrap();
        store.remove_by_path(&dir.join("b.yaml")).unwrap();
        assert!(broken_sources(&store).is_empty());

        // Broken by a reload, then deleted before a scan.
        fs::write(dir.join("a.json"), "{").unwrap();
        assert!(store.reload_file(&dir.join("a.json")).is_err());
        assert_eq!(broken_sources(&store), ["a.json"]);
        fs::remove_file(dir.join("a.json")).unwrap();
        store.load_from_dir().unwrap();
        assert!(broken_sources(&store).is_empty());
    }

    #[test]
    fn test_reload_error_ends_when_the_api_replaces_the_file() {
        let temp_dir = TempDir::new().unwrap();
        let mut store = RuleStore::new_with_persistence(temp_dir.path().to_path_buf());
        for name in ["put", "deleted"] {
            store.put(create_test_ruleset(name)).unwrap();
            fs::write(temp_dir.path().join(format!("{name}.json")), "{").unwrap();
        }
        store.load_from_dir().unwrap();
        assert_eq!(broken_sources(&store), ["deleted.json", "put.json"]);

        store.put(create_test_ruleset("put")).unwrap();
        assert_eq!(broken_sources(&store), ["deleted.json"]);
        assert!(store.delete("deleted").unwrap());
        assert!(broken_sources(&store).is_empty());
    }

    #[test]
    fn test_reload_errors_and_data_files_with_tenants() {
        let temp_dir = TempDir::new().unwrap();
        let dir = temp_dir.path().join("tenants");
        for tenant in ["acme", "data"] {
            fs::create_dir_all(dir.join(tenant)).unwrap();
            fs::write(dir.join(tenant).join("fees.json"), "{").unwrap();
        }
        let mut store = RuleStore::new_with_persistence(dir.clone());
        store.enable_multi_tenancy("default".to_string());
        store.load_from_dir().unwrap();
        assert_eq!(broken_sources(&store), ["acme/fees.json", "data/fees.json"]);

        assert!(store.is_data_file(&dir.join("acme/data/limits.json")));
        assert!(!store.is_data_file(&dir.join("acme/fees.json")));
        // Rules of a tenant that is called "data"
        assert!(!store.is_data_file(&dir.join("data/fees.json")));
    }

    // ==================== Rule Text (.ordo) Tests ====================

    fn rule_text(name: &str, code: &str) -> String {
        format!(
            "ruleset \"{name}\" {{\n  start = end\n}}\n\nresult end {{\n  code = \"{code}\"\n}}\n"
        )
    }

    /// The code a rule returns, `None` if it is not loaded.
    fn code(store: &RuleStore, name: &str) -> Option<String> {
        let input = serde_json::from_str("{}").unwrap();
        let run = store.executor().execute(&*store.get(name)?, input);
        Some(run.unwrap().code)
    }

    fn compiled(name: &str) -> Vec<u8> {
        use ordo_core::prelude::RuleSetCompiler;
        let compiled = RuleSetCompiler::compile(&create_test_ruleset(name));
        compiled.unwrap().serialize()
    }

    #[test]
    fn rule_text_is_loaded_reloaded_and_removed() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("fees.ordo");
        fs::write(&path, rule_text("fees", "A")).unwrap();
        fs::write(
            dir.path().join("other.json"),
            create_test_ruleset("other").to_json().unwrap(),
        )
        .unwrap();
        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        assert_eq!(store.load_from_dir().unwrap(), 2);
        assert_eq!(code(&store, "fees").as_deref(), Some("A"));

        fs::write(&path, rule_text("fees", "B")).unwrap();
        store.reload_file(&path).unwrap();
        assert_eq!(code(&store, "fees").as_deref(), Some("B"));

        // A broken edit keeps the running rule and names the line.
        fs::write(
            &path,
            rule_text("fees", "C").replace("start = end", "start = edn"),
        )
        .unwrap();
        let error = store.reload_file(&path).unwrap_err().to_string();
        assert_eq!(
            error,
            "line 2, column 11: there is no step called `edn`: did you mean `end`?"
        );
        assert_eq!(broken_sources(&store), ["fees.ordo"]);
        assert_eq!(code(&store, "fees").as_deref(), Some("B"));

        fs::remove_file(&path).unwrap();
        store.sync_from_dir().unwrap();
        assert!(store.get("fees").is_none() && broken_sources(&store).is_empty());
    }

    #[test]
    fn rule_text_next_to_another_file_is_reported_not_used() {
        let dir = TempDir::new().unwrap();
        let (json, text) = (dir.path().join("fees.json"), dir.path().join("fees.ordo"));
        fs::write(&json, create_test_ruleset("fees").to_json().unwrap()).unwrap();
        fs::write(&text, rule_text("fees", "TEXT")).unwrap();
        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        let in_json = code(
            &{
                store.load_from_dir().unwrap();
                store
            },
            "fees",
        );
        assert_ne!(in_json.as_deref(), Some("TEXT"));

        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        assert_eq!(store.load_from_dir().unwrap(), 1);
        assert_eq!(broken_sources(&store), ["fees.ordo"]);
        // An edit to it does not take over either: a restart would undo that.
        let error = store.reload_file(&text).unwrap_err().to_string();
        assert!(
            error.contains("the same rule is in fees.json, which is used"),
            "{error}"
        );
        assert_eq!(code(&store, "fees"), in_json);

        // Not even when the file that counts is broken.
        fs::write(&json, "{").unwrap();
        let mut restarted = RuleStore::new_with_persistence(dir.path().to_path_buf());
        assert_eq!(restarted.load_from_dir().unwrap(), 0);
        assert_eq!(broken_sources(&restarted), ["fees.json", "fees.ordo"]);

        // With the JSON gone, the text is the rule.
        fs::remove_file(&json).unwrap();
        store.remove_by_path(&json).unwrap();
        assert_eq!(code(&store, "fees").as_deref(), Some("TEXT"));
        assert!(broken_sources(&store).is_empty());
    }

    #[test]
    fn renaming_json_to_text_never_stops_the_rule() {
        for json_first in [true, false] {
            let dir = TempDir::new().unwrap();
            let (json, text) = (dir.path().join("fees.json"), dir.path().join("fees.ordo"));
            fs::write(&json, create_test_ruleset("fees").to_json().unwrap()).unwrap();
            let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
            store.load_from_dir().unwrap();

            // The watcher sees both changes at once and in no order.
            fs::write(&text, rule_text("fees", "TEXT")).unwrap();
            fs::remove_file(&json).unwrap();
            if json_first {
                store.remove_by_path(&json).unwrap();
            }
            store.reload_file(&text).unwrap();
            if !json_first {
                store.remove_by_path(&json).unwrap();
            }
            assert_eq!(code(&store, "fees").as_deref(), Some("TEXT"));
        }
    }

    #[test]
    fn an_api_write_keeps_the_text_as_a_version_and_says_it_is_unused() {
        let dir = TempDir::new().unwrap();
        let text = dir.path().join("fees.ordo");
        fs::write(&text, rule_text("fees", "TEXT")).unwrap();
        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        store.load_from_dir().unwrap();

        store.put(create_test_ruleset("fees")).unwrap();
        assert!(dir.path().join("fees.json").is_file() && text.is_file());
        assert_eq!(broken_sources(&store), ["fees.ordo"]);
        let old = store.get_version("fees", 1).unwrap().unwrap();
        assert_eq!(old.steps.len(), 1);
        assert!(dir.path().join("fees.v1.ordo").is_file());

        store.rollback_to_version("fees", 1).unwrap().unwrap();
        assert_eq!(code(&store, "fees").as_deref(), Some("TEXT"));

        // A deleted rule does not come back from its text.
        assert!(store.delete("fees").unwrap());
        assert!(!text.exists());
        let mut restarted = RuleStore::new_with_persistence(dir.path().to_path_buf());
        assert_eq!(restarted.load_from_dir().unwrap(), 0);
    }

    #[test]
    fn compiled_files_in_the_rules_directory_are_left_alone() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("fees.ordo");
        fs::write(&path, compiled("fees")).unwrap();
        fs::write(dir.path().join("only.ordo"), compiled("only")).unwrap();
        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        assert_eq!(store.load_from_dir().unwrap(), 0);
        store.put(create_test_ruleset("fees")).unwrap();
        store.reload_file(&path).unwrap();
        store.sync_from_dir().unwrap();
        assert!(store.get("fees").is_some() && broken_sources(&store).is_empty());

        assert!(store.delete("fees").unwrap());
        assert_eq!(fs::read(&path).unwrap(), compiled("fees"));
    }

    /// An unsigned text file gets exactly what an unsigned JSON file gets.
    #[test]
    fn rule_text_is_an_unsigned_file_for_the_signature_check() {
        use ordo_core::signature::ed25519::decode_public_key;
        use ordo_core::signature::{RuleSigner, SIGNATURE_FIELD};
        let (public_key, private_key) = RuleSigner::generate_keypair();
        let signer = RuleSigner::from_private_key_base64(&private_key).unwrap();

        let dir = TempDir::new().unwrap();
        let json = serde_json::to_value(create_test_ruleset("json")).unwrap();
        fs::write(dir.path().join("json.json"), json.to_string()).unwrap();
        fs::write(dir.path().join("text.ordo"), rule_text("text", "TEXT")).unwrap();
        let mut signed = serde_json::to_value(create_test_ruleset("signed")).unwrap();
        let signature = signer.sign_json_value(&signed, None).unwrap();
        signed[SIGNATURE_FIELD] = serde_json::to_value(&signature).unwrap();
        fs::write(dir.path().join("signed.json"), signed.to_string()).unwrap();
        // The signature of a rule does not rub off on its text, in whatever way
        // it is pasted in.
        let pasted = format!(
            "# {}\n{}",
            signed[SIGNATURE_FIELD],
            rule_text("pasted", "P").replace(
                "  start = end\n",
                &format!(
                    "  start = end\n  metadata {{ {SIGNATURE_FIELD} = {:?} }}\n",
                    signature.signature
                )
            )
        );
        fs::write(dir.path().join("pasted.ordo"), pasted).unwrap();

        // (--signature-require, --signature-allow-unsigned-local) → unsigned files load
        for (require, allow_unsigned, loads) in [
            (true, false, false),
            (false, false, true),
            (false, true, true),
        ] {
            let verifier =
                RuleVerifier::new(vec![decode_public_key(&public_key).unwrap()], require);
            let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
            store.set_signature_verifier(verifier, allow_unsigned);
            store.load_from_dir().unwrap();
            assert!(store.get("signed").is_some());
            for name in ["json", "text", "pasted"] {
                assert_eq!(
                    store.get(name).is_some(),
                    loads,
                    "{name} {require} {allow_unsigned}"
                );
            }
            if loads {
                continue;
            }
            assert_eq!(
                broken_sources(&store),
                ["json.json", "pasted.ordo", "text.ordo"]
            );
            let errors = store.reload_errors().list();
            assert!(errors
                .iter()
                .all(|e| e.message.contains("Missing signature")));
            // Hot reload does not let it in either.
            assert!(store.reload_file(&dir.path().join("text.ordo")).is_err());
            assert!(store.get("text").is_none());
        }
    }

    // ==================== Multi-Tenancy Tests ====================

    #[test]
    fn test_multi_tenant_isolation() {
        let mut store = RuleStore::new();
        store.enable_multi_tenancy("default".to_string());

        // Create rules for different tenants
        let mut rule_a = create_test_ruleset("payment-check");
        rule_a.config.tenant_id = Some("tenant-a".to_string());
        store.put_for_tenant("tenant-a", rule_a).unwrap();

        let mut rule_b = create_test_ruleset("payment-check");
        rule_b.config.tenant_id = Some("tenant-b".to_string());
        store.put_for_tenant("tenant-b", rule_b).unwrap();

        // Each tenant should only see their own rules
        let tenant_a_rules = store.list_for_tenant("tenant-a");
        assert_eq!(tenant_a_rules.len(), 1);
        assert_eq!(tenant_a_rules[0].name, "payment-check");

        let tenant_b_rules = store.list_for_tenant("tenant-b");
        assert_eq!(tenant_b_rules.len(), 1);
        assert_eq!(tenant_b_rules[0].name, "payment-check");

        // Tenant A should not see tenant B's rules
        assert!(store.get_for_tenant("tenant-a", "payment-check").is_some());
        assert!(store.get_for_tenant("tenant-b", "payment-check").is_some());
    }

    #[test]
    fn test_multi_tenant_data_survives_restart() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().join("tenants");

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);
        store.enable_multi_tenancy("default".to_string());
        store
            .put_data_for_tenant(
                "tenant-a",
                "limits",
                serde_json::from_str(r#"{"max": 5}"#).unwrap(),
            )
            .unwrap();
        assert!(rules_dir.join("tenant-a/data/limits.json").exists());

        let mut store2 = RuleStore::new_with_persistence_and_versions(rules_dir, 10);
        store2.enable_multi_tenancy("default".to_string());
        assert_eq!(store2.load_data_from_dir().unwrap(), 1);
        assert_eq!(
            store2
                .get_all_data_for_tenant("tenant-a")
                .get_path("limits.max"),
            Some(&Value::int(5))
        );
        assert!(store2.get_all_data_for_tenant("tenant-b").is_null());
    }

    #[test]
    fn test_multi_tenant_persistence() {
        let temp_dir = TempDir::new().unwrap();
        let rules_dir = temp_dir.path().join("tenants");

        let mut store = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);
        store.enable_multi_tenancy("default".to_string());

        // Create rules for different tenants
        let mut rule_a = create_test_ruleset("rule-a");
        rule_a.config.tenant_id = Some("tenant-a".to_string());
        store.put_for_tenant("tenant-a", rule_a).unwrap();

        let mut rule_b = create_test_ruleset("rule-b");
        rule_b.config.tenant_id = Some("tenant-b".to_string());
        store.put_for_tenant("tenant-b", rule_b).unwrap();

        // Verify files are in tenant-specific directories
        assert!(rules_dir.join("tenant-a").join("rule-a.json").exists());
        assert!(rules_dir.join("tenant-b").join("rule-b.json").exists());

        // Create new store and load
        let mut store2 = RuleStore::new_with_persistence_and_versions(rules_dir.clone(), 10);
        store2.enable_multi_tenancy("default".to_string());
        let loaded = store2.load_from_dir().unwrap();
        assert_eq!(loaded, 2);

        // Verify tenant isolation after reload
        assert_eq!(store2.list_for_tenant("tenant-a").len(), 1);
        assert_eq!(store2.list_for_tenant("tenant-b").len(), 1);
    }

    #[test]
    fn test_max_total_rules_limit() {
        let mut store = RuleStore::new();
        store.set_resource_limits(None, Some(2));

        store.put(create_test_ruleset("rule-1")).unwrap();
        store.put(create_test_ruleset("rule-2")).unwrap();

        // Third new rule must be rejected
        let err = store.put(create_test_ruleset("rule-3")).unwrap_err();
        assert!(err[0].contains("Resource limit exceeded"));
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn test_max_total_rules_update_allowed() {
        let mut store = RuleStore::new();
        store.set_resource_limits(None, Some(1));

        store.put(create_test_ruleset("rule-1")).unwrap();

        // Updating the same rule must succeed even at the limit
        store.put(create_test_ruleset("rule-1")).unwrap();
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn test_max_rules_per_tenant_limit() {
        let mut store = RuleStore::new();
        store.enable_multi_tenancy("default".to_string());
        store.set_resource_limits(Some(2), None);

        store
            .put_for_tenant("tenant-a", create_test_ruleset("rule-1"))
            .unwrap();
        store
            .put_for_tenant("tenant-a", create_test_ruleset("rule-2"))
            .unwrap();

        // tenant-a is now at the limit
        let err = store
            .put_for_tenant("tenant-a", create_test_ruleset("rule-3"))
            .unwrap_err();
        assert!(err[0].contains("Resource limit exceeded"));

        // tenant-b is independent — must still be allowed
        store
            .put_for_tenant("tenant-b", create_test_ruleset("rule-1"))
            .unwrap();
    }

    #[test]
    fn test_resource_limits_none_is_unlimited() {
        let mut store = RuleStore::new();
        store.set_resource_limits(None, None);

        // Should be able to add many rules without hitting a limit
        for i in 0..50 {
            store
                .put(create_test_ruleset(&format!("rule-{}", i)))
                .unwrap();
        }
        assert_eq!(store.len(), 50);
    }

    fn synced(value: serde_json::Value) -> RuleSet {
        parse_synced_ruleset(&value.to_string()).unwrap()
    }

    fn ruleset_with_sub_rule() -> serde_json::Value {
        serde_json::json!({
            "config": { "name": "refund", "version": "1.0.0", "entry_step": "check" },
            "steps": {
                "check": { "id": "check", "name": "Check", "type": "decision",
                    "branches": [{ "condition": "amount > 100 && vip == true", "next_step": "limits" }],
                    "default_next": "done" },
                "limits": { "id": "limits", "name": "Limits", "type": "sub_rule",
                    "ref_name": "limits", "next_step": "done" },
                "done": { "id": "done", "name": "Done", "type": "terminal",
                    "result": { "code": "OK" } }
            },
            "sub_rules": {
                "limits": { "entry_step": "end", "steps": {
                    "end": { "id": "end", "name": "End", "type": "terminal",
                        "result": { "code": "IN" } } } },
                "unused": { "entry_step": "end", "steps": {
                    "end": { "id": "end", "name": "End", "type": "terminal",
                        "result": { "code": "OUT" } } } }
            }
        })
    }

    #[test]
    fn the_same_content_written_differently_is_the_same() {
        let plain = synced(ruleset_with_sub_rule());

        // Fields and steps in another order, defaults spelled out, expressions with
        // other spacing, and somebody else's tenant.
        let spelled_out = parse_synced_ruleset(
            r#"{
              "sub_rules": {
                "unused": { "steps": { "end": { "type": "terminal", "name": "End", "id": "end",
                  "result": { "message": "", "code": "OUT", "output": [], "data": null } } },
                  "entry_step": "end" },
                "limits": { "steps": { "end": { "type": "terminal", "name": "End", "id": "end",
                  "result": { "code": "IN" } } }, "entry_step": "end" }
              },
              "steps": {
                "done": { "result": { "code": "OK", "data": null }, "type": "terminal",
                  "name": "Done", "id": "done" },
                "limits": { "next_step": "done", "ref_name": "limits", "type": "sub_rule",
                  "bindings": [], "outputs": [], "name": "Limits", "id": "limits" },
                "check": { "default_next": "done", "type": "decision", "name": "Check", "id": "check",
                  "branches": [{ "next_step": "limits", "actions": [],
                    "condition": "(amount>100)  &&  (vip==true)" }] }
              },
              "config": { "entry_step": "check", "version": "1.0.0", "name": "refund",
                "tenant_id": "other", "description": "", "field_missing": "lenient",
                "max_depth": 100, "timeout_ms": 5000, "enable_trace": false, "metadata": {},
                "input_schema": [] }
            }"#,
        )
        .unwrap();
        assert!(same_content(&plain, &spelled_out));

        // As it comes back from disk.
        let stored = synced(serde_json::to_value(&plain).unwrap());
        assert!(same_content(&plain, &stored));
    }

    #[test]
    fn every_real_difference_counts() {
        let plain = synced(ruleset_with_sub_rule());
        for (path, value) in [
            ("/config/version", serde_json::json!("1.0.1")),
            ("/config/entry_step", serde_json::json!("done")),
            ("/steps/check/name", serde_json::json!("Check amount")),
            (
                "/steps/check/branches/0/condition",
                serde_json::json!("amount > 101 && vip == true"),
            ),
            (
                "/steps/check/branches/0/condition",
                serde_json::json!("amount >= 100 && vip == true"),
            ),
            ("/steps/check/default_next", serde_json::json!("limits")),
            ("/steps/limits/ref_name", serde_json::json!("unused")),
            ("/steps/done/result/code", serde_json::json!("NO")),
            (
                "/sub_rules/limits/steps/end/result/code",
                serde_json::json!("OUT"),
            ),
        ] {
            let mut changed = ruleset_with_sub_rule();
            *changed.pointer_mut(path).unwrap() = value;
            assert!(!same_content(&plain, &synced(changed)), "{path}");
        }
        for (path, key, value) in [
            ("/config", "timeout_ms", serde_json::json!(1)),
            ("/config", "field_missing", serde_json::json!("strict")),
            ("/config", "metadata", serde_json::json!({ "owner": "ops" })),
            ("/config", "description", serde_json::json!("Refunds")),
            (
                "/steps/done/result",
                "output",
                serde_json::json!([["limit", "100"]]),
            ),
            (
                "/steps/check/branches/0",
                "actions",
                serde_json::json!([{ "action": "log", "message": "hi" }]),
            ),
        ] {
            let mut changed = ruleset_with_sub_rule();
            changed.pointer_mut(path).unwrap()[key] = value;
            assert!(!same_content(&plain, &synced(changed)), "{path}/{key}");
        }
    }

    #[test]
    fn a_failed_write_is_not_carried_out_on_restart() {
        let dir = TempDir::new().unwrap();
        let wal = Arc::new(WalManager::open(dir.path().join("wal"), 1 << 20, 3).unwrap());
        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        store.set_wal(wal.clone());
        // Something in the way of the rule file.
        fs::create_dir(dir.path().join("blocked.json")).unwrap();

        assert!(store.put(create_test_ruleset("blocked")).is_err());
        assert!(store
            .apply_sync_put("default", create_test_ruleset("blocked"))
            .is_err());

        assert!(crate::wal::scan_pending(&wal).unwrap().puts.is_empty());
    }

    #[test]
    fn a_ruleset_whose_file_stays_is_not_deleted() {
        let dir = TempDir::new().unwrap();
        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        store.put(create_test_ruleset("stuck")).unwrap();
        // `remove_file` fails on a directory.
        let path = dir.path().join("stuck.json");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();

        assert!(store.delete("stuck").is_err());
        assert!(store.apply_sync_delete("default", "stuck").is_err());
        assert!(store.get("stuck").is_some());
    }

    #[test]
    fn a_synced_ruleset_replaces_a_broken_or_missing_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("fees.json");
        let mut store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        let fees = || create_test_ruleset("fees");
        store.apply_sync_put("default", fees()).unwrap();

        // The rule still runs, but a restart would lose it.
        fs::write(&path, "{").unwrap();
        store.load_from_dir().unwrap();
        assert_eq!(broken_sources(&store), ["fees.json"]);
        store.apply_sync_put("default", fees()).unwrap();
        assert!(broken_sources(&store).is_empty());

        fs::remove_file(&path).unwrap();
        store.apply_sync_put("default", fees()).unwrap();
        let mut restarted = RuleStore::new_with_persistence(dir.path().to_path_buf());
        assert_eq!(restarted.load_from_dir().unwrap(), 1);

        let unchanged = store.apply_sync_put("default", fees()).unwrap();
        assert_eq!(unchanged, SyncPut::Unchanged);
    }
}
