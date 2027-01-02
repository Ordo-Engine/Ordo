//! File-system watcher for live rule reload.
//!
//! Uses the `notify` crate to monitor `--rules-dir` for changes.
//! Debounces events (200 ms) and filters to `.json` / `.yaml` / `.yml` / `.ordo`
//! files.
//!
//! Files the engine wrote itself are recognised by their content in
//! `RecentWrites` and not loaded again (self-write suppression).
//! If the watcher fails to start, falls back to a 30-second full-scan polling loop.

use crate::metrics;
use crate::store::RuleStore;
use crate::tenant::TenantManager;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{watch, RwLock};
use tracing::{debug, error, info, warn};

/// Polling interval when the native watcher is unavailable.
const POLL_INTERVAL: Duration = Duration::from_secs(30);

/// Debounce window for coalescing rapid file-system events.
const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);

/// What **this** process last wrote to each rule file, so the watcher doesn't
/// trigger a redundant reload.
///
/// Goes by content, not by time: somebody else's edit counts no matter how soon
/// after our own write it comes.
///
/// Uses `std::sync::Mutex` (not tokio) so it can be called from both
/// sync (`RuleStore::persist_ruleset`) and async contexts.
#[derive(Debug, Default)]
pub struct RecentWrites {
    /// Hash of the content we left in the file, `None` when we deleted it.
    entries: Mutex<HashMap<PathBuf, Option<u64>>>,
}

impl RecentWrites {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that we just wrote `content` to `path`.
    pub fn record_write(&self, path: PathBuf, content: &[u8]) {
        self.record(path, Some(content_hash(content)));
    }

    /// Record that we just deleted `path`.
    pub fn record_delete(&self, path: PathBuf) {
        self.record(path, None);
    }

    fn record(&self, path: PathBuf, state: Option<u64>) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.insert(path, state);
    }

    /// Whether `path` is as we left it. If not, somebody else changed it, and what
    /// we wrote before no longer counts.
    fn is_own_state(&self, path: &Path) -> bool {
        let on_disk = std::fs::read(path).ok().map(|c| content_hash(&c));
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let own = entries.get(path) == Some(&on_disk);
        if !own {
            entries.remove(path);
        }
        own
    }
}

fn content_hash(content: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    hasher.finish()
}

/// Determines whether a path is a rule file we should react to.
fn is_rule_file(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    matches!(ext, "json" | "yaml" | "yml" | "ordo")
}

/// Returns true if the path looks like the tenant config file.
fn is_tenant_config(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n == "tenants.json")
        .unwrap_or(false)
}

/// Start the file watcher as a background task.
///
/// Returns a `JoinHandle` that runs until `shutdown_rx` fires.
/// The caller should `abort()` the handle during shutdown.
pub async fn start_file_watcher(
    rules_dir: PathBuf,
    store: Arc<RwLock<RuleStore>>,
    tenant_manager: Arc<TenantManager>,
    recent_writes: Arc<RecentWrites>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match try_native_watcher(
            &rules_dir,
            store.clone(),
            tenant_manager.clone(),
            recent_writes.clone(),
            shutdown_rx.clone(),
        )
        .await
        {
            Ok(()) => {
                info!("File watcher stopped normally");
            }
            Err(e) => {
                warn!(
                    "Native file watcher failed ({}), falling back to {}s polling",
                    e,
                    POLL_INTERVAL.as_secs()
                );
                poll_fallback(&rules_dir, store, tenant_manager, &mut shutdown_rx).await;
            }
        }
    })
}

/// Try to set up a native OS file watcher via `notify`.
async fn try_native_watcher(
    rules_dir: &Path,
    store: Arc<RwLock<RuleStore>>,
    tenant_manager: Arc<TenantManager>,
    recent_writes: Arc<RecentWrites>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), notify::Error> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Event, notify::Error>>(256);

    let mut watcher = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            let _ = tx.blocking_send(res);
        },
        Config::default(),
    )?;

    watcher.watch(rules_dir, RecursiveMode::Recursive)?;
    info!("File watcher started on {:?}", rules_dir);

    // Debounce: collect changed paths over a window, then process batch.
    let mut pending: HashSet<PathBuf> = HashSet::new();
    let mut debounce_deadline: Option<Instant> = None;

    loop {
        let timeout = debounce_deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3600));

        tokio::select! {
            _ = shutdown_rx.changed() => {
                info!("File watcher: shutdown signal received");
                break;
            }
            event = tokio::time::timeout(timeout, rx.recv()) => {
                match event {
                    Ok(Some(Ok(ev))) => {
                        for path in ev.paths {
                            if !is_rule_file(&path) && !is_tenant_config(&path) {
                                continue;
                            }
                            match ev.kind {
                                EventKind::Create(_)
                                | EventKind::Modify(_)
                                | EventKind::Remove(_) => {
                                    pending.insert(path);
                                    debounce_deadline = Some(Instant::now() + DEBOUNCE_WINDOW);
                                }
                                _ => {}
                            }
                        }
                    }
                    Ok(Some(Err(e))) => {
                        warn!("File watcher error: {}", e);
                    }
                    Ok(None) => {
                        warn!("File watcher channel closed");
                        break;
                    }
                    Err(_) => {
                        // Timeout — debounce window elapsed, process pending
                        if !pending.is_empty() {
                            process_changes(
                                std::mem::take(&mut pending),
                                &store,
                                &tenant_manager,
                                &recent_writes,
                            )
                            .await;
                            debounce_deadline = None;
                        }
                    }
                }
            }
        }
    }

    // Process any remaining events
    if !pending.is_empty() {
        process_changes(pending, &store, &tenant_manager, &recent_writes).await;
    }

    Ok(())
}

/// Process a batch of file-change paths.
async fn process_changes(
    paths: HashSet<PathBuf>,
    store: &Arc<RwLock<RuleStore>>,
    tenant_manager: &Arc<TenantManager>,
    recent_writes: &Arc<RecentWrites>,
) {
    for path in paths {
        if is_tenant_config(&path) {
            if let Err(e) = tenant_manager.reload().await {
                error!("Failed to reload tenant config from {:?}: {}", path, e);
                metrics::record_hot_reload("tenant_config", false);
            } else {
                metrics::record_hot_reload("tenant_config", true);
            }
            continue;
        }

        // Look at the file only under the lock: the engine writes it under the lock too.
        let mut store_guard = store.write().await;
        if store_guard.is_data_file(&path) {
            debug!("Skipping external data file {:?}", path);
            continue;
        }
        if recent_writes.is_own_state(&path) {
            debug!("Skipping self-written file {:?}", path);
            continue;
        }

        if path.exists() {
            match store_guard.reload_file(&path) {
                Ok(()) => metrics::record_hot_reload("rule", true),
                Err(e) => {
                    error!("Failed to reload rule from {:?}: {}", path, e);
                    metrics::record_hot_reload("rule", false);
                }
            }
        } else {
            match store_guard.remove_by_path(&path) {
                Ok(()) => metrics::record_hot_reload("rule_delete", true),
                Err(e) => {
                    error!("Failed to remove rule for deleted file {:?}: {}", path, e);
                    metrics::record_hot_reload("rule_delete", false);
                }
            }
        }
    }
}

/// Fallback: periodically reload all rules from disk.
async fn poll_fallback(
    rules_dir: &Path,
    store: Arc<RwLock<RuleStore>>,
    tenant_manager: Arc<TenantManager>,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    info!(
        "Polling {:?} every {}s for rule changes",
        rules_dir,
        POLL_INTERVAL.as_secs()
    );

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                info!("Poll fallback: shutdown signal received");
                break;
            }
            _ = tokio::time::sleep(POLL_INTERVAL) => {
                poll_once(&store, &tenant_manager).await;
            }
        }
    }
}

/// One round of the polling fallback.
async fn poll_once(store: &Arc<RwLock<RuleStore>>, tenant_manager: &Arc<TenantManager>) {
    let mut store_guard = store.write().await;
    let rules = store_guard.load_from_dir();
    drop(store_guard);
    metrics::record_hot_reload("poll", rules.is_ok());
    match rules {
        Ok(count) => debug!("Poll reload: {} rules loaded", count),
        Err(e) => error!("Poll reload failed: {}", e),
    }

    let tenants = tenant_manager.reload().await;
    metrics::record_hot_reload("tenant_config", tenants.is_ok());
    if let Err(e) = tenants {
        error!("Poll tenant reload failed: {}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_rule_file() {
        assert!(is_rule_file(Path::new("rules/payment.json")));
        assert!(is_rule_file(Path::new("rules/payment.yaml")));
        assert!(is_rule_file(Path::new("rules/payment.yml")));
        assert!(is_rule_file(Path::new("rules/payment.ordo")));
        assert!(!is_rule_file(Path::new("rules/payment.txt")));
        assert!(!is_rule_file(Path::new("rules/payment.toml")));
        assert!(!is_rule_file(Path::new("rules/.payment.tmp")));
    }

    #[test]
    fn test_is_tenant_config() {
        assert!(is_tenant_config(Path::new(
            "/data/rules/tenants/tenants.json"
        )));
        assert!(!is_tenant_config(Path::new("/data/rules/payment.json")));
    }

    #[test]
    fn own_writes_are_recognised_by_content() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("rule.json");
        let writes = RecentWrites::new();

        std::fs::write(&path, "ours").unwrap();
        assert!(!writes.is_own_state(&path));
        writes.record_write(path.clone(), b"ours");
        assert!(writes.is_own_state(&path));

        // Somebody else's edit right after ours is not ours, and neither is putting
        // our content back: what runs is their edit.
        std::fs::write(&path, "theirs").unwrap();
        assert!(!writes.is_own_state(&path));
        std::fs::write(&path, "ours").unwrap();
        assert!(!writes.is_own_state(&path));

        writes.record_delete(path.clone());
        std::fs::remove_file(&path).unwrap();
        assert!(writes.is_own_state(&path));
    }

    async fn rules_dir_with(files: &[(&str, &str)]) -> (tempfile::TempDir, Shared) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        for (file, content) in files {
            std::fs::write(dir.path().join(file), content).unwrap();
        }
        let store = RuleStore::new_with_persistence(dir.path().to_path_buf());
        let defaults = crate::tenant::TenantDefaults {
            default_qps_limit: None,
            default_burst_limit: None,
            default_timeout_ms: 100,
        };
        let tenants = TenantManager::new(None, defaults).await.unwrap();
        (dir, (Arc::new(RwLock::new(store)), Arc::new(tenants)))
    }

    type Shared = (Arc<RwLock<RuleStore>>, Arc<TenantManager>);

    const RULE: &str = r#"{
        "config": {"name": "fees", "entry_step": "ok"},
        "steps": {"ok": {"id": "ok", "name": "ok", "type": "terminal", "result": {"code": "OK"}}}
    }"#;

    #[tokio::test]
    async fn polling_reports_a_broken_file_until_it_is_fixed() {
        let (dir, (store, tenants)) = rules_dir_with(&[("fees.json", "{")]).await;
        poll_once(&store, &tenants).await;
        assert_eq!(store.read().await.reload_errors().list().len(), 1);

        std::fs::write(dir.path().join("fees.json"), RULE).unwrap();
        poll_once(&store, &tenants).await;
        assert!(store.read().await.reload_errors().list().is_empty());
    }

    #[tokio::test]
    async fn external_data_is_not_loaded_or_removed_as_a_rule() {
        let files = [("fees.json", RULE), ("data/fees.json", r#"{"max": 5}"#)];
        let (dir, (store, tenants)) = rules_dir_with(&files).await;
        store.write().await.load_from_dir().unwrap();

        let data = dir.path().join("data/fees.json");
        let writes = Arc::new(RecentWrites::new());
        for _ in ["changed", "deleted"] {
            process_changes(HashSet::from([data.clone()]), &store, &tenants, &writes).await;
            let store = store.read().await;
            assert!(store.exists("fees"));
            assert!(store.reload_errors().list().is_empty());
            let _ = std::fs::remove_file(&data);
        }
    }

    #[tokio::test]
    async fn rule_text_is_reloaded_by_the_running_watcher() {
        let text = |code: &str| {
            format!("ruleset \"fees\" {{\n  start = a\n}}\nresult a {{\n  code = \"{code}\"\n}}\n")
        };
        let (dir, (store, tenants)) = rules_dir_with(&[]).await;
        let (stop, stopped) = watch::channel(false);
        let writes = Arc::new(RecentWrites::new());
        let root = dir.path().to_path_buf();
        let watcher = start_file_watcher(root.clone(), store.clone(), tenants, writes, stopped);
        let watcher = watcher.await;
        // Written again and again: the first changes may come before the
        // watcher is ready.
        for code in ["ONE", "TWO"] {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                std::fs::write(root.join("fees.ordo"), text(code)).unwrap();
                tokio::time::sleep(Duration::from_millis(600)).await;
                let running = store.read().await.get("fees");
                let input = || serde_json::from_str("{}").unwrap();
                let result = running.map(|r| {
                    let store = ordo_core::prelude::RuleExecutor::new();
                    store.execute(&r, input()).unwrap().code
                });
                if result.as_deref() == Some(code) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{code} was not loaded: {result:?}"
                );
            }
        }
        stop.send(true).unwrap();
        watcher.await.unwrap();
    }

    #[tokio::test]
    async fn an_edit_right_after_our_own_write_is_loaded() {
        let (dir, (store, tenants)) = rules_dir_with(&[]).await;
        let path = dir.path().join("fees.json");
        let writes = Arc::new(RecentWrites::new());
        {
            let mut store = store.write().await;
            store.set_recent_writes(writes.clone());
            store.put(serde_json::from_str(RULE).unwrap()).unwrap();
        }

        std::fs::write(
            &path,
            RULE.replace(r#""fees","#, r#""fees", "version": "2","#),
        )
        .unwrap();
        process_changes(HashSet::from([path]), &store, &tenants, &writes).await;

        let store = store.read().await;
        assert_eq!(store.get("fees").unwrap().config.version, "2");
    }
}
