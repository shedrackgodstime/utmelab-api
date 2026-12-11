//! Process-wide shared state and narrow per-handler views.
//!
//! Handlers take `HealthState` or `DbState` via `FromRef` so hot paths never
//! see handles they do not need (`HealthState` carries no database at all).

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

use tokio::sync::RwLock;

use crate::store::{
    sync::{SyncPolicy, SyncStatus},
    ConnPool, DbGate, SyncDb,
};

use super::auth::rate_limit::RateLimiter;

/// Lock-free counters. Read by ops/status surfaces; never on a hot path.
/// Every field is a relaxed atomic bump, so recording a request costs a few
/// increments and reading never blocks one.
#[derive(Default)]
pub struct Metrics {
    pub gate_rejections: AtomicU64,
    pub pulls_applied: AtomicU64,
    pub pulls_empty: AtomicU64,
    pub sync_failures: AtomicU64,
    /// Unix seconds of the last pull attempt (0 = none yet). Lets an
    /// operator see replica freshness without querying the DB.
    pub last_pull_unix: AtomicU64,
    pub last_pull_duration_ms: AtomicU64,
    pub last_request_unix: AtomicU64,
    pub write_wait_count: AtomicU64,
    pub write_wait_ms_total: AtomicU64,
    pub write_wait_ms_max: AtomicU64,
    pub local_write_count: AtomicU64,
    pub local_write_ms_total: AtomicU64,
    pub local_write_ms_max: AtomicU64,
    pub push_count: AtomicU64,
    pub push_ms_total: AtomicU64,
    pub push_ms_max: AtomicU64,
    pub last_push_duration_ms: AtomicU64,
    pub sync_sleeping: AtomicBool,
    /// Request telemetry, probes excluded. `in_flight` is a gauge, the rest
    /// are since-boot totals.
    pub requests_ok: AtomicU64,
    pub requests_client_error: AtomicU64,
    pub requests_server_error: AtomicU64,
    pub in_flight: AtomicU64,
    /// Latency buckets (fast < 25ms, ok < 100ms, slow >= 100ms) so the tail
    /// is visible without a histogram dependency.
    pub latency_fast: AtomicU64,
    pub latency_ok: AtomicU64,
    pub latency_slow: AtomicU64,
}

impl Metrics {
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            gate_rejections: self.gate_rejections.load(Ordering::Relaxed),
            pulls_applied: self.pulls_applied.load(Ordering::Relaxed),
            pulls_empty: self.pulls_empty.load(Ordering::Relaxed),
            sync_failures: self.sync_failures.load(Ordering::Relaxed),
            last_pull_unix: self.last_pull_unix.load(Ordering::Relaxed),
            last_pull_duration_ms: self.last_pull_duration_ms.load(Ordering::Relaxed),
            last_request_unix: self.last_request_unix.load(Ordering::Relaxed),
            sync_sleeping: self.sync_sleeping.load(Ordering::Relaxed),
            write_wait_count: self.write_wait_count.load(Ordering::Relaxed),
            write_wait_ms_total: self.write_wait_ms_total.load(Ordering::Relaxed),
            write_wait_ms_max: self.write_wait_ms_max.load(Ordering::Relaxed),
            local_write_count: self.local_write_count.load(Ordering::Relaxed),
            local_write_ms_total: self.local_write_ms_total.load(Ordering::Relaxed),
            local_write_ms_max: self.local_write_ms_max.load(Ordering::Relaxed),
            local_write_avg_ms: average_ms(
                self.local_write_ms_total.load(Ordering::Relaxed),
                self.local_write_count.load(Ordering::Relaxed),
            ),
            push_count: self.push_count.load(Ordering::Relaxed),
            push_ms_total: self.push_ms_total.load(Ordering::Relaxed),
            push_ms_max: self.push_ms_max.load(Ordering::Relaxed),
            last_push_duration_ms: self.last_push_duration_ms.load(Ordering::Relaxed),
            push_avg_ms: average_ms(
                self.push_ms_total.load(Ordering::Relaxed),
                self.push_count.load(Ordering::Relaxed),
            ),
            requests_ok: self.requests_ok.load(Ordering::Relaxed),
            requests_client_error: self.requests_client_error.load(Ordering::Relaxed),
            requests_server_error: self.requests_server_error.load(Ordering::Relaxed),
            in_flight: self.in_flight.load(Ordering::Relaxed),
            latency_fast: self.latency_fast.load(Ordering::Relaxed),
            latency_ok: self.latency_ok.load(Ordering::Relaxed),
            latency_slow: self.latency_slow.load(Ordering::Relaxed),
        }
    }
}

fn average_ms(total: u64, count: u64) -> u64 {
    total.checked_div(count).unwrap_or(0)
}

pub struct MetricsSnapshot {
    pub gate_rejections: u64,
    pub pulls_applied: u64,
    pub pulls_empty: u64,
    pub sync_failures: u64,
    pub last_pull_unix: u64,
    pub last_pull_duration_ms: u64,
    pub sync_sleeping: bool,
    pub last_request_unix: u64,
    pub write_wait_count: u64,
    pub write_wait_ms_total: u64,
    pub write_wait_ms_max: u64,
    pub local_write_count: u64,
    pub local_write_ms_total: u64,
    pub local_write_ms_max: u64,
    pub local_write_avg_ms: u64,
    pub push_count: u64,
    pub push_ms_total: u64,
    pub push_ms_max: u64,
    pub last_push_duration_ms: u64,
    pub push_avg_ms: u64,
    pub requests_ok: u64,
    pub requests_client_error: u64,
    pub requests_server_error: u64,
    pub in_flight: u64,
    pub latency_fast: u64,
    pub latency_ok: u64,
    pub latency_slow: u64,
}

pub type SharedMetrics = Arc<Metrics>;

pub type SharedLimiter = Arc<RateLimiter>;
pub type BankVersion = Arc<std::sync::RwLock<String>>;
/// Bounded metadata cache for the keyless discovery surface. It stores only
/// the small exam/subject/count tree and is keyed by the replica bank version.
pub type PublicDiscoveryCache =
    Arc<RwLock<Option<(String, Arc<Vec<crate::core::models::PublicExam>>)>>>;

/// The prebuilt `/v1/catalog` answer. The tree is static per bank version, so
/// the bytes and their strong ETag are computed once and reused. `catalog` is
/// kept beside the bytes so the MCP mirror can read the typed shape without
/// serialising and parsing it again. `lesson_refs` and `question_counts`
/// mark the batch variants: placements and counts frozen at snapshot time.
#[derive(Debug)]
pub struct CatalogArtifact {
    pub version: String,
    pub etag: axum::http::HeaderValue,
    pub body: axum::body::Bytes,
    pub catalog: Arc<crate::core::models::Catalog>,
    pub lesson_refs: bool,
    pub question_counts: bool,
}

/// The cached catalog variants per bank version, keyed by
/// `(lesson_refs, question_counts)`. Each variant carries its own bytes and
/// ETag, so a conditional request against one never answers from another.
#[derive(Default)]
pub struct CatalogCacheValue {
    pub variants: std::collections::HashMap<(bool, bool), Arc<CatalogArtifact>>,
}

pub type CatalogCache = Arc<RwLock<CatalogCacheValue>>;

/// One-entry cache for the small metadata bundle needed before selecting a
/// paper. Question rows and verification results never enter this cache.
#[derive(Clone)]
pub struct PaperMetadata {
    pub exam: crate::core::models::Exam,
    pub subject: crate::core::models::Subject,
    pub blueprints: Vec<crate::core::models::Blueprint>,
    pub syllabus: Vec<crate::core::papers::SyllabusTopic>,
}

pub type PaperMetadataCache = Arc<RwLock<Option<(String, String, String, Arc<PaperMetadata>)>>>;

#[derive(Clone)]
pub struct AppState {
    pub name: Arc<str>,
    pub sync: Arc<SyncStatus>,
    pub db: SyncCell,
    pub db_gate: DbGate,
    pub conns: Arc<ConnPool>,
    pub metrics: SharedMetrics,
    pub cookie_secure: bool,
    pub read_timeout_secs: u64,
    pub write_mutex: WriteMutex,
    pub push_notify: Arc<tokio::sync::Notify>,
    pub pull_notify: Arc<tokio::sync::Notify>,
    pub limiter: SharedLimiter,
    pub bank_version: BankVersion,
    pub discovery_cache: PublicDiscoveryCache,
    pub catalog_cache: CatalogCache,
    pub paper_metadata_cache: PaperMetadataCache,
    pub media_base_url: Arc<str>,
}

pub type SyncCell = Arc<RwLock<Option<SyncDb>>>;
pub type WriteMutex = Arc<tokio::sync::Mutex<()>>;

#[derive(Clone)]
pub struct HealthState {
    pub name: Arc<str>,
}

impl axum::extract::FromRef<AppState> for HealthState {
    fn from_ref(state: &AppState) -> Self {
        Self {
            name: Arc::clone(&state.name),
        }
    }
}

#[derive(Clone)]
pub struct DbState {
    pub sync: Arc<SyncStatus>,
    pub db: SyncCell,
    pub db_gate: DbGate,
    pub conns: Arc<ConnPool>,
    pub metrics: SharedMetrics,
    pub cookie_secure: bool,
    pub read_timeout_secs: u64,
    pub write_mutex: WriteMutex,
    pub push_notify: Arc<tokio::sync::Notify>,
    pub pull_notify: Arc<tokio::sync::Notify>,
    pub limiter: SharedLimiter,
    pub bank_version: BankVersion,
    pub discovery_cache: PublicDiscoveryCache,
    pub catalog_cache: CatalogCache,
    pub paper_metadata_cache: PaperMetadataCache,
    pub media_base_url: Arc<str>,
}

impl DbState {
    /// One-shot commands (`seed-admin`): fresh gate, no sharing.
    pub fn detached(db: SyncDb) -> Self {
        Self {
            sync: Arc::new(SyncStatus::verified(SyncPolicy::default())),
            db: Arc::new(RwLock::new(Some(db))),
            db_gate: Arc::new(tokio::sync::Semaphore::new(
                crate::config::DEFAULT_DB_MAX_CONCURRENT,
            )),
            conns: Arc::new(ConnPool::new(crate::config::DEFAULT_DB_MAX_CONCURRENT)),
            metrics: Arc::new(Metrics::default()),
            cookie_secure: false,
            read_timeout_secs: crate::config::DEFAULT_READ_TIMEOUT_SECS,
            write_mutex: Arc::new(tokio::sync::Mutex::new(())),
            push_notify: Arc::new(tokio::sync::Notify::new()),
            pull_notify: Arc::new(tokio::sync::Notify::new()),
            limiter: Arc::new(crate::auth::rate_limit::RateLimiter::new()),
            bank_version: Arc::new(std::sync::RwLock::new(format!(
                "v{}",
                crate::store::schema::CONTRACT_VERSION
            ))),
            discovery_cache: Arc::new(RwLock::new(None)),
            catalog_cache: Arc::new(RwLock::new(crate::state::CatalogCacheValue::default())),
            paper_metadata_cache: Arc::new(RwLock::new(None)),
            media_base_url: Arc::from(crate::config::DEFAULT_MEDIA_BASE_URL),
        }
    }
}

impl axum::extract::FromRef<AppState> for DbState {
    fn from_ref(state: &AppState) -> Self {
        Self {
            sync: Arc::clone(&state.sync),
            db: Arc::clone(&state.db),
            db_gate: Arc::clone(&state.db_gate),
            conns: Arc::clone(&state.conns),
            metrics: Arc::clone(&state.metrics),
            cookie_secure: state.cookie_secure,
            read_timeout_secs: state.read_timeout_secs,
            write_mutex: Arc::clone(&state.write_mutex),
            push_notify: Arc::clone(&state.push_notify),
            pull_notify: Arc::clone(&state.pull_notify),
            limiter: Arc::clone(&state.limiter),
            bank_version: Arc::clone(&state.bank_version),
            discovery_cache: Arc::clone(&state.discovery_cache),
            catalog_cache: Arc::clone(&state.catalog_cache),
            paper_metadata_cache: Arc::clone(&state.paper_metadata_cache),
            media_base_url: Arc::clone(&state.media_base_url),
        }
    }
}
