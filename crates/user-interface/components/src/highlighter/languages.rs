use gpui::SharedString;

use crate::highlighter::LanguageConfig;

/// Focused syntax highlighting languages for Kosh Database IDE.
/// Stripped of non-database language parsers to minimize native binary size, memory usage, and compile times.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, enum_iterator::Sequence)]
pub enum Language {
    Json,
    Plain,
    #[cfg(feature = "tree-sitter-languages")]
    Sql,
}

impl From<Language> for SharedString {
    fn from(language: Language) -> Self {
        language.name().into()
    }
}

impl Language {
    pub fn all() -> impl Iterator<Item = Self> {
        enum_iterator::all::<Language>()
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Plain => "text",
            Self::Json => "json",
            #[cfg(feature = "tree-sitter-languages")]
            Self::Sql => "sql",
        }
    }

    #[allow(unused)]
    pub fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "json" | "jsonc" | "bson" => Self::Json,
            #[cfg(feature = "tree-sitter-languages")]
            "sql" | "postgresql" | "postgres" | "mysql" | "sqlite" | "mssql" | "clickhouse"
            | "duckdb" => Self::Sql,
            _ => Self::Plain,
        }
    }

    #[allow(unused)]
    pub(super) fn injection_languages(&self) -> Vec<SharedString> {
        vec![]
    }

    /// Return the language info for the language: (language, highlights, injections, locals).
    pub(super) fn config(&self) -> LanguageConfig {
        let (language, query, injection, locals) = match self {
            Self::Plain => (tree_sitter_json::LANGUAGE, "", "", ""),
            Self::Json => (
                tree_sitter_json::LANGUAGE,
                include_str!("languages/json/highlights.scm"),
                "",
                "",
            ),
            #[cfg(feature = "tree-sitter-languages")]
            Self::Sql => (
                tree_sitter_sequel::LANGUAGE,
                include_str!("languages/sql/highlights.scm"),
                "",
                "",
            ),
        };

        let language = tree_sitter::Language::new(language);

        LanguageConfig::new(
            self.name(),
            language,
            self.injection_languages(),
            query,
            injection,
            locals,
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_language_name() {
        use super::*;

        assert_eq!(Language::Json.name(), "json");
        assert_eq!(Language::Plain.name(), "text");
        #[cfg(feature = "tree-sitter-languages")]
        {
            assert_eq!(Language::Sql.name(), "sql");
            assert_eq!(Language::from_str("postgresql"), Language::Sql);
            let hl = crate::highlighter::SyntaxHighlighter::new("sql");
            assert!(hl.is_empty());
        }
    }
}
