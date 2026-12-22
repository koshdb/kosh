//! Only compress large text while a tab has no editor. The session format
//! stays plain JSON, and the live editor can compare changes without decoding.
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use std::{
    borrow::Cow,
    io::{Read, Write},
};

const MIN_SIZE: usize = 256 * 1024;

pub(super) struct TabText(Storage);

enum Storage {
    Plain(String),
    Compressed { bytes: Box<[u8]>, length: usize },
}

impl From<String> for TabText {
    fn from(text: String) -> Self {
        Self(Storage::Plain(text))
    }
}

impl TabText {
    pub fn compact(&mut self) {
        let Storage::Plain(text) = &self.0 else {
            return;
        };
        let length = text.len();
        if length < MIN_SIZE {
            return;
        }
        // Bound the output and skip inputs that save less than a quarter.
        let mut output = vec![0; length / 4 * 3];
        let mut encoder = ZlibEncoder::new(&mut output[..], Compression::fast());
        if encoder.write_all(text.as_bytes()).is_err() {
            return;
        }
        if let Ok(remaining) = encoder.finish() {
            let unused = remaining.len();
            output.truncate(output.len() - unused);
            self.0 = Storage::Compressed {
                bytes: output.into_boxed_slice(),
                length,
            };
        }
    }

    pub fn text(&self) -> Cow<'_, str> {
        match &self.0 {
            Storage::Plain(text) => Cow::Borrowed(text),
            Storage::Compressed { bytes, length } => {
                // Only compact() can create this immutable buffer. No external
                // bytes, saved files or package data reach this decoder.
                let mut text = String::with_capacity(*length);
                ZlibDecoder::new(&bytes[..])
                    .read_to_string(&mut text)
                    .expect("in-memory SQL must round trip");
                debug_assert_eq!(text.len(), *length);
                Cow::Owned(text)
            }
        }
    }

    pub fn expand(&mut self) {
        if let Cow::Owned(text) = self.text() {
            self.0 = Storage::Plain(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_text_preserves_large_unicode_drafts_and_expands_once() {
        let original = "SELECT '雪', '🎨';\r\n".repeat(50_000);
        let mut text = TabText::from(original.clone());
        text.compact();
        text.compact();
        assert!(matches!(&text.0, Storage::Compressed { bytes, .. } if bytes.len() < MIN_SIZE));
        assert_eq!(text.text(), original);
        text.expand();
        assert!(matches!(text.text(), Cow::Borrowed(_)));
        assert_eq!(text.text(), original);
    }

    #[test]
    fn compact_text_keeps_small_and_poorly_compressible_buffers_plain() {
        let mut seed = 0x12345678u32;
        let noise: String = (0..MIN_SIZE)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as u8 & 127) as char
            })
            .collect();
        for value in [String::new(), "a".repeat(MIN_SIZE - 1), noise] {
            let mut text = TabText::from(value.clone());
            text.compact();
            assert!(matches!(text.text(), Cow::Borrowed(_)));
            assert_eq!(text.text(), value);
        }
    }
}
