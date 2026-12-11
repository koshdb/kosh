use anyhow::Result;
use gpui::{AppContext as _, Context, Task, Window};
use ui_components::input::{CompletionProvider, InputState, Rope, RopeExt};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Documentation, Range, TextEdit,
};
use parking_lot::RwLock;
use std::sync::Arc;
use database_domain::{
    CatalogSnapshot, EngineKind, SuggestionKind, extract_identifier_prefix, suggest_completions,
};

#[derive(Clone)]
pub struct CompletionSnapshot {
    pub engine: EngineKind,
    pub catalog: Option<Arc<CatalogSnapshot>>,
    pub extra_snippets: Vec<(String, String, String)>,
}

impl Default for CompletionSnapshot {
    fn default() -> Self {
        Self {
            engine: EngineKind::Sqlite,
            catalog: None,
            extra_snippets: Vec::new(),
        }
    }
}

pub struct KoshCompletionProvider {
    pub snapshot: Arc<RwLock<CompletionSnapshot>>,
}

impl KoshCompletionProvider {
    pub fn new(snapshot: Arc<RwLock<CompletionSnapshot>>) -> Self {
        Self { snapshot }
    }
}

impl CompletionProvider for KoshCompletionProvider {
    fn completions(
        &self,
        rope: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut Context<InputState>,
    ) -> Task<Result<CompletionResponse>> {
        let full_text = rope.to_string();
        let safe_offset = offset.min(full_text.len());
        let prefix = extract_identifier_prefix(&full_text[..safe_offset]);
        let start_offset = safe_offset.saturating_sub(prefix.len());
        let start_pos = rope.offset_to_position(start_offset);
        let end_pos = rope.offset_to_position(safe_offset);
        let snap = self.snapshot.read().clone();

        cx.background_spawn(async move {
            let suggestions = suggest_completions(
                &snap.engine,
                snap.catalog.as_deref(),
                &full_text,
                safe_offset,
                &snap.extra_snippets,
            );

            let lsp_items: Vec<CompletionItem> = suggestions
                .into_iter()
                .map(|s| {
                    let kind = match s.kind {
                        SuggestionKind::Keyword => CompletionItemKind::KEYWORD,
                        SuggestionKind::Function => CompletionItemKind::FUNCTION,
                        SuggestionKind::Table => CompletionItemKind::CLASS,
                        SuggestionKind::View => CompletionItemKind::INTERFACE,
                        SuggestionKind::Column => CompletionItemKind::FIELD,
                        SuggestionKind::Routine => CompletionItemKind::METHOD,
                        SuggestionKind::Snippet => CompletionItemKind::SNIPPET,
                        SuggestionKind::Command => CompletionItemKind::OPERATOR,
                    };
                    CompletionItem {
                        label: s.label.clone(),
                        kind: Some(kind),
                        detail: Some(s.detail),
                        documentation: s.documentation.map(Documentation::String),
                        filter_text: Some(s.label),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: Range {
                                start: start_pos,
                                end: end_pos,
                            },
                            new_text: s.insert_text,
                        })),
                        ..Default::default()
                    }
                })
                .collect();

            Ok(CompletionResponse::Array(lsp_items))
        })
    }

    fn is_completion_trigger(
        &self,
        _offset: usize,
        new_text: &str,
        _cx: &mut Context<InputState>,
    ) -> bool {
        matches!(new_text, "." | " " | "\"" | "$" | "{" | ":" | "(")
            || new_text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    }
}
