use database_domain::{GridData, PREVIEW_BYTES, PreviewBudget, Value};
use rusqlite::{Statement, types::ValueRef};
use serde::{Deserialize, Deserializer, de};
use std::sync::Arc;

pub(super) fn read(
    mut stmt: Statement<'_>,
    limit: usize,
) -> rusqlite::Result<(GridData, PreviewBudget, bool)> {
    let width = stmt.column_count();
    let mut grid = GridData::with_capacity(width, limit.min(1024));
    let mut budget = PreviewBudget::default();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        // The extra row only signals that another page exists.
        if grid.row_count >= limit {
            return Ok((grid, budget, true));
        }

        // Check the entire borrowed row before copying even its first payload.
        let mut heap = 0usize;
        for i in 0..width {
            heap = heap.saturating_add(payload_bytes(row.get_ref(i)?));
            if heap > PREVIEW_BYTES {
                break;
            }
        }
        if !budget.preflight(&grid, heap) {
            break;
        }
        let mut values = Vec::with_capacity(width);
        for i in 0..width {
            values.push(decode(row.get_ref(i)?));
        }
        if !budget.push(&mut grid, values) {
            break;
        }
    }
    Ok((grid, budget, false))
}

// Text may expand when invalid UTF-8 is replaced. Count it without building a
// String. Only the current row conservatively includes short, inline text.
fn payload_bytes(value: ValueRef<'_>) -> usize {
    match value {
        ValueRef::Blob(b) => b.len(),
        ValueRef::Text(b) if b.len() > PREVIEW_BYTES => b.len(),
        ValueRef::Text(b) => b
            .utf8_chunks()
            .map(|chunk| {
                chunk.valid().len()
                    + if chunk.invalid().is_empty() {
                        0
                    } else {
                        char::REPLACEMENT_CHARACTER.len_utf8()
                    }
            })
            .sum(),
        _ => 0,
    }
}

fn decode(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::I64(i),
        ValueRef::Real(f) => Value::F64(f),
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            let trimmed = text.trim();
            if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                && serde_json::from_str::<JsonCheck>(trimmed).is_ok()
            {
                return Value::Json(Arc::from(text.as_ref()));
            }
            Value::Text(text.into())
        }
        ValueRef::Blob(b) => Value::Bytes(Arc::from(b)),
    }
}

// Validate nested values without allocating a second copy as a JSON tree.
// IgnoredAny skips checks for invalid surrogate pairs and out-of-range numbers.
struct JsonCheck;

impl<'de> Deserialize<'de> for JsonCheck {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self)
    }
}

impl<'de> de::Visitor<'de> for JsonCheck {
    type Value = Self;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut values: A) -> Result<Self, A::Error> {
        while values.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut values: A) -> Result<Self, A::Error> {
        while values.next_entry::<Self, Self>()?.is_some() {}
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_text_size_includes_utf8_replacement_characters() {
        for bytes in [
            b"a\xffz".as_slice(),
            b"\xef\xbf",
            b"\xf0\x80\xfe",
            "🧭".as_bytes(),
        ] {
            assert_eq!(
                payload_bytes(ValueRef::Text(bytes)),
                String::from_utf8_lossy(bytes).len()
            );
        }
        let invalid = vec![0xff; PREVIEW_BYTES / 3 + 1];
        assert!(payload_bytes(ValueRef::Text(&invalid)) > PREVIEW_BYTES);
    }

    #[test]
    fn json_detection_preserves_original_text_and_strict_parser_rules() {
        for text in [
            r#" {"key":[true,false,123,-1,0.2,null,{"\u0041":"\ud834\udd1e"}]} "#,
            r#"["\ud800"]"#,
            "[1e400]",
            "{bad}",
            "[1,]",
            "[] []",
            &format!("{}{}", "[".repeat(140), "]".repeat(140)),
        ] {
            let valid = serde_json::from_str::<serde_json::Value>(text).is_ok();
            let value = decode(ValueRef::Text(text.as_bytes()));
            assert_eq!(matches!(value, Value::Json(_)), valid, "{text}");
            assert_eq!(value.display_full(), text);
        }
        assert_eq!(decode(ValueRef::Text(b"123")), Value::Text("123".into()));
    }
}
