use std::fs;
use std::path::{Path, PathBuf};

use database_domain::{EngineKind, format_sql_pretty};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SavedQuery {
    pub id: Uuid,
    pub name: String,
    pub folder: String,
    pub engine: EngineKind,
    pub connection_id: Option<Uuid>,
    pub sql: String,
    pub updated_at: String,
}

impl Default for SavedQuery {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            name: "Untitled Query".to_string(),
            folder: "General".to_string(),
            engine: EngineKind::PostgreSql,
            connection_id: None,
            sql: String::new(),
            updated_at: String::new(),
        }
    }
}

pub fn saved_queries_path(config_dir: &Path) -> PathBuf {
    config_dir.join("saved_queries.json")
}

pub struct SavedQueries {
    path: PathBuf,
    entries: Vec<SavedQuery>,
    pub load_error: Option<String>,
}

impl SavedQueries {
    pub fn open(config_dir: &Path) -> Self {
        let path = saved_queries_path(config_dir);
        let result = fs::File::open(&path).and_then(|file| {
            serde_json::from_reader(std::io::BufReader::new(file)).map_err(Into::into)
        });
        let (entries, load_error) = match result {
            Ok(data) => (data, None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), None),
            Err(error) => (
                Vec::new(),
                Some(format!(
                    "Could not read saved queries. Restore saved_queries.json and reopen Kosh. {error}"
                )),
            ),
        };
        Self {
            path,
            entries,
            load_error,
        }
    }

    pub fn iter(&self) -> std::slice::Iter<'_, SavedQuery> {
        self.entries.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    // Write the replacement before changing the visible library. Borrow the
    // SQL strings so saving one query never copies all the other scripts.
    fn persist(&self, entries: &[&SavedQuery]) -> anyhow::Result<()> {
        use std::io::{BufWriter, Write};
        if let Some(error) = &self.load_error {
            anyhow::bail!("{error}");
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Missing saved queries directory"))?;
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        {
            let mut writer = BufWriter::new(tmp.as_file_mut());
            serde_json::to_writer_pretty(&mut writer, entries)?;
            writer.flush()?;
        }
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        Ok(())
    }

    pub fn save(&mut self, query: SavedQuery) -> anyhow::Result<()> {
        let mut next: Vec<_> = self.entries.iter().collect();
        if let Some(index) = next.iter().position(|q| q.id == query.id) {
            next[index] = &query;
            self.persist(&next)?;
            self.entries[index] = query;
        } else {
            next.insert(0, &query);
            self.persist(&next)?;
            self.entries.insert(0, query);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: Uuid) -> anyhow::Result<SavedQuery> {
        let mut next: Vec<_> = self.entries.iter().collect();
        let index = next
            .iter()
            .position(|q| q.id == id)
            .ok_or_else(|| anyhow::anyhow!("Query is no longer saved"))?;
        next.remove(index);
        self.persist(&next)?;
        Ok(self.entries.remove(index))
    }
}

/// Derive a clear default saved query name from the query body or active tab title.
pub fn suggest_query_name(sql: &str, fallback_title: &str) -> String {
    let first_non_comment = sql
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("--") && !line.starts_with("//"));

    let Some(line) = first_non_comment else {
        return fallback_title.trim().to_string();
    };

    let upper = line.to_ascii_uppercase();
    if upper.starts_with("SELECT")
        && let Some(from_ix) = upper.find(" FROM ")
    {
        let tail = line[from_ix + 6..].trim_start();
        let target: String = tail
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != ';' && *c != '(')
            .collect();
        let clean = target.replace(['"', '`', '[', ']'], "");
        if !clean.is_empty() {
            return format!("Query {clean}");
        }
    }

    let compact: String = line
        .chars()
        .take(44)
        .map(|c| if c == '\t' { ' ' } else { c })
        .collect::<String>()
        .trim_end_matches(';')
        .trim()
        .to_string();
    if compact.len() >= 3 {
        compact
    } else {
        fallback_title.trim().to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoFormatMode {
    Auto,
    Json,
    Sql,
    Minify,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoFormatOutcome {
    pub detected_label: &'static str,
    pub formatted: String,
    pub summary: String,
    pub ok: bool,
}

/// Auto-detect structured/query payloads (JSON, escaped JSON string, JWT token,
/// URL query string, XML, or SQL/DDL) and format cleanly for DB Micro-Tools.
pub fn auto_format_text(raw: &str, mode: AutoFormatMode) -> AutoFormatOutcome {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return AutoFormatOutcome {
            detected_label: "Empty",
            formatted: String::new(),
            summary: "Paste JSON, SQL, XML, URL query params, or a JWT token to format."
                .to_string(),
            ok: false,
        };
    }

    match mode {
        AutoFormatMode::Json => return format_json_explicit(trimmed),
        AutoFormatMode::Sql => {
            let pretty = format_sql_pretty(trimmed);
            let lines = pretty.lines().count();
            return AutoFormatOutcome {
                detected_label: "SQL",
                formatted: pretty,
                summary: format!("Formatted as SQL ({lines} lines)."),
                ok: true,
            };
        }
        AutoFormatMode::Minify => return minify_payload(trimmed),
        AutoFormatMode::Auto => {}
    }

    // 1. Direct JSON object or array
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || ((trimmed.starts_with('{') || trimmed.starts_with('['))
            && serde_json::from_str::<serde_json::Value>(trimmed).is_err())
    {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| trimmed.to_string());
            let lines = pretty.lines().count();
            return AutoFormatOutcome {
                detected_label: "JSON",
                formatted: pretty,
                summary: format!("Detected JSON · formatted {lines} lines."),
                ok: true,
            };
        } else if trimmed.starts_with('{') || trimmed.starts_with('[') {
            return format_json_explicit(trimmed);
        }
    }

    // 2. Escaped JSON string literal ("{\"id\":1}")
    if trimmed.starts_with('"')
        && trimmed.ends_with('"')
        && let Ok(inner) = serde_json::from_str::<String>(trimmed)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(inner.trim())
    {
        let pretty = serde_json::to_string_pretty(&val).unwrap_or(inner);
        let lines = pretty.lines().count();
        return AutoFormatOutcome {
            detected_label: "Escaped JSON",
            formatted: pretty,
            summary: format!(
                "Detected JSON-escaped string · unescaped & formatted ({lines} lines)."
            ),
            ok: true,
        };
    }

    // 3. JWT (header.payload.signature)
    if let Some(jwt_pretty) = try_decode_jwt_pretty(trimmed) {
        let lines = jwt_pretty.lines().count();
        return AutoFormatOutcome {
            detected_label: "JWT",
            formatted: jwt_pretty,
            summary: format!("Detected JWT token · decoded header & payload ({lines} lines)."),
            ok: true,
        };
    }

    // 4. XML / HTML markup
    if trimmed.starts_with('<') && trimmed.ends_with('>') {
        let pretty = format_xml_pretty(trimmed);
        let lines = pretty.lines().count();
        return AutoFormatOutcome {
            detected_label: "XML",
            formatted: pretty,
            summary: format!("Detected XML/HTML · indented {lines} lines."),
            ok: true,
        };
    }

    // 5. SQL / DDL statements
    if looks_like_sql(trimmed) {
        let pretty = format_sql_pretty(trimmed);
        let lines = pretty.lines().count();
        return AutoFormatOutcome {
            detected_label: "SQL",
            formatted: pretty,
            summary: format!("Detected SQL · formatted {lines} lines."),
            ok: true,
        };
    }

    // 6. URL query string (e.g. a=1&b=hello%20world or ?foo=bar)
    if looks_like_query_string(trimmed) {
        let pretty = format_query_params_json(trimmed);
        return AutoFormatOutcome {
            detected_label: "URL Query",
            formatted: pretty,
            summary: "Detected URL query parameters · expanded as JSON.".to_string(),
            ok: true,
        };
    }

    // 7. Generic scalar JSON fallback (number/bool/quoted string)
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| trimmed.to_string());
        return AutoFormatOutcome {
            detected_label: "JSON Value",
            formatted: pretty,
            summary: "Detected JSON scalar literal.".to_string(),
            ok: true,
        };
    }

    // Default to SQL normalization cleanly
    let pretty = format_sql_pretty(trimmed);
    let lines = pretty.lines().count();
    AutoFormatOutcome {
        detected_label: "Text / SQL",
        formatted: pretty,
        summary: format!("Formatted ({lines} lines)."),
        ok: true,
    }
}

fn format_json_explicit(trimmed: &str) -> AutoFormatOutcome {
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(v) => {
            let pretty = serde_json::to_string_pretty(&v).unwrap_or_else(|_| trimmed.to_string());
            let lines = pretty.lines().count();
            AutoFormatOutcome {
                detected_label: "JSON",
                formatted: pretty,
                summary: format!("Valid JSON formatted ({lines} lines)."),
                ok: true,
            }
        }
        Err(err) => AutoFormatOutcome {
            detected_label: "JSON Error",
            formatted: trimmed.to_string(),
            summary: format!("JSON syntax error: {err}"),
            ok: false,
        },
    }
}

fn minify_payload(trimmed: &str) -> AutoFormatOutcome {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let mini = serde_json::to_string(&v).unwrap_or_else(|_| trimmed.to_string());
        return AutoFormatOutcome {
            detected_label: "JSON Minified",
            formatted: mini.clone(),
            summary: format!("Minified JSON ({} bytes).", mini.len()),
            ok: true,
        };
    }
    let single_line = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    AutoFormatOutcome {
        detected_label: "Compacted",
        formatted: single_line.clone(),
        summary: format!("Collapsed whitespace ({} bytes).", single_line.len()),
        ok: true,
    }
}

fn looks_like_sql(trimmed: &str) -> bool {
    let head: String = trimmed
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("--"))
        .unwrap_or(trimmed)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        head.as_str(),
        "SELECT"
            | "WITH"
            | "INSERT"
            | "UPDATE"
            | "DELETE"
            | "CREATE"
            | "ALTER"
            | "DROP"
            | "EXPLAIN"
            | "ANALYZE"
            | "SHOW"
            | "DESCRIBE"
            | "DESC"
            | "PRAGMA"
            | "BEGIN"
            | "COMMIT"
            | "MERGE"
            | "TRUNCATE"
            | "GRANT"
            | "REVOKE"
    )
}

fn looks_like_query_string(trimmed: &str) -> bool {
    let s = trimmed.strip_prefix('?').unwrap_or(trimmed);
    !s.contains('\n')
        && !s.contains(' ')
        && s.contains('=')
        && (s.contains('&') || trimmed.starts_with('?'))
}

fn format_query_params_json(trimmed: &str) -> String {
    let query = trimmed.split('?').next_back().unwrap_or(trimmed);
    let mut map = serde_json::Map::new();
    for pair in url::form_urlencoded::parse(query.as_bytes()) {
        map.insert(
            pair.0.into_owned(),
            serde_json::Value::String(pair.1.into_owned()),
        );
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(map))
        .unwrap_or_else(|_| trimmed.to_string())
}

fn try_decode_jwt_pretty(trimmed: &str) -> Option<String> {
    if trimmed.contains(char::is_whitespace) {
        return None;
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() != 3 || !trimmed.starts_with("eyJ") {
        return None;
    }
    let h_bytes = decode_base64_url(parts[0])?;
    let p_bytes = decode_base64_url(parts[1])?;
    let header: serde_json::Value = serde_json::from_slice(&h_bytes).ok()?;
    let payload: serde_json::Value = serde_json::from_slice(&p_bytes).ok()?;
    let combined = serde_json::json!({
        "header": header,
        "payload": payload,
        "signature": parts[2],
    });
    serde_json::to_string_pretty(&combined).ok()
}

fn decode_base64_url(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'-' | b'+' => Some(62),
            b'_' | b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| *b != b'=').collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut i = 0;
    while i < bytes.len() {
        let a = val(*bytes.get(i)?)?;
        let b = val(*bytes.get(i + 1)?)?;
        out.push((a << 2) | (b >> 4));
        if let Some(&c_raw) = bytes.get(i + 2) {
            let c = val(c_raw)?;
            out.push((b << 4) | (c >> 2));
            if let Some(&d_raw) = bytes.get(i + 3) {
                let d = val(d_raw)?;
                out.push((c << 6) | d);
            }
        }
        i += 4;
    }
    Some(out)
}

fn format_xml_pretty(raw: &str) -> String {
    let mut out = String::new();
    let mut indent = 0usize;
    let mut chars = raw.trim().chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::from('<');
            for c in chars.by_ref() {
                tag.push(c);
                if c == '>' {
                    break;
                }
            }
            let is_close = tag.starts_with("</");
            let is_self_close =
                tag.ends_with("/>") || tag.starts_with("<?") || tag.starts_with("<!");
            if is_close {
                indent = indent.saturating_sub(1);
            }
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&"  ".repeat(indent));
            out.push_str(&tag);
            if !is_close && !is_self_close {
                indent = indent.saturating_add(1);
            }
        } else {
            let mut text = String::from(ch);
            while let Some(&next) = chars.peek() {
                if next == '<' {
                    break;
                }
                text.push(chars.next().unwrap_or_default());
            }
            let t = text.trim();
            if !t.is_empty() {
                out.push_str(t);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_queries_roundtrip_persists_cleanly() {
        let dir = std::env::temp_dir().join(format!("kosh_sq_test_{}", Uuid::new_v4()));
        let q = SavedQuery {
            id: Uuid::new_v4(),
            name: "Active Users".to_string(),
            folder: "Production".to_string(),
            engine: EngineKind::PostgreSql,
            connection_id: None,
            sql: "SELECT id, email FROM users WHERE active = true;".to_string(),
            updated_at: "2026-12-09T11:30:00Z".to_string(),
        };
        let mut library = SavedQueries::open(&dir);
        library.save(q.clone()).unwrap();
        let mut loaded = SavedQueries::open(&dir);
        assert_eq!(loaded.entries, std::slice::from_ref(&q));
        let id = q.id;
        loaded
            .save(SavedQuery {
                sql: "SELECT '雪';".into(),
                ..q
            })
            .unwrap();
        assert_eq!(SavedQueries::open(&dir).entries[0].sql, "SELECT '雪';");
        loaded.remove(id).unwrap();
        assert!(SavedQueries::open(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_saves_and_deletes_leave_the_open_library_intact() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let mut library = SavedQueries::open(root.path());
        let original = SavedQuery {
            sql: "SELECT 1".into(),
            ..Default::default()
        };
        library.save(original.clone())?;
        // A directory at the destination reliably forces replacement to fail.
        let backup = root.path().join("backup.json");
        fs::rename(&library.path, &backup)?;
        fs::create_dir(&library.path)?;
        assert!(
            library
                .save(SavedQuery {
                    sql: "edit".into(),
                    ..original.clone()
                })
                .is_err()
        );
        assert!(library.save(SavedQuery::default()).is_err());
        assert!(library.remove(original.id).is_err());
        assert_eq!(library.entries, [original]);
        assert_eq!(fs::read_dir(root.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn malformed_library_is_never_replaced_by_an_empty_session() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let path = saved_queries_path(root.path());
        fs::write(&path, "[{")?;
        let mut library = SavedQueries::open(root.path());
        assert!(library.load_error.is_some());
        assert!(library.save(SavedQuery::default()).is_err());
        assert_eq!(fs::read_to_string(path)?, "[{");
        Ok(())
    }

    #[test]
    fn suggest_query_name_extracts_table_or_clause() {
        assert_eq!(
            suggest_query_name("SELECT * FROM \"public\".\"orders\" LIMIT 10;", "Tab #1"),
            "Query public.orders"
        );
        assert_eq!(suggest_query_name("  ", "SQL Tab #2"), "SQL Tab #2");
    }

    #[test]
    fn auto_format_detects_json_escaped_json_sql_and_jwt() {
        let json_res = auto_format_text(r#"{"a":1,"b":[2,3]}"#, AutoFormatMode::Auto);
        assert!(json_res.ok);
        assert_eq!(json_res.detected_label, "JSON");
        assert!(json_res.formatted.contains('\n'));

        let esc_res = auto_format_text(r#""{\"ok\":true,\"n\":4}""#, AutoFormatMode::Auto);
        assert!(esc_res.ok);
        assert_eq!(esc_res.detected_label, "Escaped JSON");
        assert!(esc_res.formatted.contains("\"ok\": true"));

        let sql_res = auto_format_text(
            "select id, name from users where id = 1",
            AutoFormatMode::Auto,
        );
        assert!(sql_res.ok);
        assert_eq!(sql_res.detected_label, "SQL");
        assert!(sql_res.formatted.contains("SELECT"));

        // {"alg":"HS256","typ":"JWT"}.{"sub":"42"}
        let jwt_res = auto_format_text(
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiI0MiJ9.sig",
            AutoFormatMode::Auto,
        );
        assert!(jwt_res.ok);
        assert_eq!(jwt_res.detected_label, "JWT");
        assert!(jwt_res.formatted.contains("\"sub\": \"42\""));
    }
}
