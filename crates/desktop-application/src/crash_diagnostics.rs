use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

const MAX_RECENT_EVENTS: usize = 64;
const LOG_LIMIT: u64 = 2 * 1024 * 1024;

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
    marker_path: PathBuf,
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

        let _ = rotate_log(&session_log_path);
        let previous_crash = detect_previous_crash(
            &marker_path,
            &crashes_dir,
            &session_log_path,
            &app_version,
        );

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

        let store = Arc::new(Self {
            root_dir,
            crashes_dir,
            marker_path,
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
            format!("Kosh {} started ({}/{})", store.app_version, std::env::consts::OS, std::env::consts::ARCH),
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
        let _ = fs::remove_file(&self.marker_path);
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
            .filter(|e| matches!(e.severity, DiagnosticSeverity::Error | DiagnosticSeverity::Panic))
            .count()
    }

    pub fn list_crash_reports(&self) -> Vec<CrashReport> {
        let Ok(entries) = fs::read_dir(&self.crashes_dir) else {
            return Vec::new();
        };
        let mut reports = Vec::new();
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) == Some("json")
                && let Ok(raw) = fs::read_to_string(&p)
                && let Ok(mut rep) = serde_json::from_str::<CrashReport>(&raw)
            {
                if rep.file_path.is_empty() {
                    rep.file_path = p.display().to_string();
                }
                reports.push(rep);
            }
        }
        reports.sort_by(|a, b| b.timestamp_utc.cmp(&a.timestamp_utc));
        reports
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
        let bt: String = report.backtrace.lines().take(36).collect::<Vec<_>>().join("\n");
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

pub fn build_github_issue_url(report: &CrashReport) -> String {
    let raw_title = format!(
        "[Crash/Bug {}] {} ({}/{})",
        report.app_version,
        report.message.chars().take(72).collect::<String>(),
        report.os,
        report.arch
    );
    let mut body = format_crash_report_markdown(report);
    if body.len() > 3600 {
        body.truncate(3600);
        body.push_str("\n...\n_(truncated for URL length — full dump saved locally)_");
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("labels", "bug")
        .append_pair("title", &raw_title)
        .append_pair("body", &body)
        .finish();
    format!("{CRASH_ISSUE_BASE_URL}?{query}")
}

/// Scrubs database credentials, URIs with embedded passwords, bearer tokens, and auth keys.
pub fn sanitize_diagnostic_text(input: &str) -> String {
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
        if let Some(at_pos) = authority.rfind('@') {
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
        let val_end = if let Some(quote) =
            remainder.chars().next().filter(|c| *c == '\'' || *c == '"')
        {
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
            if let Ok(raw) = serde_json::to_string_pretty(&rep_with_path) {
                let _ = fs::write(&json_path, raw);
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
    let raw_marker = fs::read_to_string(marker_path).ok()?;
    let prev_marker: SessionMarker = serde_json::from_str(&raw_marker).ok()?;
    let _ = fs::remove_file(marker_path);

    // Prefer a detailed crash report written around or after the previous session started.
    if let Ok(entries) = fs::read_dir(crashes_dir) {
        let mut latest: Option<CrashReport> = None;
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) == Some("json")
                && let Ok(raw) = fs::read_to_string(&p)
                && let Ok(mut rep) = serde_json::from_str::<CrashReport>(&raw)
                && rep.timestamp_utc >= prev_marker.started_at_utc
            {
                rep.file_path = p.display().to_string();
                let replace = latest
                    .as_ref()
                    .is_none_or(|cur| rep.timestamp_utc > cur.timestamp_utc);
                if replace {
                    latest = Some(rep);
                }
            }
        }
        if let Some(found) = latest {
            return Some(found);
        }
    }

    // Upgrading binaries across auto-update restarts cleanly retires older markers without false-positive crash modals.
    if prev_marker.app_version != current_version {
        return None;
    }

    // Fallback when an OS signal (e.g. native abort) terminated the prior process before Rust panic hook ran.
    let recent_events: Vec<DiagnosticEntry> = fs::read_to_string(session_log_path)
        .ok()
        .map(|raw| {
            raw.lines()
                .rev()
                .take(15)
                .filter_map(|line| serde_json::from_str::<DiagnosticEntry>(line).ok())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        })
        .unwrap_or_default();

    Some(CrashReport {
        incident_id: prev_marker.session_id,
        app_name: "Kosh".to_string(),
        app_version: prev_marker.app_version,
        os: prev_marker.os,
        arch: prev_marker.arch,
        timestamp_utc: now_utc_iso(),
        thread_name: "native/signal".to_string(),
        panic_location: "unclean termination".to_string(),
        message: "Previous Kosh session terminated unexpectedly (native abort or OS signal)."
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
    fn github_issue_url_points_to_koshdb_with_encoded_fields() {
        let rep = CrashReport {
            incident_id: "inc-1".to_string(),
            app_name: "Kosh".to_string(),
            app_version: "0.2.0-beta.1".to_string(),
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
            timestamp_utc: "2026-12-07T00:00:00Z".to_string(),
            thread_name: "kosh-db-io".to_string(),
            panic_location: "postgres.rs:61".to_string(),
            message: "TLS failed".to_string(),
            backtrace: "frame0".to_string(),
            active_engine: Some("PostgreSQL".to_string()),
            recent_events: Vec::new(),
            file_path: String::new(),
        };
        let url = build_github_issue_url(&rep);
        assert!(url.starts_with("https://github.com/koshdb/kosh/issues/new?"));
        assert!(url.contains("0.2.0-beta.1"));
    }
}
