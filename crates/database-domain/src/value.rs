use compact_str::{CompactString, ToCompactString};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Compact cell representation optimized for low memory footprint and zero per-cell
/// String allocation for short strings (via `CompactString`, inline up to 24 bytes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    I64(i64),
    F64(f64),
    Decimal(CompactString),
    Text(CompactString),
    Bytes(Arc<[u8]>),
    DateTime(CompactString),
    Json(Arc<str>),
    Uuid([u8; 16]),
}

impl Value {
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn type_tag(&self) -> &'static str {
        match self {
            Value::Null => "NULL",
            Value::Bool(_) => "BOOL",
            Value::I64(_) => "INT",
            Value::F64(_) => "FLOAT",
            Value::Decimal(_) => "DECIMAL",
            Value::Text(_) => "TEXT",
            Value::Bytes(_) => "BLOB",
            Value::DateTime(_) => "TIMESTAMP",
            Value::Json(_) => "JSON",
            Value::Uuid(_) => "UUID",
        }
    }

    pub fn display_inline(&self, max_chars: usize) -> String {
        use std::borrow::Cow;
        let text: Cow<'_, str> = match self {
            Value::Text(s) | Value::Decimal(s) | Value::DateTime(s) => Cow::Borrowed(s),
            Value::Json(s) => Cow::Borrowed(s),
            _ => Cow::Owned(self.display_full()),
        };
        let mut chars = text.char_indices();
        if let Some((end, _)) = chars.nth(max_chars.saturating_sub(1))
            && (max_chars == 0 || chars.next().is_some())
        {
            return format!("{}…", &text[..end]);
        }
        text.into_owned()
    }

    pub fn display_full(&self) -> String {
        match self {
            Value::Null => "NULL".to_string(),
            Value::Bool(v) => if *v { "true" } else { "false" }.to_string(),
            Value::I64(v) => v.to_string(),
            Value::F64(v) => {
                if v.fract() == 0.0 && v.is_finite() {
                    format!("{v:.1}")
                } else {
                    v.to_string()
                }
            }
            Value::Decimal(s) | Value::Text(s) | Value::DateTime(s) => s.to_string(),
            Value::Bytes(bytes) => {
                if bytes.is_empty() {
                    "0x".to_string()
                } else {
                    let preview_len = bytes.len().min(16);
                    let mut hex = String::with_capacity(2 + preview_len * 2 + 12);
                    hex.push_str("0x");
                    for b in &bytes[..preview_len] {
                        use std::fmt::Write;
                        let _ = write!(&mut hex, "{b:02X}");
                    }
                    if bytes.len() > preview_len {
                        use std::fmt::Write;
                        let _ = write!(&mut hex, " ({} B)", bytes.len());
                    }
                    hex
                }
            }
            Value::Json(j) => j.to_string(),
            Value::Uuid(raw) => Uuid::from_bytes(*raw).to_string(),
        }
    }

    pub fn as_edit_string(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Json(j) => {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(j)
                    && let Ok(pretty) = serde_json::to_string_pretty(&parsed)
                {
                    return pretty;
                }
                j.to_string()
            }
            _ => self.display_full(),
        }
    }

    /// Parses user text input back into a typed `Value` using the column's original hint.
    pub fn parse_edited(input: &str, original: &Value, declared_type: &str) -> Self {
        let trimmed = input.trim();
        if trimmed.eq_ignore_ascii_case("NULL") && !matches!(original, Value::Text(_)) {
            return Value::Null;
        }
        let upper = declared_type.to_ascii_uppercase();
        if matches!(original, Value::Bool(_)) || upper.contains("BOOL") {
            match trimmed.to_ascii_lowercase().as_str() {
                "true" | "1" | "t" | "yes" => return Value::Bool(true),
                "false" | "0" | "f" | "no" => return Value::Bool(false),
                _ => {}
            }
        }
        if (matches!(original, Value::I64(_))
            || upper.contains("INT")
            || upper.contains("SERIAL"))
            && let Ok(n) = trimmed.parse::<i64>()
        {
            return Value::I64(n);
        }
        if (matches!(original, Value::F64(_))
            || upper.contains("FLOAT")
            || upper.contains("DOUBLE")
            || upper.contains("REAL"))
            && let Ok(f) = trimmed.parse::<f64>()
        {
            return Value::F64(f);
        }
        if (matches!(original, Value::Decimal(_))
            || upper.contains("DEC")
            || upper.contains("NUM"))
            && !trimmed.is_empty()
        {
            return Value::Decimal(trimmed.to_compact_string());
        }
        if (matches!(original, Value::Uuid(_)) || upper.contains("UUID"))
            && let Ok(u) = Uuid::parse_str(trimmed)
        {
            return Value::Uuid(*u.as_bytes());
        }
        if matches!(original, Value::Json(_)) || upper.contains("JSON") {
            return Value::Json(Arc::from(input));
        }
        if matches!(original, Value::DateTime(_))
            || upper.contains("TIME")
            || upper.contains("DATE")
        {
            return Value::DateTime(trimmed.to_compact_string());
        }
        Value::Text(input.to_compact_string())
    }

    /// Compares two cell values for edit equivalence (handles compact vs pretty JSON, NaN/float, etc.).
    pub fn semantically_eq(&self, other: &Value) -> bool {
        if self == other {
            return true;
        }
        match (self, other) {
            (Value::F64(a), Value::F64(b)) => {
                (a.is_nan() && b.is_nan()) || (*a - *b).abs() <= 1e-12 * a.abs().max(b.abs()).max(1.0)
            }
            (Value::Json(a), Value::Json(b)) => {
                if let (Ok(ja), Ok(jb)) = (
                    serde_json::from_str::<serde_json::Value>(a),
                    serde_json::from_str::<serde_json::Value>(b),
                ) {
                    ja == jb
                } else {
                    a.trim() == b.trim()
                }
            }
            (Value::DateTime(a), Value::DateTime(b)) => a.trim() == b.trim(),
            _ => false,
        }
    }

    pub fn to_sql_literal(&self) -> String {
        match self {
            Value::Null => "NULL".to_string(),
            Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Value::I64(n) => n.to_string(),
            Value::F64(f) => {
                if f.is_finite() {
                    f.to_string()
                } else {
                    "NULL".to_string()
                }
            }
            Value::Decimal(d) => d.to_string(),
            Value::Text(t) | Value::DateTime(t) => format!("'{}'", t.replace('\'', "''")),
            Value::Json(j) => format!("'{}'", j.replace('\'', "''")),
            Value::Uuid(u) => format!("'{}'", Uuid::from_bytes(*u)),
            Value::Bytes(bytes) => {
                let mut s = String::with_capacity(bytes.len() * 2 + 4);
                s.push_str("X'");
                for b in bytes.iter() {
                    use std::fmt::Write;
                    let _ = write!(&mut s, "{b:02X}");
                }
                s.push('\'');
                s
            }
        }
    }

    pub fn approx_heap_bytes(&self) -> usize {
        match self {
            Value::Null | Value::Bool(_) | Value::I64(_) | Value::F64(_) | Value::Uuid(_) => 0,
            Value::Decimal(s) | Value::Text(s) | Value::DateTime(s) => {
                if s.is_heap_allocated() {
                    s.len()
                } else {
                    0
                }
            }
            Value::Bytes(b) => b.len(),
            Value::Json(j) => j.len(),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_full())
    }
}
