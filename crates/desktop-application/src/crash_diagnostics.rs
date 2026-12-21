use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, atomic::{AtomicBool, Ordering}};
use uuid::Uuid;

const MAX_RECENT_EVENTS: usize = 64;
const LOG_LIMIT: u64 = 2 * 1024 * 1024;

const REPORT_HISTORY: usize = 24;
const LOG_TAIL_BYTES: u64 = 128 * 1024;

#[derive(Deserialize)]
pub struct CrashSummary {
    #[serde(skip)]
    path: PathBuf,
    pub timestamp_utc: String,
    pub message: String,
    pub panic_location: String,
}

impl CrashSummary {
    pub fn open(&self) -> Option<CrashReport> {
        let mut report: CrashReport = read_diagnostic(&self.path, LOG_LIMIT)?;
        report.file_path = self.path.display().to_string();
        Some(report)
    }
}

fn read_diagnostic<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Option<T> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn recent_reports(dir: &Path) -> Vec<CrashSummary> {
    // Retain only the newest filenames. Load stacks and event history on inspection.
    let mut newest = std::collections::BTreeSet::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json")
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
            && meta.len() <= LOG_LIMIT
            && let Ok(modified) = meta.modified()
        {
            newest.insert((modified, path));
            if newest.len() > REPORT_HISTORY {
                newest.pop_first();
            }
        }
    }
    let mut reports: Vec<_> = newest
        .into_iter()
        .filter_map(|(_, path)| {
            let mut summary: CrashSummary = read_diagnostic(&path, LOG_LIMIT)?;
            if summary.message.len() > 8192
                || summary.panic_location.len() > 4096
                || summary.timestamp_utc.len() > 64
            {
                return None;
            }
            summary.path = path;
            Some(summary)
        })
        .collect();
    reports.sort_by(|a, b| b.timestamp_utc.cmp(&a.timestamp_utc));
    reports
}

fn recent_log_tail(path: &Path) -> std::io::Result<Vec<DiagnosticEntry>> {
    let mut file = fs::File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(LOG_TAIL_BYTES).read_to_end(&mut bytes)?;
    let mut events: Vec<_> = bytes
        .split(|byte| *byte == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice(line).ok())
        .take(15)
        .collect();
    events.reverse();
    Ok(events)
}

// An overlapping instance must not diagnose the running one as a crash or
// remove its marker at shutdown. The OS releases this lock on process exit.
fn own_session_marker(dir: &Path) -> Option<fs::File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("session.lock"))
        .ok()?;
    lock.try_lock().ok()?;
    Some(lock)
}

fn rotate_log(path: &Path) -> std::io::Result<()> {
    if path.metadata().is_ok_and(|m| m.len() >= LOG_LIMIT) {
        fs::rename(path, path.with_extension("previous.jsonl"))?;
    }
    Ok(())
}
const CRASH_ISSUE_BASE_URL: &str = "https://github.com/koshdb/kosh/issues/new";

static GLOBAL_DIAGNOSTICS: OnceLock<Arc<DiagnosticsStore>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Info,
    Warn,
    Error,
    Panic,
}

impl DiagnosticSeverity {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::Panic => "PANIC",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticEntry {
    pub timestamp_utc: String,
    pub severity: DiagnosticSeverity,
    pub category: String,
    pub thread: String,
    pub summary: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrashReport {
    pub incident_id: String,
    pub app_name: String,
    pub app_version: String,
    pub os: String,
    pub arch: String,
    pub timestamp_utc: String,
    pub thread_name: String,
    pub panic_location: String,
    pub message: String,
    pub backtrace: String,
    pub active_engine: Option<String>,
    pub recent_events: Vec<DiagnosticEntry>,
    #[serde(default)]
    pub file_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionMarker {
    session_id: String,
    app_version: String,
    os: String,
    arch: String,
    pid: u32,
    started_at_utc: String,
}

struct DiagnosticsInner {
    events: VecDeque<DiagnosticEntry>,
    active_engine: Option<String>,
    previous_crash: Option<CrashReport>,
}

pub struct DiagnosticsStore {
    root_dir: PathBuf,
    crashes_dir: PathBuf,
    reports: Mutex<Arc<[CrashSummary]>>,
    refresh_reports: AtomicBool,
    marker_path: PathBuf,
    marker_lock: Option<fs::File>,
    session_log_path: PathBuf,
    app_version: String,
    inner: Mutex<DiagnosticsInner>,
}

impl DiagnosticsStore {
    pub fn global() -> Option<&'static Arc<DiagnosticsStore>> {
        GLOBAL_DIAGNOSTICS.get()
    }

    pub fn init(config_dir: &Path, app_version: impl Into<String>) -> Arc<DiagnosticsStore> {
        if let Some(existing) = GLOBAL_DIAGNOSTICS.get() {
            return existing.clone();
        }

        let root_dir = config_dir.join("diagnostics");
        let crashes_dir = root_dir.join("crashes");
        let _ = fs::create_dir_all(&crashes_dir);

        let marker_path = root_dir.join("session_running.json");
        let session_log_path = root_dir.join("session.jsonl");
        let app_version = app_version.into();

        let marker_lock = own_session_marker(&root_dir);
        let previous_crash = if marker_lock.is_some() {
            let previous_crash =
                detect_previous_crash(&marker_path, &crashes_dir, &session_log_path, &app_version);

            let marker = SessionMarker {
                session_id: Uuid::new_v4().to_string(),
                app_version: app_version.clone(),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                pid: std::process::id(),
                started_at_utc: now_utc_iso(),
            };
            if let Ok(raw) = serde_json::to_string_pretty(&marker) {
                let _ = fs::write(&marker_path, raw);
            }

            previous_crash
        } else {
            None
        };

        let store = Arc::new(Self {
            root_dir,
            crashes_dir,
            reports: Mutex::default(),
            refresh_reports: AtomicBool::new(true),
            marker_path,
            marker_lock,
            session_log_path,
            app_version,
            inner: Mutex::new(DiagnosticsInner {
                events: VecDeque::with_capacity(MAX_RECENT_EVENTS),
                active_engine: None,
                previous_crash,
            }),
        });

        let _ = GLOBAL_DIAGNOSTICS.set(store.clone());
        install_panic_hook(store.clone());
        store.record(
            DiagnosticSeverity::Info,
            "lifecycle",
            format!(
                "Kosh {} started ({}/{})",
                store.app_version,
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            None,
        );
        store
    }

    pub fn crashes_dir(&self) -> &Path {
        &self.crashes_dir
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn set_active_engine_hint(&self, engine: Option<&str>) {
        self.inner.lock().active_engine = engine.map(ToString::to_string);
    }

    pub fn take_previous_crash(&self) -> Option<CrashReport> {
        self.inner.lock().previous_crash.take()
    }

    pub fn clear_running_marker(&self) {
        if self.marker_lock.is_some() {
            let _ = fs::remove_file(&self.marker_path);
        }
    }

    pub fn record(
        &self,
        severity: DiagnosticSeverity,
        category: &str,
        summary: impl AsRef<str>,
        detail: Option<&str>,
    ) {
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let entry = DiagnosticEntry {
            timestamp_utc: now_utc_iso(),
            severity,
            category: category.to_string(),
            thread,
            summary: sanitize_diagnostic_text(summary.as_ref()),
            detail: detail.map(sanitize_diagnostic_text),
        };

        {
            let mut inner = self.inner.lock();
            if inner.events.len() >= MAX_RECENT_EVENTS {
                inner.events.pop_front();
            }
            inner.events.push_back(entry.clone());
        }

        if rotate_log(&self.session_log_path).is_ok()
            && let Ok(line) = serde_json::to_string(&entry)
            && let Ok(mut file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.session_log_path)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    pub fn recent_events(&self) -> Vec<DiagnosticEntry> {
        self.inner.lock().events.iter().cloned().rev().collect()
    }

    pub fn error_count(&self) -> usize {
        self.inner
            .lock()
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e.severity,
                    DiagnosticSeverity::Error | DiagnosticSeverity::Panic
                )
            })
            .count()
    }

    pub fn list_crash_reports(&self) -> Arc<[CrashSummary]> {
        let mut reports = self.reports.lock();
        if self.refresh_reports.swap(false, Ordering::AcqRel) {
            *reports = recent_reports(&self.crashes_dir).into();
        }
        reports.clone()
    }

    pub fn export_current_diagnostics_report(&self, title: &str) -> CrashReport {
        let inner = self.inner.lock();
        CrashReport {
            incident_id: Uuid::new_v4().to_string(),
            app_name: "Kosh".to_string(),
            app_version: self.app_version.clone(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            timestamp_utc: now_utc_iso(),
            thread_name: std::thread::current().name().unwrap_or("main").to_string(),
            panic_location: "diagnostic-snapshot".to_string(),
            message: sanitize_diagnostic_text(title),
            backtrace: String::new(),
            active_engine: inner.active_engine.clone(),
            recent_events: inner.events.iter().cloned().collect(),
            file_path: self.session_log_path.display().to_string(),
        }
    }
}

pub fn record_diag_error(category: &str, summary: impl AsRef<str>, detail: Option<&str>) {
    if let Some(store) = DiagnosticsStore::global() {
        store.record(DiagnosticSeverity::Error, category, summary, detail);
    }
}

pub fn record_diag_info(category: &str, summary: impl AsRef<str>) {
    if let Some(store) = DiagnosticsStore::global() {
        store.record(DiagnosticSeverity::Info, category, summary, None);
    }
}

pub fn set_diag_active_engine(engine: Option<&str>) {
    if let Some(store) = DiagnosticsStore::global() {
        store.set_active_engine_hint(engine);
    }
}

pub fn format_crash_report_markdown(report: &CrashReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "### Kosh Crash / Error Report\n\
        - **Incident ID**: `{}`\n\
        - **App Version**: `{}`\n\
        - **Platform**: `{}/{}`\n\
        - **Thread**: `{}`\n\
        - **Location**: `{}`\n\
        - **Active Engine**: `{}`\n\
        - **Timestamp (UTC)**: `{}`\n\n",
        report.incident_id,
        report.app_version,
        report.os,
        report.arch,
        report.thread_name,
        report.panic_location,
        report.active_engine.as_deref().unwrap_or("none"),
        report.timestamp_utc,
    ));
    out.push_str(&format!("**Message**\n```\n{}\n```\n\n", report.message));

    if !report.backtrace.is_empty() {
        let bt: String = report
            .backtrace
            .lines()
            .take(36)
            .collect::<Vec<_>>()
            .join("\n");
        out.push_str(&format!("**Stack Trace**\n```\n{bt}\n```\n\n"));
    }

    if !report.recent_events.is_empty() {
        out.push_str("**Recent Events (newest last)**\n```\n");
        let start = report.recent_events.len().saturating_sub(12);
        for ev in &report.recent_events[start..] {
            out.push_str(&format!(
                "[{}][{}][{}] {}\n",
                ev.timestamp_utc,
                ev.severity.badge(),
                ev.category,
                ev.summary
            ));
        }
        out.push_str("```\n");
    }
    out
}

/// Query strings are visible to the browser and the server before submission.
/// Only use build constants here. Diagnostic content stays in the local report.
pub fn build_github_issue_url() -> String {
    let body = format!(
        "Kosh {} on {} ({})\n\nWhat happened?\n\nSteps to reproduce\n\nExpected result\n\nRemove private data before posting.",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("labels", "bug")
        .append_pair("body", &body)
        .finish();
    format!("{CRASH_ISSUE_BASE_URL}?{query}")
}

/// Scrubs database credentials, URIs with embedded passwords, bearer tokens, and auth keys.
pub fn sanitize_diagnostic_text(input: &str) -> String {
    let truncated = input.len() > 8192;
    let input = &input[..input.floor_char_boundary(input.len().min(8192))];
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(scheme_pos) = rest.find("://") {
        let prefix_end = scheme_pos + 3;
        out.push_str(&rest[..prefix_end]);
        let after_scheme = &rest[prefix_end..];
        let token_end = after_scheme
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']'))
            .unwrap_or(after_scheme.len());
        let candidate = &after_scheme[..token_end];
        let authority_end = candidate.find(['/', '?', '#']).unwrap_or(candidate.len());
        let authority = &candidate[..authority_end];
        if truncated && token_end == after_scheme.len() && authority_end == token_end {
            // A credential separator may lie beyond the output bound. Do not
            // export any part of an unfinished authority.
            out.push_str("***");
        } else if let Some(at_pos) = authority.rfind('@') {
            let user_info = &authority[..at_pos];
            if let Some(colon_pos) = user_info.find(':') {
                out.push_str(&user_info[..colon_pos + 1]);
                out.push_str("***");
                out.push_str(&candidate[at_pos..]);
            } else {
                out.push_str(candidate);
            }
        } else {
            out.push_str(candidate);
        }
        rest = &after_scheme[token_end..];
    }
    out.push_str(rest);

    for key in ["password=", "pwd=", "auth_token=", "token=", "secret="] {
        out = redact_key_value(&out, key);
    }
    // Redaction may expand a short secret at the truncation boundary.
    out.truncate(out.floor_char_boundary(out.len().min(8192)));
    out
}

fn redact_key_value(text: &str, key: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(key) {
        let start = cursor + rel;
        let val_start = start + key.len();
        out.push_str(&text[cursor..val_start]);
        let remainder = &text[val_start..];
        let val_end =
            if let Some(quote) = remainder.chars().next().filter(|c| *c == '\'' || *c == '"') {
                out.push(quote);
                remainder[quote.len_utf8()..]
                    .find(quote)
                    .map(|o| val_start + quote.len_utf8() + o)
                    .unwrap_or(text.len())
            } else {
                remainder
                    .find(|c: char| c.is_whitespace() || matches!(c, '&' | ';' | ',' | '"' | '\''))
                    .map(|o| val_start + o)
                    .unwrap_or(text.len())
            };
        out.push_str("***");
        cursor = val_end;
    }
    out.push_str(&text[cursor..]);
    out
}

fn install_panic_hook(store: Arc<DiagnosticsStore>) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Panic payload (non-string)".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".to_string());
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let ts = now_utc_iso();
        let incident_id = Uuid::new_v4().to_string();

        let report = {
            let mut inner = store.inner.lock();
            let sanitized_msg = sanitize_diagnostic_text(&msg);
            if inner.events.len() >= MAX_RECENT_EVENTS {
                inner.events.pop_front();
            }
            inner.events.push_back(DiagnosticEntry {
                timestamp_utc: ts.clone(),
                severity: DiagnosticSeverity::Panic,
                category: "panic".to_string(),
                thread: thread_name.clone(),
                summary: sanitized_msg.clone(),
                detail: Some(location.clone()),
            });
            CrashReport {
                incident_id: incident_id.clone(),
                app_name: "Kosh".to_string(),
                app_version: store.app_version.clone(),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                timestamp_utc: ts.clone(),
                thread_name,
                panic_location: location,
                message: sanitized_msg,
                backtrace: sanitize_diagnostic_text(&bt),
                active_engine: inner.active_engine.clone(),
                recent_events: inner.events.iter().cloned().collect(),
                file_path: String::new(),
            }
        };

        let stamp = ts.replace(':', "-");
        let file_base = format!("crash-{stamp}-{}", &incident_id[..8]);
        let json_path = store.crashes_dir.join(format!("{file_base}.json"));
        let log_path = store.crashes_dir.join(format!("{file_base}.log"));

        if let Ok(mut rep_with_path) = serde_json::to_value(&report)
            && let Some(obj) = rep_with_path.as_object_mut()
        {
            obj.insert(
                "file_path".to_string(),
                serde_json::Value::String(json_path.display().to_string()),
            );
            if let Ok(raw) = serde_json::to_string_pretty(&rep_with_path)
                && fs::write(&json_path, raw).is_ok()
            {
                // The hook may run while rendering Diagnostics. Never take the cache lock here.
                store.refresh_reports.store(true, Ordering::Release);
            }
        }
        let _ = fs::write(&log_path, format_crash_report_markdown(&report));
        prev(info);
    }));
}

fn detect_previous_crash(
    marker_path: &Path,
    crashes_dir: &Path,
    session_log_path: &Path,
    current_version: &str,
) -> Option<CrashReport> {
    let prev_marker: SessionMarker = read_diagnostic(marker_path, 16 * 1024)?;
    let _ = fs::remove_file(marker_path);

    if let Some(report) = recent_reports(crashes_dir)
        .iter()
        .take_while(|r| r.timestamp_utc >= prev_marker.started_at_utc)
        .find_map(CrashSummary::open)
    {
        return Some(report);
    }

    // Upgrading binaries across auto-update restarts cleanly retires older markers without false-positive crash modals.
    if prev_marker.app_version != current_version {
        return None;
    }

    // Fallback when an OS signal (e.g. native abort) terminated the prior process before Rust panic hook ran.
    let recent_events = recent_log_tail(session_log_path).unwrap_or_default();

    Some(CrashReport {
        incident_id: prev_marker.session_id,
        app_name: "Kosh".to_string(),
        app_version: prev_marker.app_version,
        os: prev_marker.os,
        arch: prev_marker.arch,
        timestamp_utc: now_utc_iso(),
        thread_name: "native/signal".to_string(),
        panic_location: "unclean termination".to_string(),
        message: "The previous session ended without a clean shutdown. The cause is unknown."
            .to_string(),
        backtrace: os_crash_log_hint().to_string(),
        active_engine: None,
        recent_events,
        file_path: session_log_path.display().to_string(),
    })
}

fn os_crash_log_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Check ~/Library/Logs/DiagnosticReports/ for recent Kosh*.ips native crash reports."
    } else if cfg!(target_os = "windows") {
        "Check %LOCALAPPDATA%\\CrashDumps or Event Viewer > Application for recent kosh.exe faults."
    } else {
        "Check `coredumpctl` / system journal for recent `kosh` signals."
    }
}

fn now_utc_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_scrubs_uri_credentials_and_tokens() {
        let input = "Failed connecting to postgres://alice:SuperSecret99!@db.example.com:5432/prod password=abc secret='xyz'";
        let cleaned = sanitize_diagnostic_text(input);
        assert!(!cleaned.contains("SuperSecret99!"));
        assert!(!cleaned.contains("=abc"));
        assert!(!cleaned.contains("xyz"));
        assert!(cleaned.contains("postgres://alice:***@db.example.com:5432/prod"));
    }

    #[test]
    fn truncated_uri_never_exports_a_partial_password() {
        for prefix in 8158..8180 {
            let input = format!("{} postgres://u:password-value@host/db", "x".repeat(prefix));
            let clean = sanitize_diagnostic_text(&input);
            assert!(clean.len() <= 8192);
            assert!(!clean.contains("u:p"));
            assert!(!clean.contains("password-value"));
        }
    }

    #[test]
    fn overlapping_sessions_do_not_share_marker_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let first = own_session_marker(dir.path()).unwrap();
        assert!(own_session_marker(dir.path()).is_none());
        drop(first);
        assert!(own_session_marker(dir.path()).is_some());
    }

    #[test]
    fn diagnostic_history_is_bounded_and_keeps_original_files() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..REPORT_HISTORY + 6 {
            fs::write(
                dir.path().join(format!("{n:03}.json")),
                serde_json::json!({
                    "timestamp_utc":format!("{n:03}"), "message":"test", "panic_location":"test"
                })
                .to_string(),
            )
            .unwrap();
        }
        let oversized = dir.path().join("large.json");
        fs::File::create(&oversized)
            .unwrap()
            .set_len(LOG_LIMIT + 1)
            .unwrap();
        assert!(read_diagnostic::<serde_json::Value>(&oversized, LOG_LIMIT).is_none());
        let history = recent_reports(dir.path());
        assert_eq!(history.len(), REPORT_HISTORY);
        assert!(
            history
                .windows(2)
                .all(|w| w[0].timestamp_utc > w[1].timestamp_utc)
        );
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            REPORT_HISTORY + 7
        );
    }

    #[test]
    fn interrupted_session_uses_the_last_complete_log_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut file = fs::File::create(&path).unwrap();
        file.set_len(LOG_LIMIT * 8).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        writeln!(file).unwrap();
        for i in 0..20 {
            writeln!(
                file,
                "{}",
                serde_json::json!({
                    "timestamp_utc":"today","severity":"info","category":"test",
                    "thread":"ui","summary":format!("event {i}")
                })
            )
            .unwrap();
        }
        write!(file, "{{").unwrap();
        let events = recent_log_tail(&path).unwrap();
        assert_eq!(events.len(), 15);
        assert_eq!(events[0].summary, "event 5");
        assert_eq!(events[14].summary, "event 19");
    }

    #[test]
    fn github_issue_draft_contains_only_build_metadata_and_static_prompts() {
        let url = url::Url::parse(&build_github_issue_url()).unwrap();
        assert_eq!(url.host_str(), Some("github.com"));
        assert_eq!(url.path(), "/koshdb/kosh/issues/new");
        let fields = url
            .query_pairs()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(fields.len(), 2);
        assert_eq!(fields["labels"], "bug");
        assert_eq!(
            fields["body"],
            format!(
                "Kosh {} on {} ({})\n\nWhat happened?\n\nSteps to reproduce\n\nExpected result\n\nRemove private data before posting.",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        );
    }
}
