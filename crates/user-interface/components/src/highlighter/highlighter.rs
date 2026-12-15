use crate::highlighter::{HighlightTheme, LanguageRegistry};
use crate::input::RopeExt;

use anyhow::{anyhow, Context, Result};
use gpui::{HighlightStyle, SharedString};

use ropey::{ChunkCursor, Rope};
use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
    sync::{Arc, LazyLock, Mutex},
};
use sum_tree::Bias;
use tree_sitter::{
    InputEdit, Node, Parser, Query, QueryCursor, QueryMatch, StreamingIterator, Tree,
};

#[derive(Debug)]
#[allow(dead_code)]
struct CompiledHighlightQueries {
    language: SharedString,
    query: Option<Query>,
    injection_queries: HashMap<SharedString, Query>,
    locals_pattern_index: usize,
    highlights_pattern_index: usize,
    non_local_variable_patterns: Vec<bool>,
    injection_content_capture_index: Option<u32>,
    injection_language_capture_index: Option<u32>,
    local_scope_capture_index: Option<u32>,
    local_def_capture_index: Option<u32>,
    local_def_value_capture_index: Option<u32>,
    local_ref_capture_index: Option<u32>,
}

static COMPILED_HIGHLIGHT_CACHE: LazyLock<
    Mutex<HashMap<(SharedString, usize, usize), Arc<CompiledHighlightQueries>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A syntax highlighter that supports incremental parsing, multiline text,
/// and caching of highlight results.
#[allow(unused)]
pub struct SyntaxHighlighter {
    language: SharedString,
    compiled: Arc<CompiledHighlightQueries>,

    /// The last parsed source text.
    text: Rope,
    parser: Parser,
    /// The last parsed tree.
    tree: Option<Tree>,
}

struct TextProvider<'a>(&'a Rope);
struct ByteChunks<'a> {
    cursor: ChunkCursor<'a>,
    end: usize,
}
impl<'a> tree_sitter::TextProvider<&'a [u8]> for TextProvider<'a> {
    type I = ByteChunks<'a>;

    fn text(&mut self, node: tree_sitter::Node) -> Self::I {
        let range = node.byte_range();
        let cursor = self.0.chunk_cursor_at(range.start);

        ByteChunks {
            cursor,
            end: range.end,
        }
    }
}

impl<'a> Iterator for ByteChunks<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        let cursor = &mut self.cursor;
        let end = self.end;

        if cursor.next() && cursor.byte_offset() < end {
            Some(cursor.chunk().as_bytes())
        } else {
            None
        }
    }
}

#[derive(Debug, Default, Clone)]
struct HighlightSummary {
    count: usize,
    start: usize,
    end: usize,
    min_start: usize,
    max_end: usize,
}

/// The highlight item, the range is offset of the token in the tree.
#[derive(Debug, Default, Clone)]
struct HighlightItem {
    /// The byte range of the highlight in the text.
    range: Range<usize>,
    /// The highlight name, like `function`, `string`, `comment`, etc.
    name: SharedString,
}

impl HighlightItem {
    pub fn new(range: Range<usize>, name: impl Into<SharedString>) -> Self {
        Self {
            range,
            name: name.into(),
        }
    }
}

impl sum_tree::Item for HighlightItem {
    type Summary = HighlightSummary;
    fn summary(&self, _cx: &()) -> Self::Summary {
        HighlightSummary {
            count: 1,
            start: self.range.start,
            end: self.range.end,
            min_start: self.range.start,
            max_end: self.range.end,
        }
    }
}

impl sum_tree::Summary for HighlightSummary {
    type Context<'a> = &'a ();
    fn zero(_: Self::Context<'_>) -> Self {
        HighlightSummary {
            count: 0,
            start: usize::MIN,
            end: usize::MAX,
            min_start: usize::MAX,
            max_end: usize::MIN,
        }
    }

    fn add_summary(&mut self, other: &Self, _: Self::Context<'_>) {
        self.min_start = self.min_start.min(other.min_start);
        self.max_end = self.max_end.max(other.max_end);
        self.start = other.start;
        self.end = other.end;
        self.count += other.count;
    }
}

impl<'a> sum_tree::Dimension<'a, HighlightSummary> for usize {
    fn zero(_: &()) -> Self {
        0
    }

    fn add_summary(&mut self, _: &'a HighlightSummary, _: &()) {}
}

impl<'a> sum_tree::Dimension<'a, HighlightSummary> for Range<usize> {
    fn zero(_: &()) -> Self {
        Default::default()
    }

    fn add_summary(&mut self, summary: &'a HighlightSummary, _: &()) {
        self.start = summary.start;
        self.end = summary.end;
    }
}

impl SyntaxHighlighter {
    /// Create a new SyntaxHighlighter for HTML.
    pub fn new(lang: &str) -> Self {
        match Self::build_combined_injections_query(lang) {
            Ok(result) => result,
            Err(err) => {
                tracing::warn!(
                    "SyntaxHighlighter init failed, fallback to use `text`, {}",
                    err
                );
                Self::build_combined_injections_query("text").unwrap()
            }
        }
    }

    /// Build the combined injections query for the given language.
    ///
    /// https://github.com/tree-sitter/tree-sitter/blob/v0.25.5/highlight/src/lib.rs#L336
    fn build_combined_injections_query(lang: &str) -> Result<Self> {
        let Some(config) = LanguageRegistry::singleton().language(lang) else {
            return Err(anyhow!(
                "language {:?} is not registered in `LanguageRegistry`",
                lang
            ));
        };

        let mut parser = Parser::new();
        parser
            .set_language(&config.language)
            .context("parse set_language")?;

        let cache_key = (
            config.name.clone(),
            config.highlights.len(),
            config.injections.len() + config.locals.len(),
        );
        if let Ok(guard) = COMPILED_HIGHLIGHT_CACHE.lock()
            && let Some(compiled) = guard.get(&cache_key)
        {
            return Ok(Self {
                language: config.name.clone(),
                compiled: compiled.clone(),
                text: Rope::new(),
                parser,
                tree: None,
            });
        }

        // SQL uses zero-alloc AST leaf/parent highlighting directly on the Tree-sitter parse tree,
        // avoiding `ts_query_new` compiling a >4 MB symbol-analysis matrix against the 1,000+ SQL symbols.
        if config.name.as_ref() == "sql" {
            let compiled = Arc::new(CompiledHighlightQueries {
                language: config.name.clone(),
                query: None,
                injection_queries: HashMap::new(),
                locals_pattern_index: 0,
                highlights_pattern_index: 0,
                non_local_variable_patterns: Vec::new(),
                injection_content_capture_index: None,
                injection_language_capture_index: None,
                local_scope_capture_index: None,
                local_def_capture_index: None,
                local_def_value_capture_index: None,
                local_ref_capture_index: None,
            });
            if let Ok(mut guard) = COMPILED_HIGHLIGHT_CACHE.lock() {
                guard.insert(cache_key, compiled.clone());
            }
            return Ok(Self {
                language: config.name.clone(),
                compiled,
                text: Rope::new(),
                parser,
                tree: None,
            });
        }

        // Concatenate the query strings, keeping track of the start offset of each section.
        let mut query_source = String::new();
        query_source.push_str(&config.injections);
        let locals_query_offset = query_source.len();
        query_source.push_str(&config.locals);
        let highlights_query_offset = query_source.len();
        query_source.push_str(&config.highlights);

        // Construct a single query by concatenating the three query strings, but record the
        // range of pattern indices that belong to each individual string.
        let query = Query::new(&config.language, &query_source).context("new query")?;

        let mut locals_pattern_index = 0;
        let mut highlights_pattern_index = 0;
        for i in 0..(query.pattern_count()) {
            let pattern_offset = query.start_byte_for_pattern(i);
            if pattern_offset < highlights_query_offset {
                if pattern_offset < highlights_query_offset {
                    highlights_pattern_index += 1;
                }
                if pattern_offset < locals_query_offset {
                    locals_pattern_index += 1;
                }
            }
        }

        // Find all of the highlighting patterns that are disabled for nodes that
        // have been identified as local variables.
        let non_local_variable_patterns = (0..query.pattern_count())
            .map(|i| {
                query
                    .property_predicates(i)
                    .iter()
                    .any(|(prop, positive)| !*positive && prop.key.as_ref() == "local")
            })
            .collect();

        // Store the numeric ids for all of the special captures.
        let mut injection_content_capture_index = None;
        let mut injection_language_capture_index = None;
        let mut local_def_capture_index = None;
        let mut local_def_value_capture_index = None;
        let mut local_ref_capture_index = None;
        let mut local_scope_capture_index = None;
        for (i, name) in query.capture_names().iter().enumerate() {
            let i = Some(i as u32);
            match *name {
                "injection.content" => injection_content_capture_index = i,
                "injection.language" => injection_language_capture_index = i,
                "local.definition" => local_def_capture_index = i,
                "local.definition-value" => local_def_value_capture_index = i,
                "local.reference" => local_ref_capture_index = i,
                "local.scope" => local_scope_capture_index = i,
                _ => {}
            }
        }

        let mut injection_queries = HashMap::new();
        for inj_language in config.injection_languages.iter() {
            if let Some(inj_config) = LanguageRegistry::singleton().language(inj_language) {
                match Query::new(&inj_config.language, &inj_config.highlights) {
                    Ok(q) => {
                        injection_queries.insert(inj_config.name.clone(), q);
                    }
                    Err(e) => {
                        tracing::error!(
                            "failed to build injection query for {:?}: {:?}",
                            inj_config.name,
                            e
                        );
                    }
                }
            }
        }

        let compiled = Arc::new(CompiledHighlightQueries {
            language: config.name.clone(),
            query: Some(query),
            injection_queries,
            locals_pattern_index,
            highlights_pattern_index,
            non_local_variable_patterns,
            injection_content_capture_index,
            injection_language_capture_index,
            local_scope_capture_index,
            local_def_capture_index,
            local_def_value_capture_index,
            local_ref_capture_index,
        });
        if let Ok(mut guard) = COMPILED_HIGHLIGHT_CACHE.lock() {
            guard.insert(cache_key, compiled.clone());
        }

        Ok(Self {
            language: config.name.clone(),
            compiled,
            text: Rope::new(),
            parser,
            tree: None,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.text.len() == 0
    }

    /// Highlight the given text, returning a map from byte ranges to highlight captures.
    ///
    /// Uses incremental parsing by `edit` to efficiently update the highlighter's state.
    pub fn update(&mut self, edit: Option<InputEdit>, text: &Rope) {
        if self.text.eq(text) && self.tree.is_some() {
            return;
        }

        const INCREMENTAL_THRESHOLD_BYTES: usize = 64 * 1024;
        let can_use_incremental = edit.is_some()
            && self.tree.is_some()
            && self.text.len() > INCREMENTAL_THRESHOLD_BYTES
            && edit.as_ref().is_some_and(|e| {
                e.start_byte <= e.old_end_byte && e.old_end_byte <= self.text.len()
            });

        let new_tree = if can_use_incremental {
            let mut old_tree = self.tree.take().expect("checked is_some");
            if let Some(edit) = edit {
                old_tree.edit(&edit);
            }
            self.parser
                .parse_with_options(
                    &mut move |offset, _| {
                        if offset >= text.len() {
                            ""
                        } else {
                            let (chunk, chunk_byte_ix) = text.chunk(offset);
                            &chunk[offset - chunk_byte_ix..]
                        }
                    },
                    Some(&old_tree),
                    None,
                )
                .or_else(|| {
                    self.parser.parse_with_options(
                        &mut move |offset, _| {
                            if offset >= text.len() {
                                ""
                            } else {
                                let (chunk, chunk_byte_ix) = text.chunk(offset);
                                &chunk[offset - chunk_byte_ix..]
                            }
                        },
                        None,
                        None,
                    )
                })
        } else {
            self.parser.parse_with_options(
                &mut move |offset, _| {
                    if offset >= text.len() {
                        ""
                    } else {
                        let (chunk, chunk_byte_ix) = text.chunk(offset);
                        &chunk[offset - chunk_byte_ix..]
                    }
                },
                None,
                None,
            )
        };

        let Some(new_tree) = new_tree else {
            return;
        };

        self.tree = Some(new_tree);
        self.text = text.clone();
    }

    /// Match the visible ranges of nodes in the Tree for highlighting.
    fn match_styles(&self, range: Range<usize>) -> Vec<HighlightItem> {
        let mut highlights = vec![];
        let Some(tree) = &self.tree else {
            return highlights;
        };

        let root_node = tree.root_node();

        if self.language == "sql" {
            collect_sql_ast_highlights(root_node, &self.text, &range, &mut highlights);
            return highlights;
        }

        let Some(query) = &self.compiled.query else {
            return highlights;
        };

        let source = &self.text;
        let query_range = range.clone();
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(query_range);
        let mut matches = cursor.matches(query, root_node, TextProvider(source));

        while let Some(query_match) = matches.next() {
            // Ref:
            // https://github.com/tree-sitter/tree-sitter/blob/460118b4c82318b083b4d527c9c750426730f9c0/highlight/src/lib.rs#L556
            if let (Some(language_name), Some(content_node), _) =
                self.injection_for_match(None, query, query_match)
            {
                let styles = self.handle_injection(&language_name, content_node);
                for (node_range, highlight_name) in styles {
                    highlights.push(HighlightItem::new(node_range.clone(), highlight_name));
                }

                continue;
            }

            for cap in query_match.captures {
                let node = cap.node;

                let Some(highlight_name) = query.capture_names().get(cap.index as usize) else {
                    continue;
                };

                let node_range: Range<usize> = node.start_byte()..node.end_byte();
                let highlight_name = SharedString::from(highlight_name.to_string());

                // Merge near range and same highlight name
                let last_item = highlights.last();
                let last_range = last_item.map(|item| &item.range).unwrap_or(&(0..0));
                let last_highlight_name = last_item.map(|item| item.name.clone());

                if last_range.end <= node_range.start
                    && last_highlight_name.as_ref() == Some(&highlight_name)
                {
                    highlights.push(HighlightItem::new(
                        last_range.start..node_range.end,
                        highlight_name.clone(),
                    ));
                } else if last_range == &node_range {
                    // case:
                    // last_range: 213..220, last_highlight_name: Some("property")
                    // last_range: 213..220, last_highlight_name: Some("string")
                    highlights.push(HighlightItem::new(
                        node_range,
                        last_highlight_name.unwrap_or(highlight_name),
                    ));
                } else {
                    highlights.push(HighlightItem::new(node_range, highlight_name.clone()));
                }
            }
        }

        // DO NOT REMOVE THIS PRINT, it's useful for debugging
        // for item in highlights {
        //     println!("item: {:?}", item);
        // }

        highlights
    }

    /// TODO: Use incremental parsing to handle the injection.
    fn handle_injection(
        &self,
        injection_language: &str,
        node: Node,
    ) -> Vec<(Range<usize>, String)> {
        // Ensure byte offsets are on char boundaries for UTF-8 safety
        let start_offset = self.text.clip_offset(node.start_byte(), Bias::Left);
        let end_offset = self.text.clip_offset(node.end_byte(), Bias::Right);

        let mut cache = vec![];
        let Some(query) = &self.compiled.injection_queries.get(injection_language) else {
            return cache;
        };

        let content = self.text.slice(start_offset..end_offset);
        if content.len() == 0 {
            return cache;
        };
        // FIXME: Avoid to_string.
        let content = content.to_string();

        let Some(config) = LanguageRegistry::singleton().language(injection_language) else {
            return cache;
        };
        let mut parser = Parser::new();
        if parser.set_language(&config.language).is_err() {
            return cache;
        }

        let source = content.as_bytes();
        let Some(tree) = parser.parse(source, None) else {
            return cache;
        };

        let mut query_cursor = QueryCursor::new();
        let mut matches = query_cursor.matches(query, tree.root_node(), source);

        let mut last_end = start_offset;
        while let Some(m) = matches.next() {
            for cap in m.captures {
                let cap_node = cap.node;

                let node_range: Range<usize> =
                    start_offset + cap_node.start_byte()..start_offset + cap_node.end_byte();

                if node_range.start < last_end {
                    continue;
                }
                if node_range.end > end_offset {
                    break;
                }

                if let Some(highlight_name) = query.capture_names().get(cap.index as usize) {
                    last_end = node_range.end;
                    cache.push((node_range, highlight_name.to_string()));
                }
            }
        }

        cache
    }

    /// Ref:
    /// https://github.com/tree-sitter/tree-sitter/blob/v0.25.5/highlight/src/lib.rs#L1229
    ///
    /// Returns:
    /// - `language_name`: The language name of the injection.
    /// - `content_node`: The content node of the injection.
    /// - `include_children`: Whether to include the children of the content node.
    fn injection_for_match<'a>(
        &self,
        parent_name: Option<SharedString>,
        query: &'a Query,
        query_match: &QueryMatch<'a, 'a>,
    ) -> (Option<SharedString>, Option<Node<'a>>, bool) {
        let content_capture_index = self.compiled.injection_content_capture_index;
        // let language_capture_index = self.injection_language_capture_index;

        let mut language_name: Option<SharedString> = None;
        let mut content_node = None;

        for capture in query_match.captures {
            let index = Some(capture.index);
            if index == content_capture_index {
                content_node = Some(capture.node);
            }
        }

        let mut include_children = false;
        for prop in query.property_settings(query_match.pattern_index) {
            match prop.key.as_ref() {
                // In addition to specifying the language name via the text of a
                // captured node, it can also be hard-coded via a `#set!` predicate
                // that sets the injection.language key.
                "injection.language" => {
                    if language_name.is_none() {
                        language_name = prop
                            .value
                            .as_ref()
                            .map(std::convert::AsRef::as_ref)
                            .map(ToString::to_string)
                            .map(SharedString::from);
                    }
                }

                // Setting the `injection.self` key can be used to specify that the
                // language name should be the same as the language of the current
                // layer.
                "injection.self" => {
                    if language_name.is_none() {
                        language_name = Some(self.language.clone());
                    }
                }

                // Setting the `injection.parent` key can be used to specify that
                // the language name should be the same as the language of the
                // parent layer
                "injection.parent" => {
                    if language_name.is_none() {
                        language_name = parent_name.clone();
                    }
                }

                // By default, injections do not include the *children* of an
                // `injection.content` node - only the ranges that belong to the
                // node itself. This can be changed using a `#set!` predicate that
                // sets the `injection.include-children` key.
                "injection.include-children" => include_children = true,
                _ => {}
            }
        }

        (language_name, content_node, include_children)
    }

    /// Returns the syntax highlight styles for a range of text.
    ///
    /// The argument `range` is the range of bytes in the text to highlight.
    ///
    /// Returns a vector of tuples where each tuple contains:
    /// - A byte range relative to the text
    /// - The corresponding highlight style for that range
    ///
    /// # Example
    ///
    /// ```no_run
    /// use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
    /// use ropey::Rope;
    ///
    /// let code = "fn main() {\n    println!(\"Hello\");\n}";
    /// let rope = Rope::from_str(code);
    /// let mut highlighter = SyntaxHighlighter::new("rust");
    /// highlighter.update(None, &rope);
    ///
    /// let theme = HighlightTheme::default_dark();
    /// let range = 0..code.len();
    /// let styles = highlighter.styles(&range, &theme);
    /// ```
    pub fn styles(
        &self,
        range: &Range<usize>,
        theme: &HighlightTheme,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut styles = vec![];
        let start_offset = range.start;

        let highlights = self.match_styles(range.clone());

        // let mut iter_count = 0;
        for item in highlights {
            // iter_count += 1;
            let node_range = &item.range;
            let name = &item.name;

            // Avoid start larger than end
            let mut node_range = node_range.start.max(range.start)..node_range.end.min(range.end);
            if node_range.start > node_range.end {
                node_range.end = node_range.start;
            }

            styles.push((node_range, theme.style(name.as_ref()).unwrap_or_default()));
        }

        // If the matched styles is empty, return a default range.
        if styles.is_empty() {
            return vec![(start_offset..range.end, HighlightStyle::default())];
        }

        

        // NOTE: DO NOT remove this comment, it is used for debugging.
        // for style in &styles {
        //     println!("---- style: {:?} - {:?}", style.0, style.1.color);
        // }
        // println!("--------------------------------");

        unique_styles(range, styles)
    }
}

/// To merge intersection ranges, let the subsequent range cover
/// the previous overlapping range and split the previous range.
///
/// From:
///
/// AA
///   BBB
///    CCCCC
///      DD
///         EEEE
///
/// To:
///
/// AABCCDDCEEEE
/// Classify SQL keyword AST leaves in O(visible nodes) without compiling a
/// multi-hundred-branch Tree-sitter alternation table.
fn sql_keyword_highlight_name(kind: &str) -> SharedString {
    match kind {
        "keyword_true" | "keyword_false" => SharedString::new_static("boolean"),
        "keyword_gist" | "keyword_btree" | "keyword_hash" | "keyword_spgist" | "keyword_gin"
        | "keyword_brin" | "keyword_array" | "keyword_object_id" | "keyword_cast" => {
            SharedString::new_static("function.call")
        }
        "keyword_case" | "keyword_when" | "keyword_then" | "keyword_else" => {
            SharedString::new_static("conditional")
        }
        "keyword_in" | "keyword_and" | "keyword_or" | "keyword_not" | "keyword_by"
        | "keyword_on" | "keyword_do" | "keyword_union" | "keyword_except"
        | "keyword_intersect" => SharedString::new_static("keyword.operator"),
        "keyword_int" | "keyword_null" | "keyword_boolean" | "keyword_binary"
        | "keyword_varbinary" | "keyword_image" | "keyword_bit" | "keyword_inet"
        | "keyword_character" | "keyword_smallserial" | "keyword_serial" | "keyword_bigserial"
        | "keyword_smallint" | "keyword_mediumint" | "keyword_bigint" | "keyword_tinyint"
        | "keyword_decimal" | "keyword_float" | "keyword_double" | "keyword_numeric"
        | "keyword_real" | "keyword_money" | "keyword_smallmoney" | "keyword_char"
        | "keyword_nchar" | "keyword_varchar" | "keyword_nvarchar" | "keyword_varying"
        | "keyword_text" | "keyword_string" | "keyword_uuid" | "keyword_json"
        | "keyword_jsonb" | "keyword_xml" | "keyword_bytea" | "keyword_enum"
        | "keyword_date" | "keyword_datetime" | "keyword_time" | "keyword_datetime2"
        | "keyword_datetimeoffset" | "keyword_smalldatetime" | "keyword_timestamp"
        | "keyword_timestamptz" | "keyword_geometry" | "keyword_geography" | "keyword_box2d"
        | "keyword_box3d" | "keyword_interval" => SharedString::new_static("type.builtin"),
        "keyword_materialized"
        | "keyword_recursive"
        | "keyword_temp"
        | "keyword_temporary"
        | "keyword_unlogged"
        | "keyword_external"
        | "keyword_parquet"
        | "keyword_csv"
        | "keyword_rcfile"
        | "keyword_textfile"
        | "keyword_orc"
        | "keyword_avro"
        | "keyword_jsonfile"
        | "keyword_sequencefile"
        | "keyword_volatile" => SharedString::new_static("storageclass"),
        "keyword_restrict" | "keyword_unbounded" | "keyword_unique" | "keyword_cascade"
        | "keyword_delayed" | "keyword_high_priority" | "keyword_low_priority"
        | "keyword_ignore" | "keyword_respect" | "keyword_nothing" | "keyword_check"
        | "keyword_option" | "keyword_local" | "keyword_cascaded" | "keyword_wait"
        | "keyword_nowait" | "keyword_metadata" | "keyword_incremental" | "keyword_bin_pack"
        | "keyword_noscan" | "keyword_stats" | "keyword_statistics" | "keyword_maxvalue"
        | "keyword_minvalue" => SharedString::new_static("type.qualifier"),
        "keyword_asc"
        | "keyword_desc"
        | "keyword_terminated"
        | "keyword_escaped"
        | "keyword_unsigned"
        | "keyword_nulls"
        | "keyword_last"
        | "keyword_delimited"
        | "keyword_replication"
        | "keyword_auto_increment"
        | "keyword_default"
        | "keyword_collate"
        | "keyword_concurrently"
        | "keyword_engine"
        | "keyword_always"
        | "keyword_generated"
        | "keyword_preceding"
        | "keyword_following"
        | "keyword_first"
        | "keyword_current_timestamp"
        | "keyword_immutable"
        | "keyword_atomic"
        | "keyword_parallel"
        | "keyword_leakproof"
        | "keyword_safe"
        | "keyword_cost"
        | "keyword_strict" => SharedString::new_static("attribute"),
        _ => SharedString::new_static("keyword"),
    }
}

fn classify_sql_literal(text: &Rope, start: usize, end: usize) -> SharedString {
    let slice = text.slice(start..end);
    let mut chars = slice.chars().peekable();
    if matches!(chars.peek(), Some('+' | '-')) {
        chars.next();
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    for ch in chars {
        if ch.is_ascii_digit() {
            saw_digit = true;
        } else if ch == '.' && !saw_dot {
            saw_dot = true;
        } else {
            return SharedString::new_static("string");
        }
    }
    if saw_dot && saw_digit {
        SharedString::new_static("float")
    } else if saw_digit {
        SharedString::new_static("number")
    } else {
        SharedString::new_static("string")
    }
}

fn sql_fallback_token_tag(text: &Rope, start: usize, end: usize, in_error: bool) -> Option<SharedString> {
    if start >= end || end > text.len() {
        return None;
    }
    let slice = text.slice(start..end).to_string();
    let trimmed = slice.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('\'') {
        return Some(SharedString::new_static("string"));
    }
    if trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("false") {
        return Some(SharedString::new_static("boolean"));
    }
    if trimmed.eq_ignore_ascii_case("and")
        || trimmed.eq_ignore_ascii_case("or")
        || trimmed.eq_ignore_ascii_case("not")
        || trimmed.eq_ignore_ascii_case("in")
        || trimmed.eq_ignore_ascii_case("is")
        || trimmed.eq_ignore_ascii_case("like")
        || trimmed.eq_ignore_ascii_case("ilike")
        || trimmed.eq_ignore_ascii_case("between")
        || trimmed.eq_ignore_ascii_case("union")
        || trimmed.eq_ignore_ascii_case("except")
        || trimmed.eq_ignore_ascii_case("intersect")
    {
        return Some(SharedString::new_static("keyword.operator"));
    }
    if trimmed.eq_ignore_ascii_case("case")
        || trimmed.eq_ignore_ascii_case("when")
        || trimmed.eq_ignore_ascii_case("then")
        || trimmed.eq_ignore_ascii_case("else")
        || trimmed.eq_ignore_ascii_case("end")
    {
        return Some(SharedString::new_static("conditional"));
    }
    if trimmed.eq_ignore_ascii_case("null")
        || trimmed.eq_ignore_ascii_case("int")
        || trimmed.eq_ignore_ascii_case("integer")
        || trimmed.eq_ignore_ascii_case("bigint")
        || trimmed.eq_ignore_ascii_case("smallint")
        || trimmed.eq_ignore_ascii_case("varchar")
        || trimmed.eq_ignore_ascii_case("text")
        || trimmed.eq_ignore_ascii_case("boolean")
        || trimmed.eq_ignore_ascii_case("uuid")
        || trimmed.eq_ignore_ascii_case("json")
        || trimmed.eq_ignore_ascii_case("jsonb")
        || trimmed.eq_ignore_ascii_case("timestamp")
        || trimmed.eq_ignore_ascii_case("timestamptz")
        || trimmed.eq_ignore_ascii_case("date")
        || trimmed.eq_ignore_ascii_case("numeric")
        || trimmed.eq_ignore_ascii_case("decimal")
        || trimmed.eq_ignore_ascii_case("float")
        || trimmed.eq_ignore_ascii_case("double")
        || trimmed.eq_ignore_ascii_case("geometry")
        || trimmed.eq_ignore_ascii_case("geography")
    {
        return Some(SharedString::new_static("type.builtin"));
    }
    if matches!(
        trimmed.to_ascii_uppercase().as_str(),
        "SELECT"
            | "FROM"
            | "WHERE"
            | "JOIN"
            | "INNER"
            | "LEFT"
            | "RIGHT"
            | "FULL"
            | "OUTER"
            | "CROSS"
            | "ON"
            | "AS"
            | "GROUP"
            | "BY"
            | "ORDER"
            | "HAVING"
            | "LIMIT"
            | "OFFSET"
            | "FETCH"
            | "FIRST"
            | "NEXT"
            | "ROWS"
            | "ONLY"
            | "INSERT"
            | "INTO"
            | "VALUES"
            | "UPDATE"
            | "SET"
            | "DELETE"
            | "CREATE"
            | "ALTER"
            | "DROP"
            | "TABLE"
            | "VIEW"
            | "INDEX"
            | "DATABASE"
            | "SCHEMA"
            | "DISTINCT"
            | "ALL"
            | "EXISTS"
            | "WITH"
            | "RETURNING"
            | "EXPLAIN"
            | "ANALYZE"
            | "BEGIN"
            | "COMMIT"
            | "ROLLBACK"
            | "PRIMARY"
            | "KEY"
            | "FOREIGN"
            | "REFERENCES"
            | "DEFAULT"
            | "ASC"
            | "DESC"
            | "NULLS"
            | "LAST"
            | "CAST"
            | "USE"
            | "SHOW"
            | "PRAGMA"
    ) {
        return Some(SharedString::new_static("keyword"));
    }
    if in_error {
        let mut chars = trimmed.chars().peekable();
        if matches!(chars.peek(), Some('+' | '-')) {
            chars.next();
        }
        let mut saw_digit = false;
        let mut saw_dot = false;
        let mut valid_num = true;
        for ch in chars {
            if ch.is_ascii_digit() {
                saw_digit = true;
            } else if ch == '.' && !saw_dot {
                saw_dot = true;
            } else {
                valid_num = false;
                break;
            }
        }
        if valid_num && saw_digit {
            return Some(if saw_dot {
                SharedString::new_static("float")
            } else {
                SharedString::new_static("number")
            });
        }
    }
    None
}

fn collect_sql_ast_highlights(
    root: Node,
    text: &Rope,
    range: &Range<usize>,
    highlights: &mut Vec<HighlightItem>,
) {
    let mut cursor = root.walk();
    let mut descend = true;
    loop {
        let node = cursor.node();
        let start = node.start_byte();
        let end = node.end_byte();
        let in_range = end > range.start && start < range.end;

        if descend && in_range {
            let kind = node.kind();
            if kind == "comment" || kind == "marginalia" {
                highlights.push(HighlightItem::new(
                    start..end,
                    SharedString::new_static("comment"),
                ));
                // Do not recurse into comment internals
            } else if kind == "literal" {
                let first_child_kind = node.child(0).map(|c| c.kind());
                let tag = match first_child_kind {
                    Some(ck) if ck.starts_with("keyword_") => sql_keyword_highlight_name(ck),
                    _ => classify_sql_literal(text, start, end),
                };
                highlights.push(HighlightItem::new(start..end, tag));
            } else if kind == "parameter" {
                highlights.push(HighlightItem::new(
                    start..end,
                    SharedString::new_static("parameter"),
                ));
            } else if node.child_count() == 0 {
                let mut parent = node.parent();
                let in_error = node.is_error()
                    || parent.as_ref().is_some_and(|p| p.is_error() || p.kind() == "ERROR");
                let parent_kind = parent.as_ref().map(|p| p.kind());
                let tag: Option<SharedString> = if kind.starts_with("keyword_") {
                    Some(sql_keyword_highlight_name(kind))
                } else if kind == "identifier" {
                    let field = cursor.field_name();
                    match (parent_kind, field) {
                        (Some("object_reference"), Some("name")) => {
                            let is_call = parent
                                .take()
                                .and_then(|p| p.parent())
                                .is_some_and(|gp| gp.kind() == "invocation");
                            Some(if is_call {
                                SharedString::new_static("function.call")
                            } else {
                                SharedString::new_static("type")
                            })
                        }
                        (Some("relation" | "pivot" | "unpivot" | "term" | "rename_columns"), Some("alias")) => {
                            Some(SharedString::new_static("variable"))
                        }
                        (Some("field" | "rename_columns"), Some("name"))
                        | (Some("path_expression"), Some("key")) => {
                            Some(SharedString::new_static("field"))
                        }
                        (Some("named_argument"), Some("name")) => {
                            Some(SharedString::new_static("parameter"))
                        }
                        _ => sql_fallback_token_tag(text, start, end, in_error),
                    }
                } else {
                    match kind {
                        "double" => Some(SharedString::new_static("type.builtin")),
                        "op_other" | "op_unary_other" | "+" | "-" | "*" | "/" | "%" | "^"
                        | ":=" | "=>" | "=" | "<" | "<=" | "!=" | ">=" | ">" | "<>" => {
                            Some(SharedString::new_static("operator"))
                        }
                        "(" | ")" => Some(SharedString::new_static("punctuation.bracket")),
                        ";" | "," | "." => Some(SharedString::new_static("punctuation.delimiter")),
                        _ => sql_fallback_token_tag(text, start, end, in_error),
                    }
                };
                if let Some(name) = tag {
                    highlights.push(HighlightItem::new(start..end, name));
                }
            } else if cursor.goto_first_child() {
                descend = true;
                continue;
            }
        }

        if cursor.goto_next_sibling() {
            descend = true;
        } else if cursor.goto_parent() {
            descend = false;
        } else {
            break;
        }
    }
}

pub(crate) fn unique_styles(
    total_range: &Range<usize>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if styles.is_empty() {
        return styles;
    }

    let mut intervals = BTreeSet::new();
    let mut significant_intervals = BTreeSet::new();

    // For example
    //
    // from: [(6..11), (6..11), (11..17), (17..25), (16..19), (25..59))]
    // to:   [6, 11, 16, 17, 19, 25, 59]
    intervals.insert(total_range.start);
    intervals.insert(total_range.end);
    for (range, _) in &styles {
        intervals.insert(range.start);
        intervals.insert(range.end);
        significant_intervals.insert(range.end); // End points are significant for merging decisions
    }

    let intervals: Vec<usize> = intervals.into_iter().collect();
    let mut result = Vec::with_capacity(intervals.len().saturating_sub(1));

    // For each interval between boundaries, find the top-most style
    //
    // Result e.g.:
    //
    // [(6..11, red), (11..16, green), (16..17, blue), (17..19, red), (19..25, clean), (25..59, blue)]
    for i in 0..intervals.len().saturating_sub(1) {
        let interval = intervals[i]..intervals[i + 1];
        if interval.start >= interval.end {
            continue;
        }

        // Find the last (top-most) style that covers this interval
        let mut top_style: Option<HighlightStyle> = None;
        for (range, style) in &styles {
            if range.start <= interval.start && interval.end <= range.end {
                if let Some(top_style) = &mut top_style {
                    merge_highlight_style(top_style, style);
                } else {
                    top_style = Some(*style);
                }
            }
        }

        if let Some(style) = top_style {
            result.push((interval, style));
        } else {
            result.push((interval, HighlightStyle::default()));
        }
    }

    // Merge adjacent ranges with the same style, but not across significant boundaries
    let mut merged: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(result.len());
    for (range, style) in result {
        if let Some((last_range, last_style)) = merged.last_mut()
            && last_range.end == range.start
                && *last_style == style
                && !significant_intervals.contains(&range.start)
            {
                // Merge adjacent ranges with same style, but not across significant boundaries
                last_range.end = range.end;
                continue;
            }
        merged.push((range, style));
    }

    merged
}

/// Merge other style (Other on top)
fn merge_highlight_style(style: &mut HighlightStyle, other: &HighlightStyle) {
    if let Some(color) = other.color {
        style.color = Some(color);
    }
    if let Some(font_weight) = other.font_weight {
        style.font_weight = Some(font_weight);
    }
    if let Some(font_style) = other.font_style {
        style.font_style = Some(font_style);
    }
    if let Some(background_color) = other.background_color {
        style.background_color = Some(background_color);
    }
    if let Some(underline) = other.underline {
        style.underline = Some(underline);
    }
    if let Some(strikethrough) = other.strikethrough {
        style.strikethrough = Some(strikethrough);
    }
    if let Some(fade_out) = other.fade_out {
        style.fade_out = Some(fade_out);
    }
}

#[cfg(test)]
mod tests {
    use gpui::Hsla;

    use super::*;
    use crate::Colorize as _;

    fn color_style(color: Hsla) -> HighlightStyle {
        let mut style = HighlightStyle::default();
        style.color = Some(color);
        style
    }

    #[track_caller]
    fn assert_unique_styles(
        range: Range<usize>,
        left: Vec<(Range<usize>, HighlightStyle)>,
        right: Vec<(Range<usize>, HighlightStyle)>,
    ) {
        fn color_name(c: Option<Hsla>) -> String {
            match c {
                Some(c) => {
                    if c == gpui::red() {
                        "red".to_string()
                    } else if c == gpui::green() {
                        "green".to_string()
                    } else if c == gpui::blue() {
                        "blue".to_string()
                    } else {
                        c.to_hex()
                    }
                }
                None => "clean".to_string(),
            }
        }

        let left = unique_styles(&range, left);
        if left.len() != right.len() {
            println!("\n---------------------------------------------");
            for (range, style) in left.iter() {
                println!("({:?}, {})", range, color_name(style.color));
            }
            println!("---------------------------------------------");
            panic!("left {} styles, right {} styles", left.len(), right.len());
        }
        for (left, right) in left.into_iter().zip(right) {
            if left.1.color != right.1.color || left.0 != right.0 {
                panic!(
                    "\n left: ({:?}, {})\nright: ({:?}, {})\n",
                    left.0,
                    color_name(left.1.color),
                    right.0,
                    color_name(right.1.color)
                );
            }
        }
    }

    #[test]
    fn test_unique_styles() {
        let red = color_style(gpui::red());
        let green = color_style(gpui::green());
        let blue = color_style(gpui::blue());
        let clean = HighlightStyle::default();

        assert_unique_styles(
            0..65,
            vec![
                (2..10, clean),
                (2..10, clean),
                (5..11, red),
                (2..6, clean),
                (10..15, green),
                (15..30, clean),
                (29..35, blue),
                (35..40, green),
                (45..60, blue),
            ],
            vec![
                (0..5, clean),
                (5..6, red),
                (6..10, red),
                (10..11, green),
                (11..15, green),
                (15..29, clean),
                (29..30, blue),
                (30..35, blue),
                (35..40, green),
                (40..45, clean),
                (45..60, blue),
                (60..65, clean),
            ],
        );
    }

    #[cfg(feature = "tree-sitter-languages")]
    #[test]
    fn test_sql_ast_highlighting_without_query_matrix() {
        let sql = "SELECT u.id AS user_id, COUNT(*) FROM public.users u WHERE u.name = 'ada' AND u.active = true AND u.score >= 3.14 AND u.age >= 18 -- ok\n";
        let rope = Rope::from_str(sql);
        let mut hl = SyntaxHighlighter::new("sql");
        assert!(hl.compiled.query.is_none());
        hl.update(None, &rope);
        let items = hl.match_styles(0..sql.len());
        let has = |needle: &str, expected_tag: &str| {
            let offset = sql.find(needle).unwrap();
            items.iter().any(|it| {
                it.range.start <= offset && it.range.end >= offset + needle.len() && it.name.as_ref() == expected_tag
            })
        };
        assert!(has("SELECT", "keyword"));
        assert!(has("COUNT", "function.call"));
        assert!(has("'ada'", "string"));
        assert!(has("true", "boolean"));
        assert!(has("3.14", "float"));
        assert!(has("AND", "keyword.operator"));
        assert!(has("18", "number"));
        assert!(has("-- ok", "comment"));

        // Incomplete SQL inside a Tree-sitter ERROR subtree must still keep keyword/literal colors.
        let partial_sql = "SELECT id FROM users WHERE status = 'pending";
        let partial_rope = Rope::from_str(partial_sql);
        hl.update(None, &partial_rope);
        let partial_items = hl.match_styles(0..partial_sql.len());
        let partial_has = |needle: &str, expected_tag: &str| {
            let offset = partial_sql.find(needle).unwrap();
            partial_items.iter().any(|it| {
                it.range.start <= offset && it.range.end >= offset + needle.len() && it.name.as_ref() == expected_tag
            })
        };
        assert!(partial_has("SELECT", "keyword"));
        assert!(partial_has("FROM", "keyword"));
        assert!(partial_has("WHERE", "keyword"));
    }
}
