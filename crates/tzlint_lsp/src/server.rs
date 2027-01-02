//! The synchronous JSON-RPC 2.0 / LSP server state machine and stdio transport.
//!
//! The design mirrors a zero-runtime LSP server: [`LspServer::handle_message`] is a pure,
//! deterministic dispatcher over the document buffers and cached diagnostics, returning the
//! encoded JSON-RPC response/notification bodies (without framing). The stdio loop only adds
//! `Content-Length` framing via [`crate::framing`]. Every lint runs through
//! [`tzlint_core::lint_document`] — the same single dispatch entry as the CLI — and autofix
//! uses [`tzlint_core::fix`], giving CLI/LSP parity by construction.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::Arc;

use serde_json::{Value, json};
use tzlint::{merge_rule_settings, resolve_rules, resolve_rules_from_map_with_locale};
use tzlint_ast::Span;
use tzlint_core::{
    ColumnSelector, Config, MorphologyRegistry, PluginRule, ProcessorConfig, RegionRules, Registry,
    lint_document, resolve_plugins_with_locale,
};
use tzlint_pdk::{Diagnostic, Rule, Severity};

use crate::framing::{encode_frame, parse_next_frame};
use crate::position::{LspLineIndex, Position, PositionEncoding, severity_to_lsp};

/// A per-format lint plan: the processor config and resolved rule sets, built once at server
/// construction from the shared `tzlint` rule resolver.
struct FormatPlan {
    processor_config: ProcessorConfig,
    region_rules: RegionRules,
}

/// Drop rules that do not apply to the document language (mirrors the CLI resolver).
fn scope_to_language(
    rules: Vec<Box<dyn Rule>>,
    lang: Option<tzlint_ast::morphology::Lang>,
) -> Vec<Box<dyn Rule>> {
    rules
        .into_iter()
        .filter(|rule| rule.meta().applies_to(lang))
        .collect()
}

/// Build the [`ProcessorConfig`] for `ext` under `config` (mirrors the CLI resolver).
fn processor_config_for(config: &Config, ext: Option<&str>) -> ProcessorConfig {
    let Some(fmt) = ext.and_then(|e| config.formats.get(&e.to_ascii_lowercase())) else {
        return ProcessorConfig::default();
    };
    ProcessorConfig {
        delimited: Some(tzlint_core::DelimitedConfig {
            delimiter: fmt.delimiter.map(|c| c as u8).unwrap_or(0),
            has_header: fmt.has_header,
            columns: fmt
                .columns
                .iter()
                .map(|c| tzlint_core::ColumnTarget {
                    selector: c.selector.clone(),
                    parse_mode: c.parse_mode,
                })
                .collect(),
        }),
    }
}

/// Build the [`RegionRules`] for `ext` under `config` (mirrors the CLI resolver, including
/// language scoping, per-column rule overlays, and per-column plugin overlays).
fn region_rules_for(
    config: &Config,
    ext: Option<&str>,
    plugins: &[Arc<dyn PluginRule>],
) -> RegionRules {
    let lang = config.document_lang();
    let message_language = config.resolved_message_language();
    let base_plugins =
        resolve_plugins_with_locale(&config.rules, lang, plugins, Some(message_language));
    let mut rr = RegionRules::base_only(scope_to_language(resolve_rules(config), lang))
        .with_plugins(base_plugins)
        .with_filters(config.filters.clone())
        .with_rule_id_resolver(tzlint_rules::resolve_rule_id);
    if let Some(fmt) = ext.and_then(|e| config.formats.get(&e.to_ascii_lowercase())) {
        for col in &fmt.columns {
            let merged = merge_rule_settings(&config.rules, &col.rules);
            let rules = scope_to_language(
                resolve_rules_from_map_with_locale(
                    &merged,
                    config.default_rules,
                    tzlint::message_locale_for(config),
                ),
                lang,
            );
            let column_plugins =
                resolve_plugins_with_locale(&merged, lang, plugins, Some(message_language));
            match &col.selector {
                ColumnSelector::Index(one_based) => {
                    rr.push_column_with_plugins(
                        one_based.checked_sub(1),
                        None,
                        rules,
                        column_plugins,
                    );
                }
                ColumnSelector::Name(name) => {
                    rr.push_column_with_plugins(None, Some(name.clone()), rules, column_plugins);
                }
            }
        }
    }
    rr
}

/// Case-insensitive ASCII suffix test.
fn ends_with_ascii_ci(bytes: &[u8], suffix: &[u8]) -> bool {
    bytes
        .len()
        .checked_sub(suffix.len())
        .and_then(|start| bytes.get(start..))
        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

/// Percent-decode a URI path lossily into bytes (invalid escapes are kept literally).
fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'%'
            && let Some(hi) = bytes.get(i + 1).copied().and_then(hex_value)
            && let Some(lo) = bytes.get(i + 2).copied().and_then(hex_value)
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Map a document URI to the processor extension (`csv`/`tsv`) or `None` for Markdown.
///
/// Matching is case-insensitive on the URI path (with query/fragment stripped and percent
/// escapes decoded), so `file:///tmp/A.CSV` maps to `csv`.
fn extension_for_uri(uri: &str) -> Option<&'static str> {
    let raw_path = uri.split(['?', '#']).next().unwrap_or(uri);
    let path = percent_decode(raw_path);
    if ends_with_ascii_ci(&path, b".csv") {
        Some("csv")
    } else if ends_with_ascii_ci(&path, b".tsv") {
        Some("tsv")
    } else {
        None
    }
}

/// Fallback format mapping from the LSP document `languageId` (used when the URI has no
/// `.csv`/`.tsv` extension, e.g. `untitled:` buffers).
fn extension_for_language_id(language_id: &str) -> Option<&'static str> {
    if language_id.eq_ignore_ascii_case("csv") {
        Some("csv")
    } else if language_id.eq_ignore_ascii_case("tsv") {
        Some("tsv")
    } else {
        None
    }
}

/// Encode a JSON-RPC success response.
fn result_response(id: Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "result": result, "id": id}).to_string()
}

/// Encode a JSON-RPC error response.
fn error_response(id: Value, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "error": { "code": code, "message": message },
        "id": id
    })
    .to_string()
}

/// Convert a 0-based [`Position`] to its LSP JSON object.
fn position_json(position: Position) -> Value {
    json!({"line": position.line, "character": position.character})
}

/// Convert an LSP range pair to its JSON object.
fn range_json(start: Position, end: Position) -> Value {
    json!({"start": position_json(start), "end": position_json(end)})
}

/// The server state.
pub struct LspServer {
    config: Config,
    registry: Registry,
    morphology: MorphologyRegistry,
    md_plan: FormatPlan,
    csv_plan: FormatPlan,
    tsv_plan: FormatPlan,
    docs: BTreeMap<String, String>,
    diags: BTreeMap<String, Vec<Diagnostic>>,
    language_ids: BTreeMap<String, String>,
    encoding: PositionEncoding,
    initialize_received: bool,
    initialized: bool,
    code_action_literal_support: bool,
    shutdown_requested: bool,
    exit_requested: bool,
}

impl LspServer {
    /// Construct the server with the resolved config and (optional) provisioned morphology
    /// registry, pre-building the per-format lint plans (no plugins).
    #[must_use]
    pub fn new(config: Config, morphology: Option<MorphologyRegistry>) -> Self {
        Self::new_with_plugins(config, morphology, Vec::new())
    }

    /// Construct the server with pre-loaded plugins, attaching each active plugin to every
    /// per-format plan's [`RegionRules`] so linting and autofix dispatch through the same
    /// `lint_document`/`fix` path as the CLI.
    ///
    /// # Plugin configuration contract
    ///
    /// The server automatically applies [`RuleMeta::is_default_enabled`](tzlint_pdk::RuleMeta::is_default_enabled),
    /// `Off`, language applicability, `severity`, and `options` overrides from both `config.rules`
    /// and each format column's `formats.<fmt>.columns.<col>.rules` overlay (the column wins) via
    /// [`PluginRule::lint_archive_with_config`]. Pass every configured plugin, including ones
    /// disabled at the top level or marked `default_off()`, so a column overlay can enable them.
    ///
    /// Adapters that override `lint_archive_with_config` execute only active rules with runtime
    /// `options_json` and `severity`; adapters that rely on the default fallback post-filter
    /// diagnostics and apply severity overrides (with pre-baked options). Callers that already
    /// resolve per-format [`RegionRules`] (as `tzlint_cli` does) can also use
    /// [`Self::new_with_region_rules`].
    #[must_use]
    pub fn new_with_plugins(
        config: Config,
        morphology: Option<MorphologyRegistry>,
        plugins: Vec<Arc<dyn PluginRule>>,
    ) -> Self {
        let md_rules = region_rules_for(&config, None, &plugins);
        let csv_rules = region_rules_for(&config, Some("csv"), &plugins);
        let tsv_rules = region_rules_for(&config, Some("tsv"), &plugins);
        Self::new_with_region_rules(config, morphology, md_rules, csv_rules, tsv_rules)
    }

    /// Construct the server with pre-resolved per-format [`RegionRules`], so CLI-resolved
    /// per-column plugin `options` overrides, `Off`/`true` resets, and severities match
    /// `tzlint lint` / `tzlint fix` identically.
    #[must_use]
    pub fn new_with_region_rules(
        config: Config,
        morphology: Option<MorphologyRegistry>,
        md_rules: RegionRules,
        csv_rules: RegionRules,
        tsv_rules: RegionRules,
    ) -> Self {
        let md_plan = FormatPlan {
            processor_config: processor_config_for(&config, None),
            region_rules: md_rules,
        };
        let csv_plan = FormatPlan {
            processor_config: processor_config_for(&config, Some("csv")),
            region_rules: csv_rules,
        };
        let tsv_plan = FormatPlan {
            processor_config: processor_config_for(&config, Some("tsv")),
            region_rules: tsv_rules,
        };
        LspServer {
            config,
            registry: Registry::with_builtins(),
            morphology: morphology.unwrap_or_default(),
            md_plan,
            csv_plan,
            tsv_plan,
            docs: BTreeMap::new(),
            diags: BTreeMap::new(),
            language_ids: BTreeMap::new(),
            encoding: PositionEncoding::default(),
            initialize_received: false,
            initialized: false,
            code_action_literal_support: false,
            shutdown_requested: false,
            exit_requested: false,
        }
    }

    /// Whether the server has been asked to exit via the `exit` notification.
    #[must_use]
    pub fn exit_requested(&self) -> bool {
        self.exit_requested
    }

    /// The negotiated position encoding.
    #[must_use]
    pub fn position_encoding(&self) -> PositionEncoding {
        self.encoding
    }

    /// The resolved config the server was built with.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Resolve the document extension and matching format plan for `uri`.
    ///
    /// The URI extension wins; documents without one (such as `untitled:` buffers) fall back
    /// to the `languageId` reported on `textDocument/didOpen`.
    fn plan_for_uri(&self, uri: &str) -> (Option<&'static str>, &FormatPlan) {
        let ext = extension_for_uri(uri).or_else(|| {
            self.language_ids
                .get(uri)
                .and_then(|id| extension_for_language_id(id))
        });
        match ext {
            Some("csv") => (Some("csv"), &self.csv_plan),
            Some("tsv") => (Some("tsv"), &self.tsv_plan),
            _ => (None, &self.md_plan),
        }
    }

    /// Lint one document through the shared `lint_document` dispatch, synthesizing a
    /// `parse-error` diagnostic on parse failure.
    fn lint_for_uri(&self, uri: &str, text: &str) -> Vec<Diagnostic> {
        let (ext, plan) = self.plan_for_uri(uri);
        match lint_document(
            ext,
            text,
            &self.registry,
            &plan.processor_config,
            &plan.region_rules,
            Some(&self.morphology),
        ) {
            Ok(diagnostics) => diagnostics,
            Err(error) => vec![Diagnostic::new(
                "parse-error",
                Severity::Error,
                Span::new(0, 0),
                error.message,
            )],
        }
    }

    /// Encode a `textDocument/publishDiagnostics` notification body.
    fn publish_diagnostics_json(&self, uri: &str, text: &str, diags: &[Diagnostic]) -> String {
        let index = LspLineIndex::new(text);
        let items: Vec<Value> = diags
            .iter()
            .map(|diagnostic| {
                let (start, end) = normalized_range(
                    &index,
                    text,
                    diagnostic.span.start,
                    diagnostic.span.end,
                    self.encoding,
                );
                json!({
                    "range": range_json(start, end),
                    "severity": severity_to_lsp(diagnostic.severity),
                    "code": diagnostic.rule_id.as_str(),
                    "source": "tzlint",
                    "message": diagnostic.message,
                })
            })
            .collect();
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": items}
        })
        .to_string()
    }

    /// Store the document text, lint it, cache and publish diagnostics.
    fn update_document(&mut self, uri: String, text: String) -> String {
        let diagnostics = self.lint_for_uri(&uri, &text);
        let notification = self.publish_diagnostics_json(&uri, &text, &diagnostics);
        self.docs.insert(uri.clone(), text);
        self.diags.insert(uri, diagnostics);
        notification
    }

    /// Compute the fixed-to-fixpoint text for the document, using the same plan and autofix
    /// engine as the CLI.
    fn fix_all_text(&self, uri: &str, text: &str) -> Option<String> {
        let (ext, plan) = self.plan_for_uri(uri);
        let fixed = tzlint_core::fix(
            ext,
            text,
            &self.registry,
            &plan.processor_config,
            &plan.region_rules,
            Some(&self.morphology),
        );
        (fixed != text).then_some(fixed)
    }

    /// Build the code actions for `request`.
    fn code_actions(&self, request: &CodeActionRequest) -> Vec<Value> {
        if !self.code_action_literal_support {
            return Vec::new();
        }
        let Some(text) = self.docs.get(&request.uri) else {
            return Vec::new();
        };
        let index = LspLineIndex::new(text);
        let mut actions = Vec::new();
        if let Some(diagnostics) = self.diags.get(&request.uri) {
            for diagnostic in diagnostics {
                let selected = valid_non_overlapping_fixes(&diagnostic.fixes, text);
                if selected.is_empty() {
                    continue;
                }
                let (start, end) = normalized_range(
                    &index,
                    text,
                    diagnostic.span.start,
                    diagnostic.span.end,
                    self.encoding,
                );
                if start <= request.end && request.start <= end {
                    let edits: Vec<Value> = selected
                        .into_iter()
                        .map(|fix| {
                            let (raw_start, raw_end, replacement) = expand_crlf_boundary(
                                text,
                                fix.span.start as usize,
                                fix.span.end as usize,
                                &fix.replacement,
                            );
                            let (fix_start, fix_end) =
                                index.range(text, raw_start, raw_end, self.encoding);
                            json!({
                                "range": range_json(fix_start, fix_end),
                                "newText": replacement,
                            })
                        })
                        .collect();
                    actions.push(json!({
                        "title": format!("Fix {}", diagnostic.rule_id),
                        "kind": "quickfix",
                        "edit": {"changes": { request.uri.clone(): edits }},
                    }));
                }
            }
        }
        if let Some((start, end, new_text)) = self.fix_all_edit(&request.uri, text, &index) {
            let edit = json!({
                "range": range_json(start, end),
                "newText": new_text,
            });
            actions.push(json!({
                "title": "Fix all auto-fixable issues",
                "kind": "source.fixAll.tzlint",
                "edit": {"changes": { request.uri.clone(): [edit] }},
            }));
        }
        actions
    }

    /// Compute a single deterministic, non-overlapping edit transforming `text` to the
    /// fix-to-fixpoint output from `tzlint_core::fix`, trimming unchanged prefix/suffix.
    fn fix_all_edit(
        &self,
        uri: &str,
        text: &str,
        index: &LspLineIndex,
    ) -> Option<(Position, Position, String)> {
        let fixed = self.fix_all_text(uri, text)?;
        let (start, end, new_text) = minimal_single_edit(text, &fixed)?;
        let (lsp_start, lsp_end) = index.range(text, start, end, self.encoding);
        Some((lsp_start, lsp_end, new_text))
    }

    /// Parse and dispatch one unframed JSON-RPC message, returning response/notification bodies.
    ///
    /// This pure dispatcher is directly unit-testable without any stdio pipes.
    pub fn handle_message(&mut self, payload: &str) -> Vec<String> {
        let mut out = Vec::new();
        let message: Value = match serde_json::from_str(payload) {
            Ok(value) => value,
            Err(_) => {
                out.push(error_response(Value::Null, -32700, "Parse error"));
                return out;
            }
        };
        let Some(object) = message.as_object() else {
            out.push(error_response(Value::Null, -32600, "Invalid Request"));
            return out;
        };
        let id = object.get("id").cloned();
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            let response_id = id.unwrap_or(Value::Null);
            out.push(error_response(response_id, -32600, "Invalid Request"));
            return out;
        };
        let params = object.get("params").cloned().unwrap_or(Value::Null);

        // LSP 3.17 lifecycle guards:
        // - Before `initialize`, reject requests with -32002 and drop non-`exit` notifications.
        // - After `shutdown`, reject requests with -32600 and drop non-`exit` notifications.
        if method == "exit" {
            self.exit_requested = true;
            return out;
        }
        if !self.initialize_received && method != "initialize" {
            if let Some(id) = id {
                out.push(error_response(id, -32002, "Server not initialized"));
            }
            return out;
        }
        if self.shutdown_requested {
            if let Some(id) = id {
                out.push(error_response(id, -32600, "Invalid Request"));
            }
            return out;
        }

        match method {
            "initialize" => {
                if self.initialize_received {
                    if let Some(id) = id {
                        out.push(error_response(id, -32600, "Invalid Request"));
                    }
                    return out;
                }
                self.initialize_received = true;
                let prefers_utf8 = params
                    .pointer("/capabilities/general/positionEncodings")
                    .and_then(Value::as_array)
                    .is_some_and(|encodings| {
                        encodings
                            .iter()
                            .filter_map(Value::as_str)
                            .any(|encoding| encoding.eq_ignore_ascii_case("utf-8"))
                    });
                self.encoding = if prefers_utf8 {
                    PositionEncoding::Utf8
                } else {
                    PositionEncoding::Utf16
                };
                self.code_action_literal_support = params
                    .pointer("/capabilities/textDocument/codeAction/codeActionLiteralSupport")
                    .is_some_and(Value::is_object);
                if let Some(id) = id {
                    let mut capabilities = serde_json::Map::new();
                    capabilities.insert(
                        "positionEncoding".to_string(),
                        Value::String(self.encoding.as_lsp_str().to_string()),
                    );
                    capabilities.insert("textDocumentSync".to_string(), json!(1));
                    if self.code_action_literal_support {
                        capabilities.insert(
                            "codeActionProvider".to_string(),
                            json!({
                                "codeActionKinds": ["quickfix", "source.fixAll.tzlint"]
                            }),
                        );
                    }
                    let result = json!({
                        "capabilities": Value::Object(capabilities),
                        "serverInfo": {
                            "name": "tzlint",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    });
                    out.push(result_response(id, result));
                }
            }
            "initialized" => {
                self.initialized = true;
            }
            "textDocument/didOpen" => match parse_open_params(&params) {
                Some((uri, text, language_id)) => {
                    self.language_ids.remove(&uri);
                    if let Some(language_id) = language_id {
                        self.language_ids.insert(uri.clone(), language_id);
                    }
                    out.push(self.update_document(uri, text));
                }
                None => push_invalid_params(&mut out, id),
            },
            "textDocument/didChange" => match parse_change_params(&params) {
                Some((uri, text)) => {
                    out.push(self.update_document(uri, text));
                }
                None => push_invalid_params(&mut out, id),
            },
            "textDocument/didSave" => match parse_save_params(&params) {
                Some((uri, maybe_text)) => {
                    if let Some(text) = maybe_text {
                        self.docs.insert(uri.clone(), text);
                    }
                    if let Some(text) = self.docs.get(&uri).cloned() {
                        out.push(self.update_document(uri, text));
                    }
                }
                None => push_invalid_params(&mut out, id),
            },
            "textDocument/didClose" => match parse_document_uri(&params) {
                Some(uri) => {
                    self.docs.remove(&uri);
                    self.diags.remove(&uri);
                    self.language_ids.remove(&uri);
                    let empty: Vec<Diagnostic> = Vec::new();
                    out.push(self.publish_diagnostics_json(&uri, "", &empty));
                }
                None => push_invalid_params(&mut out, id),
            },
            "textDocument/codeAction" => match parse_code_action_params(&params) {
                Some(request) => {
                    if let Some(id) = id {
                        let actions = self.code_actions(&request);
                        out.push(result_response(id, Value::Array(actions)));
                    }
                }
                None => push_invalid_params(&mut out, id),
            },
            "shutdown" => {
                self.shutdown_requested = true;
                if let Some(id) = id {
                    out.push(result_response(id, Value::Null));
                }
            }
            "exit" => {
                self.exit_requested = true;
            }
            _ => {
                if let Some(id) = id {
                    out.push(error_response(id, -32601, "Method not found"));
                }
                // Unknown notifications are ignored silently.
            }
        }
        out
    }
}

/// Emit `-32602 Invalid params` only for requests (notifications get no response).
fn push_invalid_params(out: &mut Vec<String>, id: Option<Value>) {
    if let Some(id) = id {
        out.push(error_response(id, -32602, "Invalid params"));
    }
}

/// A parsed `textDocument/codeAction` request.
struct CodeActionRequest {
    uri: String,
    start: Position,
    end: Position,
}

fn parse_document_uri(params: &Value) -> Option<String> {
    params
        .get("textDocument")?
        .get("uri")?
        .as_str()
        .map(str::to_string)
}

fn parse_open_params(params: &Value) -> Option<(String, String, Option<String>)> {
    let document = params.get("textDocument")?;
    let uri = document.get("uri")?.as_str()?.to_string();
    let text = document.get("text")?.as_str()?.to_string();
    let language_id = document
        .get("languageId")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((uri, text, language_id))
}

fn parse_change_params(params: &Value) -> Option<(String, String)> {
    let uri = parse_document_uri(params)?;
    let changes = params.get("contentChanges")?.as_array()?;
    let text = changes
        .iter()
        .rev()
        .find_map(|change| change.get("text").and_then(Value::as_str))?
        .to_string();
    Some((uri, text))
}

fn parse_save_params(params: &Value) -> Option<(String, Option<String>)> {
    let uri = parse_document_uri(params)?;
    let text = params
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((uri, text))
}

fn parse_position(value: &Value) -> Option<Position> {
    let line = value.get("line")?.as_u64()?;
    let character = value.get("character")?.as_u64()?;
    Some(Position {
        line: u32::try_from(line).ok()?,
        character: u32::try_from(character).ok()?,
    })
}

fn parse_code_action_params(params: &Value) -> Option<CodeActionRequest> {
    let uri = parse_document_uri(params)?;
    let range = params.get("range")?;
    let start = parse_position(range.get("start")?)?;
    let end = parse_position(range.get("end")?)?;
    Some(CodeActionRequest { uri, start, end })
}

/// Map a diagnostic span to a valid LSP range even if an untrusted plugin emits an inverted
/// span: clamp `end` up to `start` so the published range is always zero-width-at-start rather
/// than a reversed range.
fn normalized_range(
    index: &LspLineIndex,
    text: &str,
    start: u32,
    end: u32,
    encoding: PositionEncoding,
) -> (Position, Position) {
    index.range(text, start, end.max(start), encoding)
}

/// Filter a diagnostic's fixes with the same invariants as [`tzlint_core::apply_fixes`] and
/// select a deterministic non-overlapping subset (longest wins on conflict, matching
/// `apply_fixes`). The edits of one `quickfix` `WorkspaceEdit` must not overlap per LSP 3.17.
fn valid_non_overlapping_fixes<'a>(
    fixes: &'a [tzlint_pdk::Fix],
    text: &str,
) -> Vec<&'a tzlint_pdk::Fix> {
    let mut valid: Vec<&tzlint_pdk::Fix> = fixes
        .iter()
        .filter(|fix| {
            let start = fix.span.start as usize;
            let end = fix.span.end as usize;
            start <= end
                && end <= text.len()
                && text.is_char_boundary(start)
                && text.is_char_boundary(end)
        })
        .collect();
    valid.sort_by(|a, b| {
        a.span
            .start
            .cmp(&b.span.start)
            .then(b.span.end.cmp(&a.span.end))
            .then_with(|| a.replacement.cmp(&b.replacement))
    });
    let mut selected = Vec::new();
    let mut cursor = 0usize;
    let mut expanded_cursor = 0usize;
    for fix in valid {
        let start = fix.span.start as usize;
        let end = fix.span.end as usize;
        if start < cursor {
            continue;
        }
        // CRLF boundary expansion can widen an edit to touch its neighbour; keep the emitted
        // LSP TextEdits non-overlapping as well.
        let (expanded_start, expanded_end, _) =
            expand_crlf_boundary(text, start, end, &fix.replacement);
        if (expanded_start as usize) < expanded_cursor {
            continue;
        }
        selected.push(fix);
        cursor = end;
        expanded_cursor = expanded_end as usize;
    }
    selected
}

/// Expand `[start, end)` and `replacement` so neither boundary splits a `\r\n` (CRLF) pair,
/// which cannot be represented as an LSP line/character position.
fn expand_crlf_boundary(
    text: &str,
    start: usize,
    end: usize,
    replacement: &str,
) -> (u32, u32, String) {
    let bytes = text.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.max(s).min(bytes.len());
    let prepend_cr = s > 0 && bytes.get(s - 1) == Some(&b'\r') && bytes.get(s) == Some(&b'\n');
    let append_lf = e > 0 && bytes.get(e - 1) == Some(&b'\r') && bytes.get(e) == Some(&b'\n');
    let mut out =
        String::with_capacity(replacement.len() + usize::from(prepend_cr) + usize::from(append_lf));
    if prepend_cr {
        s -= 1;
        out.push('\r');
    }
    out.push_str(replacement);
    if append_lf {
        e += 1;
        out.push('\n');
    }
    (s as u32, e as u32, out)
}

/// Compute a minimal single replacement transforming `old` into `new`:
/// returns `(old_start, old_end, new_text)` in byte offsets into `old`.
fn minimal_single_edit(old: &str, new: &str) -> Option<(u32, u32, String)> {
    if old == new {
        return None;
    }
    let mut prefix = 0usize;
    for (a, b) in old.chars().zip(new.chars()) {
        if a == b {
            prefix += a.len_utf8();
        } else {
            break;
        }
    }
    let old_rest = old.get(prefix..)?;
    let new_rest = new.get(prefix..)?;
    let mut suffix = 0usize;
    let old_rev: Vec<char> = old_rest.chars().collect();
    let new_rev: Vec<char> = new_rest.chars().collect();
    let max_suffix_chars = old_rev.len().min(new_rev.len());
    for index in 0..max_suffix_chars {
        let a = old_rev.get(old_rev.len() - 1 - index)?;
        let b = new_rev.get(new_rev.len() - 1 - index)?;
        if a == b {
            suffix += a.len_utf8();
        } else {
            break;
        }
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    let replacement = new.get(prefix..new_end)?;
    Some(expand_crlf_boundary(old, prefix, old_end, replacement))
}

/// Run the LSP server loop over arbitrary reader/writer streams (used by [`run_stdio`] and
/// in-process tests).
///
/// Returns `0` iff the `shutdown` request was received, otherwise `1`. A framing error emits a
/// single JSON-RPC `-32700` parse-error frame and ends the loop cleanly.
pub fn run_streams(mut server: LspServer, reader: &mut dyn Read, writer: &mut dyn Write) -> u8 {
    let mut buffer: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    let mut chunk = [0u8; 8192];
    'outer: loop {
        if server.exit_requested {
            break;
        }
        loop {
            match parse_next_frame(&buffer, pos) {
                Ok(Some((body, next))) => {
                    pos = next;
                    let responses = server.handle_message(&body);
                    for response in responses {
                        let frame = encode_frame(&response);
                        if writer.write_all(&frame).is_err() {
                            return exit_code(&server);
                        }
                    }
                    if writer.flush().is_err() {
                        return exit_code(&server);
                    }
                    if server.exit_requested {
                        break 'outer;
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    let body = error_response(Value::Null, -32700, "Parse error");
                    let _ = writer.write_all(&encode_frame(&body));
                    let _ = writer.flush();
                    return exit_code(&server);
                }
            }
        }
        // Compact consumed bytes before reading more input.
        if pos >= buffer.len() {
            buffer.clear();
            pos = 0;
        } else if pos > 0 {
            buffer.drain(..pos);
            pos = 0;
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(slice) = chunk.get(..n) {
                    buffer.extend_from_slice(slice);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    exit_code(&server)
}

fn exit_code(server: &LspServer) -> u8 {
    if server.shutdown_requested { 0 } else { 1 }
}

/// Run the LSP server over the process's buffered stdin/stdout.
#[must_use]
pub fn run_stdio(server: LspServer) -> u8 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    run_streams(server, &mut reader, &mut writer)
}

/// Expose the extension mapping for tests and callers that need to inspect a URI.
#[must_use]
pub fn document_extension_for_uri(uri: &str) -> Option<&'static str> {
    extension_for_uri(uri)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    use tzlint_core::{ConfigFormat, PluginRuleConfig};
    use tzlint_pdk::RuleMeta;

    fn server_from_json(config_json: &str) -> LspServer {
        let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
        LspServer::new(config, None)
    }

    fn call(server: &mut LspServer, message: Value) -> Vec<Value> {
        server
            .handle_message(&message.to_string())
            .into_iter()
            .map(|body| serde_json::from_str(&body).unwrap())
            .collect()
    }

    fn diagnostic_item_with_code<'a>(published: &'a Value, code: &str) -> Option<&'a Value> {
        published
            .pointer("/params/diagnostics")?
            .as_array()?
            .iter()
            .find(|diagnostic| diagnostic.get("code").and_then(Value::as_str) == Some(code))
    }

    fn init_server(server: &mut LspServer, capabilities: Value) {
        call(
            server,
            json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": { "capabilities": capabilities }
            }),
        );
        call(
            server,
            json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        );
    }

    fn code_action_caps() -> Value {
        json!({
            "textDocument": {
                "codeAction": {
                    "codeActionLiteralSupport": {
                        "codeActionKind": {
                            "valueSet": ["quickfix", "source.fixAll"]
                        }
                    }
                }
            }
        })
    }

    fn initialized_server(config_json: &str) -> LspServer {
        let mut server = server_from_json(config_json);
        init_server(&mut server, code_action_caps());
        server
    }

    #[test]
    fn initialize_defaults_to_utf16_and_omits_code_action_without_literal_support() {
        let mut server = server_from_json("{}");
        let out = call(
            &mut server,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], 1);
        assert_eq!(
            out[0]["result"]["capabilities"]["positionEncoding"],
            "utf-16"
        );
        assert_eq!(out[0]["result"]["capabilities"]["textDocumentSync"], 1);
        assert!(
            out[0]["result"]["capabilities"]
                .get("codeActionProvider")
                .is_none()
        );
        assert_eq!(out[0]["result"]["serverInfo"]["name"], "tzlint");
        assert!(
            !out[0]["result"]["serverInfo"]["version"]
                .as_str()
                .unwrap()
                .is_empty()
        );
        assert_eq!(server.position_encoding(), PositionEncoding::Utf16);
    }

    #[test]
    fn initialize_advertises_code_action_when_literal_support_is_declared() {
        let mut server = server_from_json("{}");
        let out = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "capabilities": code_action_caps() }
            }),
        );
        let kinds = out[0]["result"]["capabilities"]["codeActionProvider"]["codeActionKinds"]
            .as_array()
            .unwrap();
        assert!(kinds.iter().any(|k| k == "quickfix"));
        assert!(kinds.iter().any(|k| k == "source.fixAll.tzlint"));
    }

    #[test]
    fn rejects_requests_and_drops_notifications_before_initialize_and_after_shutdown() {
        let mut server = server_from_json("{}");
        let before_req = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": {"uri": "file:///tmp/a.md"},
                    "range": {"start":{"line":0,"character":0},"end":{"line":0,"character":0}}
                }
            }),
        );
        assert_eq!(before_req[0]["error"]["code"], -32002);
        let before_notif = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": "file:///tmp/a.md", "text": "x"}}
            }),
        );
        assert!(before_notif.is_empty());

        init_server(&mut server, json!({}));
        let dup_init = call(
            &mut server,
            json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}),
        );
        assert_eq!(dup_init[0]["error"]["code"], -32600);

        let shut = call(
            &mut server,
            json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        );
        assert_eq!(shut[0]["result"], Value::Null);
        let after_req = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": {"uri": "file:///tmp/a.md"},
                    "range": {"start":{"line":0,"character":0},"end":{"line":0,"character":0}}
                }
            }),
        );
        assert_eq!(after_req[0]["error"]["code"], -32600);
        let after_notif = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": "file:///tmp/a.md", "text": "x"}}
            }),
        );
        assert!(after_notif.is_empty());
    }

    #[test]
    fn minimal_single_edit_never_splits_crlf() {
        assert_eq!(
            minimal_single_edit("a\r\nb", "a\nb"),
            Some((1, 3, "\n".to_string()))
        );
        assert_eq!(
            expand_crlf_boundary("a\r\nb", 2, 2, "X"),
            (1, 3, "\rX\n".to_string())
        );
    }

    #[test]
    fn initialize_negotiates_utf8_when_client_prefers_it() {
        let mut server = server_from_json("{}");
        let out = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "capabilities": {
                        "general": { "positionEncodings": ["utf-8", "utf-16"] }
                    }
                }
            }),
        );
        assert_eq!(
            out[0]["result"]["capabilities"]["positionEncoding"],
            "utf-8"
        );
        assert_eq!(server.position_encoding(), PositionEncoding::Utf8);
    }

    #[test]
    fn initialized_notification_is_silent() {
        let mut server = server_from_json("{}");
        call(
            &mut server,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        );
        let out = call(
            &mut server,
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        );
        assert!(out.is_empty());
        assert!(server.initialized);
    }

    #[test]
    fn did_open_change_save_close_lifecycle_publishes_diagnostics() {
        let mut server = initialized_server(r#"{ "language": "ja" }"#);
        let uri = "file:///tmp/a.md";

        let opened = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": uri,
                        "languageId": "markdown",
                        "version": 1,
                        "text": "# 見出し\n\nﾊﾛｰ\n"
                    }
                }
            }),
        );
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0]["method"], "textDocument/publishDiagnostics");
        assert_eq!(opened[0]["params"]["uri"], uri);
        assert!(
            diagnostic_item_with_code(&opened[0], "no-hankaku-kana").is_some(),
            "{opened:?}"
        );

        // Full sync change to clean text clears the diagnostics.
        let changed = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didChange",
                "params": {
                    "textDocument": {"uri": uri, "version": 2},
                    "contentChanges": [
                        {"text": "# 見出し\n\nold ignored\n"},
                        {"text": "# 見出し\n\n本文。\n"}
                    ]
                }
            }),
        );
        assert_eq!(changed[0]["params"]["diagnostics"], json!([]));

        // Save with new text updates the buffer and re-lints.
        let saved = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didSave",
                "params": {
                    "textDocument": {"uri": uri},
                    "text": "# 見出し\n\nﾊﾛｰ\n"
                }
            }),
        );
        assert!(
            diagnostic_item_with_code(&saved[0], "no-hankaku-kana").is_some(),
            "{saved:?}"
        );

        // Save without text re-lints the stored buffer.
        let saved_again = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didSave",
                "params": {"textDocument": {"uri": uri}}
            }),
        );
        assert!(diagnostic_item_with_code(&saved_again[0], "no-hankaku-kana").is_some());

        let closed = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didClose",
                "params": {"textDocument": {"uri": uri}}
            }),
        );
        assert_eq!(closed[0]["params"]["diagnostics"], json!([]));
        assert!(!server.docs.contains_key(uri));
        assert!(!server.diags.contains_key(uri));
    }

    #[test]
    fn parse_error_is_reported_as_diagnostic_at_zero() {
        let mut server = initialized_server("{}");
        let deep = format!("{}x\n", "> ".repeat(1001));
        let out = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {"uri": "file:///tmp/deep.md", "text": deep}
                }
            }),
        );
        let diagnostics = out[0]["params"]["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic["code"], "parse-error");
        assert_eq!(diagnostic["severity"], 1);
        assert_eq!(
            diagnostic["range"],
            json!({"start":{"line":0,"character":0},"end":{"line":0,"character":0}})
        );
    }

    #[test]
    fn code_action_emits_quickfix_and_fix_all() {
        let mut server = initialized_server(
            r#"{ "language": "ja", "rules": { "ja-no-space-between-full-width": true } }"#,
        );
        let uri = "file:///tmp/a.md";
        let text = "# 見出し\n\nこれは ダメです。\n";
        let opened = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": uri, "text": text}}
            }),
        );
        assert!(
            diagnostic_item_with_code(&opened[0], "ja-no-space-between-full-width").is_some(),
            "{opened:?}"
        );

        let actions = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": {"uri": uri},
                    "range": {
                        "start": {"line": 2, "character": 0},
                        "end": {"line": 2, "character": 20}
                    },
                    "context": {"diagnostics": []}
                }
            }),
        );
        assert_eq!(actions[0]["id"], 9);
        let list = actions[0]["result"].as_array().unwrap();
        assert_eq!(list.len(), 2, "{list:?}");
        let quickfix = list
            .iter()
            .find(|a| a["kind"] == "quickfix")
            .expect("quickfix action");
        assert_eq!(quickfix["title"], "Fix ja-no-space-between-full-width");
        let quickfix_edits = quickfix["edit"]["changes"][uri].as_array().unwrap();
        assert_eq!(quickfix_edits[0]["newText"], "");
        assert_eq!(
            quickfix_edits[0]["range"],
            json!({"start":{"line":2,"character":3},"end":{"line":2,"character":4}})
        );

        let fix_all = list
            .iter()
            .find(|a| a["kind"] == "source.fixAll.tzlint")
            .expect("fix all action");
        let fix_all_edits = fix_all["edit"]["changes"][uri].as_array().unwrap();
        assert_eq!(fix_all_edits.len(), 1);
        // Applying the edit yields the fixed document.
        let edit_range = &fix_all_edits[0]["range"];
        assert_eq!(edit_range["start"]["line"], 2);
        assert_eq!(edit_range["start"]["character"], 3);
        assert_eq!(fix_all_edits[0]["newText"], "");

        // A range far away from the diagnostic omits the quickfix but keeps source.fixAll.
        let far = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": {"uri": uri},
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 0, "character": 1}
                    }
                }
            }),
        );
        let far_list = far[0]["result"].as_array().unwrap();
        assert!(!far_list.iter().any(|a| a["kind"] == "quickfix"));
        assert!(far_list.iter().any(|a| a["kind"] == "source.fixAll.tzlint"));
    }

    #[test]
    fn positions_respect_negotiated_encoding() {
        let text = "# 見出し\n\n😀 ﾊﾛｰ\n";
        let uri = "file:///tmp/emoji.md";

        for (encoding, expected_character) in [("utf-16", 3u64), ("utf-8", 5u64)] {
            let mut server = server_from_json(r#"{ "language": "ja" }"#);
            call(
                &mut server,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "capabilities": {
                            "general": {"positionEncodings": [encoding]}
                        }
                    }
                }),
            );
            let out = call(
                &mut server,
                json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/didOpen",
                    "params": {"textDocument": {"uri": uri, "text": text}}
                }),
            );
            let diagnostic = diagnostic_item_with_code(&out[0], "no-hankaku-kana").unwrap();
            assert_eq!(
                diagnostic["range"]["start"],
                json!({"line": 2, "character": expected_character}),
                "encoding {encoding}: {diagnostic}"
            );
        }
    }

    #[test]
    fn untitled_documents_use_language_id_format_fallback() {
        let config = r#"{
            "rules": {
                "no-hankaku-kana": false,
                "first-line-h1": false,
                "single-trailing-newline": false
            },
            "formats": {
                "csv": {"header": true, "columns": {"body": {"parse-mode": "plain", "rules": {"no-todo": true}}}},
                "tsv": {"header": true, "columns": {"body": {"parse-mode": "plain", "rules": {"no-todo": true}}}}
            }
        }"#;
        let mut server = initialized_server(config);

        let csv_uri = "untitled:Untitled-1";
        let opened = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": csv_uri,
                        "languageId": "csv",
                        "version": 1,
                        "text": "id,body\n1,TODO fix\n"
                    }
                }
            }),
        );
        assert!(
            diagnostic_item_with_code(&opened[0], "no-todo").is_some(),
            "{opened:?}"
        );

        let tsv_uri = "untitled:Untitled-2";
        let opened_tsv = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": tsv_uri,
                        "languageId": "tsv",
                        "version": 1,
                        "text": "id\tbody\n1\tTODO fix\n"
                    }
                }
            }),
        );
        assert!(
            diagnostic_item_with_code(&opened_tsv[0], "no-todo").is_some(),
            "{opened_tsv:?}"
        );

        // Closing drops the stored language id so a later open without one is not reused.
        call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didClose",
                "params": {"textDocument": {"uri": csv_uri}}
            }),
        );
        assert!(!server.language_ids.contains_key(csv_uri));

        // A URI extension still wins over a mismatched language id.
        let reopened = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": "file:///tmp/data.csv",
                        "languageId": "markdown",
                        "version": 1,
                        "text": "id,body\n1,TODO fix\n"
                    }
                }
            }),
        );
        assert!(
            diagnostic_item_with_code(&reopened[0], "no-todo").is_some(),
            "{reopened:?}"
        );
    }

    #[test]
    fn default_rules_false_suppresses_builtins_and_column_overlay_still_applies() {
        let mut server = initialized_server(r#"{"default-rules":false}"#);
        let opened = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": "file:///tmp/a.md",
                        "languageId": "markdown",
                        "version": 1,
                        "text": "本文だけの文です。\n"
                    }
                }
            }),
        );
        assert_eq!(
            opened[0]["params"]["diagnostics"],
            json!([]),
            "opt-in mode with no enabled rules must report nothing: {opened:?}"
        );

        let config = r#"{
            "default-rules": false,
            "formats": {
                "csv": {
                    "header": true,
                    "columns": {"body": {"parse-mode": "plain", "rules": {"no-todo": true}}}
                }
            }
        }"#;
        let mut server = initialized_server(config);
        let opened = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": "file:///tmp/data.csv",
                        "languageId": "csv",
                        "version": 1,
                        "text": "id,body\n1,TODO fix\n"
                    }
                }
            }),
        );
        let diagnostics = opened[0]["params"]["diagnostics"]
            .as_array()
            .expect("diagnostics array");
        assert_eq!(diagnostics.len(), 1, "{opened:?}");
        assert_eq!(diagnostics[0]["code"], "no-todo");
    }

    #[test]
    fn plugins_remain_active_by_default_unless_turned_off_in_rules() {
        use std::collections::BTreeMap;
        use tzlint_core::RuleSetting;
        use tzlint_pdk::{Diagnostic, RuleMeta, Severity};

        struct StubPlugin(RuleMeta);
        impl PluginRule for StubPlugin {
            fn metas(&self) -> &[RuleMeta] {
                std::slice::from_ref(&self.0)
            }
            fn lint_archive(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
            ) -> Result<Vec<Diagnostic>, String> {
                Ok(Vec::new())
            }
            fn fingerprint(&self) -> &[u8] {
                b"stub"
            }
        }
        let plugin: Arc<dyn PluginRule> = Arc::new(StubPlugin(RuleMeta::new(
            "acme/plugin",
            Severity::Warning,
            Vec::new(),
        )));
        let plugins = vec![plugin];

        let active = tzlint_core::resolve_plugins(&BTreeMap::new(), None, &plugins);
        assert_eq!(active.len(), 1, "listed plugin is active by default");
        let mut disabled = BTreeMap::new();
        disabled.insert(tzlint_pdk::RuleId::from("acme/plugin"), RuleSetting::Off);
        assert!(tzlint_core::resolve_plugins(&disabled, None, &plugins).is_empty());
        let mut enabled = BTreeMap::new();
        enabled.insert(
            tzlint_pdk::RuleId::from("acme/plugin"),
            RuleSetting::On {
                severity: None,
                options: Value::Null,
            },
        );
        assert_eq!(
            tzlint_core::resolve_plugins(&enabled, None, &plugins).len(),
            1
        );

        // Opt-in built-in mode does not turn off configured plugins.
        let opt_in = Config::parse(r#"{"default-rules":false}"#, ConfigFormat::Json).unwrap();
        assert_eq!(
            tzlint_core::resolve_plugins(&opt_in.rules, opt_in.document_lang(), &plugins).len(),
            1
        );
    }

    #[test]
    fn uri_extension_mapping_handles_case_queries_and_percent_escaping() {
        assert_eq!(document_extension_for_uri("file:///tmp/a.md"), None);
        assert_eq!(document_extension_for_uri("file:///tmp/a.CSV"), Some("csv"));
        assert_eq!(document_extension_for_uri("file:///tmp/a.TsV"), Some("tsv"));
        assert_eq!(
            document_extension_for_uri("file:///tmp/a.csv?version=1"),
            Some("csv")
        );
        assert_eq!(
            document_extension_for_uri("file:///tmp/a%2Ecsv"),
            Some("csv")
        );
        assert_eq!(document_extension_for_uri("untitled:Untitled-1"), None);
    }

    #[test]
    fn error_responses_have_the_right_codes() {
        let mut server = initialized_server("{}");

        let malformed = server
            .handle_message("{ not valid json")
            .into_iter()
            .map(|body| serde_json::from_str::<Value>(&body).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(malformed[0]["error"]["code"], -32700);
        assert_eq!(malformed[0]["id"], Value::Null);

        let invalid_params = call(
            &mut server,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "textDocument/codeAction",
                "params": {"textDocument": {}}
            }),
        );
        assert_eq!(invalid_params[0]["error"]["code"], -32602);
        assert_eq!(invalid_params[0]["id"], 7);

        let unknown_request = call(
            &mut server,
            json!({"jsonrpc":"2.0","id":"abc","method":"workspace/nope","params":{}}),
        );
        assert_eq!(unknown_request[0]["error"]["code"], -32601);
        assert_eq!(unknown_request[0]["id"], "abc");

        let unknown_notification = call(
            &mut server,
            json!({"jsonrpc":"2.0","method":"workspace/nope","params":{}}),
        );
        assert!(unknown_notification.is_empty());
    }

    #[test]
    fn shutdown_and_exit_yield_exit_code_zero() {
        let mut input = Vec::new();
        input.extend_from_slice(&encode_frame(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}).to_string(),
        ));
        input.extend_from_slice(&encode_frame(
            &json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}).to_string(),
        ));
        input.extend_from_slice(&encode_frame(
            &json!({"jsonrpc":"2.0","method":"exit"}).to_string(),
        ));
        let mut reader = Cursor::new(input);
        let mut output = Vec::new();
        let code = run_streams(server_from_json("{}"), &mut reader, &mut output);
        assert_eq!(code, 0);
        // Both requests produced framed responses.
        let mut pos = 0usize;
        let mut frames = 0usize;
        while let Some((body, next)) = parse_next_frame(&output, pos).unwrap() {
            pos = next;
            let value: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(value["jsonrpc"], "2.0");
            frames += 1;
        }
        assert_eq!(frames, 2);
    }

    #[test]
    fn exit_without_shutdown_and_eof_yield_exit_code_one() {
        let mut input = Vec::new();
        input.extend_from_slice(&encode_frame(
            &json!({"jsonrpc":"2.0","method":"exit"}).to_string(),
        ));
        let mut reader = Cursor::new(input);
        let mut output = Vec::new();
        let code = run_streams(server_from_json("{}"), &mut reader, &mut output);
        assert_eq!(code, 1);

        let mut empty = Cursor::new(Vec::new());
        let mut output = Vec::new();
        let code = run_streams(server_from_json("{}"), &mut empty, &mut output);
        assert_eq!(code, 1);
    }

    fn quickfix_action_for_fixes(text: &str, fixes: Vec<tzlint_pdk::Fix>) -> Option<Value> {
        let mut server = initialized_server("{}");
        let uri = "file:///tmp/a.md";
        server.docs.insert(uri.to_string(), text.to_string());
        let mut diagnostic = Diagnostic::new(
            "acme/plugin",
            Severity::Warning,
            Span::new(0, 1),
            "plugin diagnostic",
        );
        diagnostic.fixes = fixes;
        server.diags.insert(uri.to_string(), vec![diagnostic]);
        let request = CodeActionRequest {
            uri: uri.to_string(),
            start: Position {
                line: 0,
                character: 0,
            },
            end: Position {
                line: 0,
                character: 100,
            },
        };
        server
            .code_actions(&request)
            .into_iter()
            .find(|action| action["kind"] == "quickfix")
    }

    #[test]
    fn code_actions_skip_inverted_out_of_bounds_and_mid_char_fixes() {
        use tzlint_pdk::Fix;

        let cases = [
            ("abcdef", Fix::replace(Span::new(3, 1), "bad")),
            ("abcdef", Fix::replace(Span::new(0, 999), "bad")),
            ("あx", Fix::replace(Span::new(1, 2), "bad")),
        ];
        for (text, fix) in cases {
            let action = quickfix_action_for_fixes(text, vec![fix]);
            assert!(
                action.is_none(),
                "invalid fix must not produce a quickfix for text {text:?}: {action:?}"
            );
        }
    }

    #[test]
    fn code_actions_select_longest_non_overlapping_fixes() {
        use tzlint_pdk::Fix;

        let action = quickfix_action_for_fixes(
            "abcdef",
            vec![
                Fix::replace(Span::new(0, 2), "short"),
                Fix::replace(Span::new(0, 4), "LONG"),
                Fix::replace(Span::new(2, 5), "overlap"),
                Fix::replace(Span::new(5, 6), "Z"),
            ],
        )
        .expect("valid non-overlapping subset must produce a quickfix");
        let edits = action["edit"]["changes"]["file:///tmp/a.md"]
            .as_array()
            .expect("edits array");
        assert_eq!(edits.len(), 2, "{edits:?}");
        assert_eq!(edits[0]["newText"], "LONG");
        assert_eq!(
            edits[0]["range"],
            json!({"start":{"line":0,"character":0},"end":{"line":0,"character":4}})
        );
        assert_eq!(edits[1]["newText"], "Z");
        assert_eq!(
            edits[1]["range"],
            json!({"start":{"line":0,"character":5},"end":{"line":0,"character":6}})
        );
    }

    #[test]
    fn publish_diagnostics_clamps_inverted_span_to_non_reversed_range() {
        let server = server_from_json("{}");
        let diagnostic = Diagnostic::new(
            "acme/plugin",
            Severity::Warning,
            Span::new(5, 2),
            "inverted",
        );
        let published: Value = serde_json::from_str(&server.publish_diagnostics_json(
            "file:///tmp/a.md",
            "abcdef",
            &[diagnostic],
        ))
        .unwrap();
        assert_eq!(
            published["params"]["diagnostics"][0]["range"],
            json!({"start":{"line":0,"character":5},"end":{"line":0,"character":5}})
        );
    }

    #[test]
    fn plugin_resolution_forwards_resolved_message_language_base_and_column() {
        use std::sync::Mutex;

        struct LocaleRecordingPlugin {
            meta: RuleMeta,
            seen: Mutex<Vec<Option<String>>>,
        }
        impl PluginRule for LocaleRecordingPlugin {
            fn metas(&self) -> &[RuleMeta] {
                std::slice::from_ref(&self.meta)
            }
            fn lint_archive(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
            ) -> Result<Vec<Diagnostic>, String> {
                Err(String::from(
                    "lint_archive fallback must not be called when lint_archive_with_options is overridden",
                ))
            }
            fn lint_archive_with_options(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
                active: &[PluginRuleConfig],
                message_language: Option<&str>,
            ) -> Result<Vec<Diagnostic>, String> {
                self.seen
                    .lock()
                    .unwrap()
                    .push(message_language.map(str::to_owned));
                Ok(active
                    .iter()
                    .map(|cfg| {
                        Diagnostic::new(
                            cfg.rule_id.clone(),
                            cfg.severity,
                            Span::new(0, 1),
                            "locale",
                        )
                    })
                    .collect())
            }
        }

        let new_plugin = || {
            Arc::new(LocaleRecordingPlugin {
                meta: RuleMeta::new("acme/locale", Severity::Warning, Vec::new()),
                seen: Mutex::new(Vec::new()),
            })
        };

        for (config_json, expected) in [
            (r#"{"message-language":"en"}"#, "en"),
            (r#"{"language":"ko"}"#, "en"),
            (r#"{"language":"ja"}"#, "ja"),
            (r#"{}"#, "ja"),
        ] {
            let plugin = new_plugin();
            let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
            let server = LspServer::new_with_plugins(
                config,
                None,
                vec![Arc::clone(&plugin) as Arc<dyn PluginRule>],
            );
            let diags = server.lint_for_uri("file:///tmp/a.md", "x\n");
            assert!(
                diags.iter().any(|d| d.rule_id.as_str() == "acme/locale"),
                "config={config_json}: {diags:?}"
            );
            let seen = plugin.seen.lock().unwrap().clone();
            assert_eq!(
                seen,
                vec![Some(String::from(expected))],
                "config={config_json}"
            );
        }

        // A CSV column overlay overrides the base rule set and must still carry the resolved
        // message language into its plugins.
        let plugin = new_plugin();
        let config = Config::parse(
            r#"{
                "language": "ko",
                "rules": { "acme/locale": false },
                "formats": {
                    "csv": {
                        "header": true,
                        "columns": {
                            "body": { "parse-mode": "plain", "rules": { "acme/locale": true } }
                        }
                    }
                }
            }"#,
            ConfigFormat::Json,
        )
        .unwrap();
        let server = LspServer::new_with_plugins(
            config,
            None,
            vec![Arc::clone(&plugin) as Arc<dyn PluginRule>],
        );
        let diags = server.lint_for_uri("file:///tmp/data.csv", "id,body\n1,x\n");
        assert!(
            diags.iter().any(|d| d.rule_id.as_str() == "acme/locale"),
            "{diags:?}"
        );
        let seen = plugin.seen.lock().unwrap().clone();
        assert_eq!(seen, vec![Some(String::from("en"))]);
    }

    #[test]
    fn multi_rule_plugin_filters_disabled_rules_and_overrides_severity() {
        struct MultiRulePlugin {
            metas: Vec<RuleMeta>,
        }
        impl PluginRule for MultiRulePlugin {
            fn metas(&self) -> &[RuleMeta] {
                &self.metas
            }
            fn lint_archive(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
            ) -> Result<Vec<Diagnostic>, String> {
                Ok(vec![
                    Diagnostic::new("acme/keep", Severity::Warning, Span::new(0, 1), "keep"),
                    Diagnostic::new("acme/off", Severity::Warning, Span::new(0, 1), "off"),
                    Diagnostic::new("acme/err", Severity::Warning, Span::new(0, 1), "err"),
                ])
            }
        }
        let plugin = Arc::new(MultiRulePlugin {
            metas: vec![
                RuleMeta::new(
                    "acme/keep",
                    Severity::Warning,
                    vec![tzlint_ast::NodeKind::TEXT],
                ),
                RuleMeta::new(
                    "acme/off",
                    Severity::Warning,
                    vec![tzlint_ast::NodeKind::TEXT],
                ),
                RuleMeta::new(
                    "acme/err",
                    Severity::Warning,
                    vec![tzlint_ast::NodeKind::TEXT],
                ),
            ],
        });
        let config = Config::parse(
            r#"{
                "rules": {
                    "acme/off": false,
                    "acme/err": { "severity": "error" }
                }
            }"#,
            ConfigFormat::Json,
        )
        .unwrap();
        let server = LspServer::new_with_plugins(config, None, vec![plugin]);
        let diagnostics = server.lint_for_uri("file:///tmp/a.md", "# 見出し\n\n本文。\n");
        let plugin_diags: Vec<_> = diagnostics
            .iter()
            .filter(|d| d.rule_id.as_str().starts_with("acme/"))
            .map(|d| (d.rule_id.as_str(), d.severity))
            .collect();
        assert_eq!(
            plugin_diags,
            vec![
                ("acme/err", Severity::Error),
                ("acme/keep", Severity::Warning),
            ]
        );
    }

    #[test]
    fn new_with_plugins_honors_default_off_skips_disabled_and_propagates_column_options() {
        struct ConfigAwarePack {
            metas: Vec<RuleMeta>,
        }
        impl PluginRule for ConfigAwarePack {
            fn metas(&self) -> &[RuleMeta] {
                &self.metas
            }
            fn lint_archive(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
            ) -> Result<Vec<Diagnostic>, String> {
                Err(String::from(
                    "lint_archive fallback must not be called when lint_archive_with_config is overridden",
                ))
            }
            fn lint_archive_with_config(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
                active: &[PluginRuleConfig],
            ) -> Result<Vec<Diagnostic>, String> {
                let mut out = Vec::new();
                for cfg in active {
                    if cfg.rule_id.as_str() == "acme/disabled-trap" {
                        return Err(String::from("disabled rule must never execute"));
                    }
                    let msg = cfg
                        .options_json
                        .clone()
                        .unwrap_or_else(|| String::from("none"));
                    out.push(Diagnostic::new(
                        cfg.rule_id.clone(),
                        cfg.severity,
                        Span::new(0, 1),
                        msg,
                    ));
                }
                Ok(out)
            }
        }

        let pack = Arc::new(ConfigAwarePack {
            metas: vec![
                RuleMeta::new(
                    "acme/on",
                    Severity::Warning,
                    vec![tzlint_ast::NodeKind::TEXT],
                ),
                RuleMeta::new(
                    "acme/opt-in",
                    Severity::Warning,
                    vec![tzlint_ast::NodeKind::TEXT],
                )
                .default_off(),
                RuleMeta::new(
                    "acme/disabled-trap",
                    Severity::Warning,
                    vec![tzlint_ast::NodeKind::TEXT],
                ),
            ],
        });

        let config = Config::parse(
            r#"{
                "rules": {
                    "acme/disabled-trap": false
                },
                "formats": {
                    "csv": {
                        "header": true,
                        "columns": {
                            "title": {
                                "parse-mode": "plain",
                                "rules": {
                                    "acme/opt-in": {
                                        "severity": "error",
                                        "options": { "word": "BAR" }
                                    }
                                }
                            },
                            "body": {
                                "parse-mode": "plain"
                            }
                        }
                    }
                }
            }"#,
            ConfigFormat::Json,
        )
        .unwrap();
        let server = LspServer::new_with_plugins(config, None, vec![pack]);

        // Markdown: only `acme/on` runs (`acme/opt-in` stays off, `acme/disabled-trap` never runs).
        let md_diags: Vec<_> = server
            .lint_for_uri("file:///tmp/a.md", "hello\n")
            .into_iter()
            .filter(|d| d.rule_id.as_str().starts_with("acme/"))
            .collect();
        assert_eq!(md_diags.len(), 1);
        assert_eq!(md_diags[0].rule_id.as_str(), "acme/on");

        // CSV: `title` column enables `acme/opt-in` with options + error severity;
        // `body` column keeps `acme/opt-in` disabled.
        let csv_diags: Vec<_> = server
            .lint_for_uri("file:///tmp/a.csv", "title,body\nhello,world\n")
            .into_iter()
            .filter(|d| d.rule_id.as_str().starts_with("acme/"))
            .collect();
        let opt_in: Vec<_> = csv_diags
            .iter()
            .filter(|d| d.rule_id.as_str() == "acme/opt-in")
            .collect();
        assert_eq!(opt_in.len(), 1);
        assert_eq!(opt_in[0].severity, Severity::Error);
        assert_eq!(opt_in[0].message, r#"{"word":"BAR"}"#);
    }

    #[test]
    fn prh_and_ja_prh_alias_work_for_non_japanese_languages_with_english_messages() {
        for rule_key in ["prh", "ja-prh"] {
            for lang in ["ko", "zh", "en"] {
                let config_json = format!(
                    r#"{{
                        "language": "{lang}",
                        "default-rules": false,
                        "rules": {{
                            "{rule_key}": {{
                                "options": {{
                                    "terms": [{{ "expected": "JavaScript", "patterns": ["Javascript"] }}]
                                }}
                            }}
                        }}
                    }}"#
                );
                let server = server_from_json(&config_json);
                let diags = server.lint_for_uri("file:///tmp/a.md", "# Title\n\nUse Javascript.\n");
                assert_eq!(diags.len(), 1, "rule_key={rule_key} lang={lang}: {diags:?}");
                assert_eq!(
                    diags[0].rule_id.as_str(),
                    "prh",
                    "rule_key={rule_key} lang={lang}"
                );
                assert_eq!(
                    diags[0].message, "Terminology: use \"JavaScript\" instead of \"Javascript\".",
                    "rule_key={rule_key} lang={lang}"
                );
            }
        }
    }

    #[test]
    fn chinese_document_does_not_run_max_kanji_continuous_len() {
        let server = server_from_json(
            r#"{
                "language": "zh",
                "default-rules": false,
                "rules": { "max-kanji-continuous-len": true }
            }"#,
        );
        let diags = server.lint_for_uri("file:///tmp/a.md", "这是一个很长的连续汉字测试句子。\n");
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn message_language_en_localizes_neutral_rules_for_ja_documents() {
        let server = server_from_json(
            r#"{
                "language": "ja",
                "message-language": "en",
                "default-rules": false,
                "rules": {
                    "prh": {
                        "options": {
                            "terms": [
                                { "expected": "JavaScript", "patterns": ["Javascript"] },
                                { "patterns": ["TODO"], "autofix": false }
                            ]
                        }
                    },
                    "no-exclamation-question-mark": true,
                    "no-invalid-control-character": true,
                    "no-mixed-zenkaku-hankaku-alphabet": true
                }
            }"#,
        );
        let diags = server.lint_for_uri(
            "file:///tmp/a.md",
            "# 見出し\n\nJavascript TODO! a\u{0000}b AＢC\n",
        );
        let messages: Vec<(&str, &str)> = diags
            .iter()
            .map(|d| (d.rule_id.as_str(), d.message.as_str()))
            .collect();
        assert!(
            messages.contains(&(
                "prh",
                "Terminology: use \"JavaScript\" instead of \"Javascript\"."
            )),
            "{messages:?}"
        );
        assert!(
            messages.contains(&("prh", "Prohibited expression: avoid using \"TODO\".")),
            "{messages:?}"
        );
        assert!(
            messages.contains(&(
                "no-exclamation-question-mark",
                "Avoid using \"!\" in technical writing."
            )),
            "{messages:?}"
        );
        assert!(
            messages.contains(&(
                "no-invalid-control-character",
                "Invalid control character U+0000 found."
            )),
            "{messages:?}"
        );
        assert!(
            messages.contains(&(
                "no-mixed-zenkaku-hankaku-alphabet",
                "Mixed half-width and full-width Latin letters; standardize on half-width Latin letters (the majority in this document)."
            )),
            "{messages:?}"
        );
    }

    #[test]
    fn csv_column_overlay_prh_alias_uses_message_locale() {
        let server = server_from_json(
            r#"{
                "default-rules": false,
                "language": "en",
                "formats": {
                    "csv": {
                        "header": true,
                        "columns": {
                            "body": {
                                "parse-mode": "plain",
                                "rules": {
                                    "prh": {
                                        "options": {
                                            "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }]
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }"#,
        );
        let diags = server.lint_for_uri("file:///tmp/data.csv", "id,body\n1,Use Javascript\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].rule_id.as_str(), "prh");
        assert_eq!(
            diags[0].message,
            "Terminology: use \"JavaScript\" instead of \"Javascript\"."
        );
    }

    #[test]
    fn framing_error_emits_parse_error_and_returns_nonzero() {
        let mut reader = Cursor::new(b"not-a-header\r\n\r\n".to_vec());
        let mut output = Vec::new();
        let code = run_streams(server_from_json("{}"), &mut reader, &mut output);
        assert_eq!(code, 1);
        let (body, _) = parse_next_frame(&output, 0).unwrap().unwrap();
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["error"]["code"], -32700);
    }
}
