//! Guest-side calling-convention shims for the TsuzuLint plugin ABI.
//!
//! This module bridges the ergonomic PDK model ([`Rule`](crate::Rule),
//! [`Diagnostic`](crate::Diagnostic), [`RuleMeta`](crate::RuleMeta)) to the
//! shared-memory wire format defined by `tzlint_abi`: it converts metadata and diagnostics
//! to their archived wire envelopes, runs active rules over a host-written AST with the
//! same pre-order traversal and morphology gating as the native engine, encodes responses
//! in symmetric `"TZLD"` interface directories, and provides the 16-byte-aligned guest
//! allocator plus the [`export_plugin!`] / [`export_plugin_pack!`] macros that emit the
//! five `tzlint_*` C ABI exports.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::alloc::Layout;

use tzlint_abi::wire::ArchivedWireSeverity;
use tzlint_abi::{
    AST_CORE_MAJOR, AST_CORE_MINOR, AlignedVec, BoundaryError, IFACE_AST_CORE, IFACE_MORPHOLOGY,
    InterfaceDirView, InterfaceRequirement, LintResponseV1, MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR,
    PluginMetaV1, WireApplicability, WireDiagnostic, WireFix, WireRuleMeta, WireSeverity,
};
use tzlint_ast::ArchivedAst;
use tzlint_ast::NodeId;
use tzlint_ast::morphology::ArchivedMorphologyV1;

use crate::{Applicability, Context, Diagnostic, DocIndex, NodeRef, Rule, RuleMeta, Severity};

/// Alignment in bytes of every buffer returned to the host.
///
/// Matches the interface-directory payload alignment so a directory allocated through
/// [`guest_alloc`] satisfies the alignment required by the archived AST it carries.
pub const GUEST_ALIGN: usize = tzlint_abi::DIR_PAYLOAD_ALIGN;

fn severity_to_wire(severity: Severity) -> WireSeverity {
    match severity {
        Severity::Error => WireSeverity::Error,
        Severity::Warning => WireSeverity::Warning,
        Severity::Info => WireSeverity::Info,
        Severity::Hint => WireSeverity::Hint,
    }
}

fn severity_from_wire(severity: &ArchivedWireSeverity) -> Severity {
    match severity {
        ArchivedWireSeverity::Error => Severity::Error,
        ArchivedWireSeverity::Warning => Severity::Warning,
        ArchivedWireSeverity::Info => Severity::Info,
        ArchivedWireSeverity::Hint => Severity::Hint,
    }
}

/// Convert PDK rule metadata into a single [`WireRuleMeta`] record.
///
/// Every rule requires `ast-core`; a rule that declares
/// [`needs_morphology`](RuleMeta::needs_morphology) additionally requires `morphology`.
#[must_use]
pub fn rule_meta_to_wire(
    meta: &RuleMeta,
    description: &str,
    default_enabled: bool,
) -> WireRuleMeta {
    let mut requires_interfaces = Vec::with_capacity(2);
    requires_interfaces.push(InterfaceRequirement {
        name: String::from(IFACE_AST_CORE),
        major: AST_CORE_MAJOR,
        minor: AST_CORE_MINOR,
    });
    if meta.needs_morphology() {
        requires_interfaces.push(InterfaceRequirement {
            name: String::from(IFACE_MORPHOLOGY),
            major: MORPHOLOGY_MAJOR,
            minor: MORPHOLOGY_MINOR,
        });
    }

    let applicability = match meta.applicability() {
        Applicability::Neutral => WireApplicability::Universal,
        Applicability::Languages(langs) => WireApplicability::Languages(langs.clone()),
    };

    WireRuleMeta {
        rule_id: String::from(meta.id.as_str()),
        description: String::from(description),
        default_severity: severity_to_wire(meta.default_severity),
        default_enabled,
        requires_interfaces,
        node_kinds: meta.node_kinds.clone(),
        applicability,
    }
}

/// Convert a static rule entry slice into multi-rule pack metadata.
#[must_use]
pub fn pack_meta_to_wire(entries: &[PluginRuleEntry<'_>], plugin_version: &str) -> PluginMetaV1 {
    PluginMetaV1 {
        plugin_version: String::from(plugin_version),
        rules: entries
            .iter()
            .map(|entry| {
                rule_meta_to_wire(entry.rule.meta(), entry.description, entry.default_enabled)
            })
            .collect(),
    }
}

/// One rule entry in a static metadata pack listing.
pub struct PluginRuleEntry<'a> {
    /// The rule whose metadata is reported.
    pub rule: &'a dyn Rule,
    /// Human-readable rule description.
    pub description: &'a str,
    /// Whether this rule runs when no explicit run configuration is supplied.
    pub default_enabled: bool,
}

impl<'a> PluginRuleEntry<'a> {
    /// Create an entry whose `default_enabled` inherits from `rule.meta().is_default_enabled()`.
    pub fn new(rule: &'a dyn Rule, description: &'a str) -> Self {
        Self {
            rule,
            description,
            default_enabled: rule.meta().is_default_enabled(),
        }
    }

    /// Mark this entry as disabled by default.
    #[must_use]
    pub fn default_off(mut self) -> Self {
        self.default_enabled = false;
        self
    }
}

/// Convert PDK diagnostics into a lint response with no plugin-level error.
#[must_use]
pub fn diagnostics_to_wire(diagnostics: Vec<Diagnostic>) -> LintResponseV1 {
    let diagnostics = diagnostics
        .into_iter()
        .map(|diagnostic| WireDiagnostic {
            rule_id: String::from(diagnostic.rule_id.as_str()),
            severity: severity_to_wire(diagnostic.severity),
            span: diagnostic.span,
            message: diagnostic.message,
            fixes: diagnostic
                .fixes
                .into_iter()
                .map(|fix| WireFix {
                    span: fix.span,
                    replacement: fix.replacement,
                })
                .collect(),
        })
        .collect();
    LintResponseV1 {
        diagnostics,
        error: None,
    }
}

/// Build a lint response that carries a plugin-level error message.
#[must_use]
pub fn error_response(message: impl Into<String>) -> LintResponseV1 {
    LintResponseV1 {
        diagnostics: Vec::new(),
        error: Some(message.into()),
    }
}

/// Box a rule into the stable trait object used by pack descriptors.
pub fn box_rule<R: Rule + 'static>(rule: R) -> Box<dyn Rule> {
    Box::new(rule)
}

/// Owned lazy constructor for a static rule in a plugin pack.
pub type PackRuleConstructor = Box<dyn Fn() -> Box<dyn Rule>>;

/// Owned factory that constructs a rule from optional JSON options.
pub type PackRuleFactory = Box<dyn Fn(Option<&str>) -> Result<Box<dyn Rule>, String>>;

/// Descriptor for one rule in a plugin pack.
///
/// A rule can be supplied statically (borrowed, owned, or lazily constructed) or built on
/// demand from optional options JSON via a [`PackRuleFactory`]. Supplying an optional
/// static `id` via [`with_id`](Self::with_id) lets the guest skip constructing inactive
/// rules altogether when `run-config` is present.
///
/// The `default_enabled` field is `Option<bool>`: `None` inherits
/// [`RuleMeta::is_default_enabled`](crate::RuleMeta::is_default_enabled), while `Some(true)`
/// or `Some(false)` overrides it (and `Some(false)` skips constructing lazy/factory rules
/// when no `run-config` is supplied).
pub enum RuleDescriptor<'a> {
    /// A borrowed static rule.
    Borrowed(&'a dyn Rule, Option<bool>),
    /// An owned static rule.
    Owned(Box<dyn Rule>, Option<bool>),
    /// A lazily constructed static rule.
    Lazy {
        /// Optional static rule id for zero-construction skipping when inactive.
        id: Option<&'a str>,
        /// Constructor invoked only when this rule must be inspected or executed.
        constructor: PackRuleConstructor,
        /// Explicit `default_enabled` override, or `None` to inherit `rule.meta().is_default_enabled()`.
        default_enabled: Option<bool>,
    },
    /// A factory invoked with the per-rule options JSON.
    Factory {
        /// Optional static rule id for zero-probe skipping when inactive.
        id: Option<&'a str>,
        /// Factory that builds the rule for one lint pass.
        factory: PackRuleFactory,
        /// Explicit `default_enabled` override, or `None` to inherit `rule.meta().is_default_enabled()`.
        default_enabled: Option<bool>,
    },
}

impl<'a> RuleDescriptor<'a> {
    /// Wrap an owned static rule evaluated into the descriptor.
    pub fn from_rule<R: Rule + 'static>(rule: R, default_enabled: impl Into<Option<bool>>) -> Self {
        Self::Owned(Box::new(rule), default_enabled.into())
    }

    /// Wrap a borrowed static rule.
    pub fn from_ref(rule: &'a dyn Rule, default_enabled: impl Into<Option<bool>>) -> Self {
        Self::Borrowed(rule, default_enabled.into())
    }

    /// Wrap a lazily constructed static rule.
    pub fn from_lazy<F>(constructor: F, default_enabled: impl Into<Option<bool>>) -> Self
    where
        F: Fn() -> Box<dyn Rule> + 'static,
    {
        Self::Lazy {
            id: None,
            constructor: Box::new(constructor),
            default_enabled: default_enabled.into(),
        }
    }

    /// Wrap an options-aware factory.
    pub fn from_factory<F>(factory: F, default_enabled: impl Into<Option<bool>>) -> Self
    where
        F: Fn(Option<&str>) -> Result<Box<dyn Rule>, String> + 'static,
    {
        Self::Factory {
            id: None,
            factory: Box::new(factory),
            default_enabled: default_enabled.into(),
        }
    }

    /// Attach a static rule id to a lazy or factory descriptor so inactive rules are skipped
    /// without invoking their constructor or probing `factory(None)`.
    #[must_use]
    pub fn with_id(mut self, rule_id: &'a str) -> Self {
        match &mut self {
            Self::Lazy { id, .. } | Self::Factory { id, .. } => {
                *id = Some(rule_id);
            }
            Self::Borrowed(_, _) | Self::Owned(_, _) => {}
        }
        self
    }

    fn default_enabled_override(&self) -> Option<bool> {
        match self {
            Self::Borrowed(_, default_enabled)
            | Self::Owned(_, default_enabled)
            | Self::Lazy {
                default_enabled, ..
            }
            | Self::Factory {
                default_enabled, ..
            } => *default_enabled,
        }
    }
}

fn preorder_node_ids(ast: &ArchivedAst) -> Vec<NodeId> {
    let mut preorder: Vec<NodeId> = Vec::with_capacity(ast.len());
    let Some(root) = NodeRef::root(ast) else {
        return preorder;
    };
    let mut visited = vec![false; ast.len()];
    if let Some(slot) = visited.get_mut(root.id().0 as usize) {
        *slot = true;
    }
    let mut stack: Vec<NodeId> = Vec::new();
    stack.push(root.id());
    while let Some(id) = stack.pop() {
        preorder.push(id);
        let Some(node) = NodeRef::at(ast, id) else {
            continue;
        };
        let start = stack.len();
        for child in node.children() {
            let child_id = child.id();
            if let Some(slot) = visited.get_mut(child_id.0 as usize)
                && !*slot
            {
                *slot = true;
                stack.push(child_id);
            }
        }
        // Reverse just the newly pushed siblings so the LIFO stack pops them
        // left-to-right (true pre-order traversal).
        if let Some(tail) = stack.get_mut(start..) {
            tail.reverse();
        }
    }
    preorder
}

/// Run a pack of rules over a host-written archived AST with native-engine semantics.
///
/// A single pre-order traversal and a single [`DocIndex`] are shared by every runnable
/// rule. Rules whose metadata requires morphology are filtered out when `morphology` is
/// absent; if no runnable rules remain the AST is not walked at all. Each rule receives its
/// own [`Context`] with the shared index, its optional options JSON, and (only when it
/// declares `needs_morphology`) the morphology table. Diagnostics from all rules are
/// combined and sorted by [`Diagnostic::sort_key`].
#[must_use]
pub fn run_rules_on_ast<'ast>(
    rules: &[(&dyn Rule, Severity, Option<&'ast str>)],
    ast: &'ast ArchivedAst,
    morphology: Option<&'ast ArchivedMorphologyV1>,
) -> Vec<Diagnostic> {
    run_rules_on_ast_with_message_language(rules, ast, morphology, None)
}

/// Shared traversal implementation that also threads the resolved message-language tag into
/// every rule's [`Context`].
fn run_rules_on_ast_with_message_language<'ast>(
    rules: &[(&dyn Rule, Severity, Option<&'ast str>)],
    ast: &'ast ArchivedAst,
    morphology: Option<&'ast ArchivedMorphologyV1>,
    message_language: Option<&'ast str>,
) -> Vec<Diagnostic> {
    let mut runnable: Vec<(&dyn Rule, Severity, Option<&'ast str>, &RuleMeta)> =
        Vec::with_capacity(rules.len());
    for &(rule, severity, options_json) in rules {
        let meta = rule.meta();
        if meta.needs_morphology() && morphology.is_none() {
            continue;
        }
        runnable.push((rule, severity, options_json, meta));
    }
    if runnable.is_empty() {
        return Vec::new();
    }

    let preorder = preorder_node_ids(ast);
    let doc_index = DocIndex::build(ast, preorder);

    let mut contexts = Vec::with_capacity(runnable.len());
    for &(_, severity, options_json, meta) in &runnable {
        let mut cx = Context::new(ast, meta.id.clone(), severity)
            .with_doc_index(&doc_index)
            .with_message_language(message_language);
        if let Some(options) = options_json {
            cx = cx.with_rule_options_json(options);
        }
        if meta.uses_morphology()
            && let Some(table) = morphology
        {
            cx = cx.with_morphology(table);
        }
        contexts.push(cx);
    }

    for &id in doc_index.preorder() {
        let Some(node) = NodeRef::at(ast, id) else {
            continue;
        };
        let kind = node.kind();
        for (cx, &(rule, _, _, meta)) in contexts.iter_mut().zip(runnable.iter()) {
            if meta.visits(kind) {
                rule.check(node, cx);
            }
        }
    }
    for (cx, &(rule, _, _, _)) in contexts.iter_mut().zip(runnable.iter()) {
        rule.finish(cx);
    }

    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    for cx in contexts {
        diagnostics.extend(cx.into_diagnostics());
    }
    diagnostics.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    diagnostics
}

/// Run `rule` over a host-written archived AST with native-engine semantics.
///
/// This is a single-rule wrapper around [`run_rules_on_ast`].
#[must_use]
pub fn run_rule_on_ast<'ast>(
    rule: &dyn Rule,
    ast: &'ast ArchivedAst,
    morphology: Option<&'ast ArchivedMorphologyV1>,
) -> Vec<Diagnostic> {
    let severity = rule.meta().default_severity;
    run_rules_on_ast(&[(rule, severity, None)], ast, morphology)
}

/// Encode pack metadata as a symmetric `"TZLD"` directory carrying `plugin-meta`.
///
/// # Errors
///
/// Returns [`BoundaryError`] if the metadata archive or interface directory cannot be
/// built.
pub fn handle_meta(
    entries: &[PluginRuleEntry<'_>],
    plugin_version: &str,
) -> Result<AlignedVec, BoundaryError> {
    let meta = pack_meta_to_wire(entries, plugin_version);
    tzlint_abi::encode_meta_directory(&meta)
}

enum RuleSlot<'a> {
    Static(&'a dyn Rule),
    Owned(Box<dyn Rule>),
}

impl RuleSlot<'_> {
    fn as_rule(&self) -> &dyn Rule {
        match self {
            Self::Static(rule) => *rule,
            Self::Owned(rule) => rule.as_ref(),
        }
    }
}

fn encode_response_dir(response: &LintResponseV1) -> AlignedVec {
    tzlint_abi::encode_response_directory(response).unwrap_or_else(|_| AlignedVec::new())
}

#[allow(unsafe_code)]
unsafe fn lint_pack(
    descriptors: &[RuleDescriptor<'_>],
    dir_bytes: &[u8],
) -> Result<LintResponseV1, String> {
    let view = InterfaceDirView::parse(dir_bytes)
        .map_err(|error| format!("interface directory error: {error}"))?;
    let run_config = view
        .run_config_checked()
        .map_err(|error| format!("run-config interface error: {error}"))?;
    let locale = view
        .locale_checked()
        .map_err(|error| format!("locale interface error: {error}"))?;
    let message_language = locale.map(|locale| locale.message_language.as_str());

    let mut selected: Vec<(RuleSlot<'_>, Severity, Option<&str>)> = Vec::new();
    match run_config {
        Some(config) => {
            if config.active_rules.is_empty() {
                return Ok(LintResponseV1 {
                    diagnostics: Vec::new(),
                    error: None,
                });
            }
            let mut requested: BTreeMap<&str, (Severity, Option<&str>)> = BTreeMap::new();
            for config_rule in config.active_rules.iter() {
                let rule_id = config_rule.rule_id.as_str();
                let severity = severity_from_wire(&config_rule.severity);
                let options_json = config_rule
                    .options_json
                    .as_ref()
                    .map(|value| value.as_str());
                if requested
                    .insert(rule_id, (severity, options_json))
                    .is_some()
                {
                    return Err(format!("duplicate rule_id in run-config: {rule_id}"));
                }
            }
            for descriptor in descriptors {
                if requested.is_empty() {
                    break;
                }
                match descriptor {
                    RuleDescriptor::Borrowed(rule, _) => {
                        let rule_id = rule.meta().id.as_str();
                        if let Some((severity, options_json)) = requested.remove(rule_id) {
                            selected.push((RuleSlot::Static(*rule), severity, options_json));
                        }
                    }
                    RuleDescriptor::Owned(rule, _) => {
                        let rule_id = rule.meta().id.as_str();
                        if let Some((severity, options_json)) = requested.remove(rule_id) {
                            selected.push((
                                RuleSlot::Static(rule.as_ref()),
                                severity,
                                options_json,
                            ));
                        }
                    }
                    RuleDescriptor::Lazy {
                        id, constructor, ..
                    } => {
                        if let Some(static_id) = id {
                            let Some((severity, options_json)) = requested.remove(static_id) else {
                                continue;
                            };
                            let rule = constructor();
                            if rule.meta().id.as_str() != *static_id {
                                return Err(format!(
                                    "rule descriptor declared id '{static_id}' but rule reported '{}'",
                                    rule.meta().id.as_str()
                                ));
                            }
                            selected.push((RuleSlot::Owned(rule), severity, options_json));
                        } else {
                            let rule = constructor();
                            if let Some((severity, options_json)) =
                                requested.remove(rule.meta().id.as_str())
                            {
                                selected.push((RuleSlot::Owned(rule), severity, options_json));
                            }
                        }
                    }
                    RuleDescriptor::Factory { id, factory, .. } => {
                        if let Some(static_id) = id {
                            let Some((severity, options_json)) = requested.remove(static_id) else {
                                continue;
                            };
                            let rule = factory(options_json).map_err(|message| {
                                format!("failed to construct rule '{static_id}': {message}")
                            })?;
                            if rule.meta().id.as_str() != *static_id {
                                return Err(format!(
                                    "rule descriptor declared id '{static_id}' but rule reported '{}'",
                                    rule.meta().id.as_str()
                                ));
                            }
                            selected.push((RuleSlot::Owned(rule), severity, options_json));
                        } else {
                            let probe = factory(None).map_err(|message| {
                                format!("rule descriptor metadata error: {message}")
                            })?;
                            let rule_id = probe.meta().id.as_str();
                            if let Some((severity, options_json)) = requested.remove(rule_id) {
                                let rule = match options_json {
                                    None => probe,
                                    Some(opts) => {
                                        let expected_id = String::from(rule_id);
                                        drop(probe);
                                        let rebuilt = factory(Some(opts)).map_err(|message| {
                                            format!(
                                                "failed to construct rule '{expected_id}': {message}"
                                            )
                                        })?;
                                        if rebuilt.meta().id.as_str() != expected_id {
                                            return Err(format!(
                                                "rule factory probed id '{expected_id}' but returned '{}' with options",
                                                rebuilt.meta().id.as_str()
                                            ));
                                        }
                                        rebuilt
                                    }
                                };
                                selected.push((RuleSlot::Owned(rule), severity, options_json));
                            }
                        }
                    }
                }
            }
            if let Some((missing_id, _)) = requested.iter().next() {
                return Err(format!("unknown rule_id in run-config: {missing_id}"));
            }
        }
        None => {
            for descriptor in descriptors {
                let enabled_override = descriptor.default_enabled_override();
                if enabled_override == Some(false) {
                    continue;
                }
                let (slot, severity, meta_default_enabled) = match descriptor {
                    RuleDescriptor::Borrowed(rule, _) => {
                        let meta = rule.meta();
                        (
                            RuleSlot::Static(*rule),
                            meta.default_severity,
                            meta.is_default_enabled(),
                        )
                    }
                    RuleDescriptor::Owned(rule, _) => {
                        let meta = rule.meta();
                        (
                            RuleSlot::Static(rule.as_ref()),
                            meta.default_severity,
                            meta.is_default_enabled(),
                        )
                    }
                    RuleDescriptor::Lazy {
                        id, constructor, ..
                    } => {
                        let rule = constructor();
                        if let Some(static_id) = id
                            && rule.meta().id.as_str() != *static_id
                        {
                            return Err(format!(
                                "rule descriptor declared id '{static_id}' but rule reported '{}'",
                                rule.meta().id.as_str()
                            ));
                        }
                        let severity = rule.meta().default_severity;
                        let meta_enabled = rule.meta().is_default_enabled();
                        (RuleSlot::Owned(rule), severity, meta_enabled)
                    }
                    RuleDescriptor::Factory { id, factory, .. } => {
                        let rule = factory(None)
                            .map_err(|message| format!("failed to construct rule: {message}"))?;
                        if let Some(static_id) = id
                            && rule.meta().id.as_str() != *static_id
                        {
                            return Err(format!(
                                "rule descriptor declared id '{static_id}' but rule reported '{}'",
                                rule.meta().id.as_str()
                            ));
                        }
                        let severity = rule.meta().default_severity;
                        let meta_enabled = rule.meta().is_default_enabled();
                        (RuleSlot::Owned(rule), severity, meta_enabled)
                    }
                };
                if !enabled_override.unwrap_or(meta_default_enabled) {
                    continue;
                }
                selected.push((slot, severity, None));
            }
        }
    }

    if selected.is_empty() {
        return Ok(LintResponseV1 {
            diagnostics: Vec::new(),
            error: None,
        });
    }

    // Guest morphology gate: only read/validate the morphology entry when at least one
    // active rule uses morphology (required or optional). A malformed or unused table is
    // otherwise ignored.
    let uses_morphology = selected
        .iter()
        .any(|(slot, _, _)| slot.as_rule().meta().uses_morphology());
    let morphology = if uses_morphology {
        view.morphology_checked()
            .map_err(|error| format!("morphology interface error: {error}"))?
    } else {
        None
    };

    // SAFETY: `dir_bytes` is the host-written request directory for the current file; the
    // `ast-core` payload was produced in-process by the host with `tzlint_ast::to_archive`.
    let ast = unsafe { view.ast_core_host_unchecked() }
        .map_err(|error| format!("ast-core interface error: {error}"))?;

    let mut rules_for_run: Vec<(&dyn Rule, Severity, Option<&str>)> =
        Vec::with_capacity(selected.len());
    for (slot, severity, options_json) in &selected {
        rules_for_run.push((slot.as_rule(), *severity, *options_json));
    }
    let diagnostics =
        run_rules_on_ast_with_message_language(&rules_for_run, ast, morphology, message_language);
    Ok(diagnostics_to_wire(diagnostics))
}

/// Lint a file described by a host-written interface directory using a plugin rule pack.
///
/// Parses the directory, reads the optional `run-config` interface, resolves the active
/// rules (or all `default_enabled` rules when no run config is present), gates morphology
/// reading to active rules that need it, reads the host-written `ast-core` archive, runs
/// the rules in a single traversal, and encodes the response as a symmetric `"TZLD"`
/// `lint-response` directory. Any boundary or factory failure becomes an error response
/// (`error: Some(..)`) instead of panicking or trapping; an empty buffer is returned only
/// if encoding that error response itself fails.
///
/// # Safety
///
/// `dir_bytes` must be the bytes of an interface directory produced by the host for the
/// current file, and its `ast-core` payload must be a valid `AstCoreV1` archive the host
/// produced in-process with `tzlint_ast::to_archive`. It must never be plugin output, a
/// cached archive, or any other untrusted bytes.
#[allow(unsafe_code)]
pub unsafe fn handle_lint_dir_pack(
    descriptors: &[RuleDescriptor<'_>],
    dir_bytes: &[u8],
) -> AlignedVec {
    let response = match unsafe { lint_pack(descriptors, dir_bytes) } {
        Ok(response) => response,
        Err(message) => error_response(message),
    };
    encode_response_dir(&response)
}

/// Lint a file with a single static rule.
///
/// Single-rule wrapper around [`handle_lint_dir_pack`]; inherits
/// [`RuleMeta::is_default_enabled`](crate::RuleMeta::is_default_enabled) when no `run-config`
/// is present and honors an explicit `run-config` when present.
///
/// # Safety
///
/// Same contract as [`handle_lint_dir_pack`].
#[allow(unsafe_code)]
pub unsafe fn handle_lint_dir(rule: &dyn Rule, dir_bytes: &[u8]) -> AlignedVec {
    let descriptor = RuleDescriptor::from_ref(rule, None);
    unsafe { handle_lint_dir_pack(&[descriptor], dir_bytes) }
}

/// Allocate a guest buffer of `len` bytes aligned to [`GUEST_ALIGN`].
///
/// Returns a null pointer when `len == 0`, when the layout is invalid, or when allocation
/// fails.
#[allow(unsafe_code)]
#[must_use]
pub fn guest_alloc(len: u32) -> *mut u8 {
    if len == 0 {
        return core::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(len as usize, GUEST_ALIGN) else {
        return core::ptr::null_mut();
    };
    // SAFETY: `len` is nonzero so the layout has non-zero size, and `GUEST_ALIGN` is a
    // power-of-two alignment. The returned pointer is either null or valid for `len` bytes.
    unsafe { alloc::alloc::alloc(layout) }
}

/// Free a buffer previously returned by [`guest_alloc`].
///
/// A null pointer or zero length is a no-op.
///
/// # Safety
///
/// If `ptr` is non-null and `len` is non-zero, `ptr` must have been returned by
/// [`guest_alloc`] with the same `len` and must not have been freed already.
#[allow(unsafe_code)]
pub unsafe fn guest_free(ptr: *mut u8, len: u32) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let Ok(layout) = Layout::from_size_align(len as usize, GUEST_ALIGN) else {
        return;
    };
    // SAFETY: the caller guarantees `ptr` is a live allocation from `guest_alloc(len)` with
    // the same layout, so deallocating with that layout is valid.
    unsafe { alloc::alloc::dealloc(ptr, layout) };
}

/// Copy `bytes` into a fresh guest-allocated buffer and return its packed `(ptr, len)`.
///
/// Returns `0` for empty input, lengths or pointers that do not fit the 32-bit wire fields
/// (always the case on 64-bit hosts), or allocation failure. The returned buffer is owned
/// by the caller and must be released with [`guest_free`] / the exported `tzlint_free`.
#[allow(unsafe_code)]
#[must_use]
pub fn copy_to_guest_packed(bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        return 0;
    }
    let Ok(len) = u32::try_from(bytes.len()) else {
        return 0;
    };
    let ptr = guest_alloc(len);
    if ptr.is_null() {
        return 0;
    }
    let Ok(ptr_u32) = u32::try_from(ptr as usize) else {
        // SAFETY: `ptr` was just allocated by `guest_alloc(len)` and has not been freed.
        unsafe { guest_free(ptr, len) };
        return 0;
    };
    // SAFETY: `ptr` points to a fresh allocation of `bytes.len()` bytes and `bytes` cannot
    // overlap the new allocation.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    tzlint_abi::pack_ptr_len(ptr_u32, len)
}

/// Internal helper macro returning `None` (inherit `RuleMeta::is_default_enabled()`) when no
/// explicit `default_enabled` override is given, or `Some($enabled)` when specified.
#[doc(hidden)]
#[macro_export]
macro_rules! __tzlint_default_enabled {
    () => {
        None
    };
    ($enabled:expr) => {
        Some($enabled)
    };
}

/// Internal helper: emit metadata collection statements for one pack entry.
#[doc(hidden)]
#[macro_export]
macro_rules! __tzlint_meta_one {
    (
        $probe:ident, $descriptions:ident, $enableds:ident,
        { $(id = $id:expr,)? rule = $rule:expr, description = $description:expr $(, default_enabled = $enabled:expr)? $(,)? }
    ) => {
        let rule = $crate::__private::box_rule($rule);
        $(
            if rule.meta().id.as_str() != $id {
                return 0;
            }
        )?
        let default_enabled = $crate::__tzlint_default_enabled!($($enabled)?)
            .unwrap_or_else(|| rule.meta().is_default_enabled());
        $probe.push(rule);
        $descriptions.push($description);
        $enableds.push(default_enabled);
    };
    (
        $probe:ident, $descriptions:ident, $enableds:ident,
        { $(id = $id:expr,)? rule_with_options = $factory:expr, description = $description:expr $(, default_enabled = $enabled:expr)? $(,)? }
    ) => {
        let rule = match ($factory)(None) {
            Ok(rule) => $crate::__private::box_rule(rule),
            Err(_) => return 0,
        };
        $(
            if rule.meta().id.as_str() != $id {
                return 0;
            }
        )?
        let default_enabled = $crate::__tzlint_default_enabled!($($enabled)?)
            .unwrap_or_else(|| rule.meta().is_default_enabled());
        $probe.push(rule);
        $descriptions.push($description);
        $enableds.push(default_enabled);
    };
}

/// Internal helper: emit descriptor construction for one pack entry.
#[doc(hidden)]
#[macro_export]
macro_rules! __tzlint_descriptor_one {
    (
        $descriptors:ident,
        { $(id = $id:expr,)? rule = $rule:expr, description = $description:expr $(, default_enabled = $enabled:expr)? $(,)? }
    ) => {
        let descriptor = $crate::guest::RuleDescriptor::from_lazy(
            move || $crate::__private::box_rule($rule),
            $crate::__tzlint_default_enabled!($($enabled)?),
        );
        $(let descriptor = descriptor.with_id($id);)?
        $descriptors.push(descriptor);
    };
    (
        $descriptors:ident,
        { $(id = $id:expr,)? rule_with_options = $factory:expr, description = $description:expr $(, default_enabled = $enabled:expr)? $(,)? }
    ) => {
        let descriptor = $crate::guest::RuleDescriptor::from_factory(
            move |options: Option<&str>| match ($factory)(options) {
                Ok(rule) => Ok($crate::__private::box_rule(rule)),
                Err(message) => Err(message),
            },
            $crate::__tzlint_default_enabled!($($enabled)?),
        );
        $(let descriptor = descriptor.with_id($id);)?
        $descriptors.push(descriptor);
    };
}

/// Export the five `tzlint_*` C ABI entry points for a multi-rule plugin pack.
///
/// Each rule entry is written in braces with optional `id = "..."` (to skip constructing
/// inactive rules when `run-config` is present), either `rule = ...` (a static rule) or
/// `rule_with_options = ...` (a factory `Fn(Option<&str>) -> Result<R, String>`), a required
/// `description = "..."`, and optional `default_enabled = false`.
///
/// ```ignore
/// tzlint_pdk::export_plugin_pack!(
///     version = "0.1.0",
///     rules = [
///         { id = "example/rule-a", rule = RuleA::new(), description = "Rule A" },
///         { id = "example/rule-b", rule = RuleB::new(), description = "Rule B", default_enabled = false },
///         { id = "example/rule-c", rule_with_options = RuleC::from_options, description = "Rule C" },
///         { rule_with_options = RuleD::from_options, description = "Rule D", default_enabled = false },
///     ],
/// );
/// ```
#[macro_export]
macro_rules! export_plugin_pack {
    (
        version = $version:expr,
        rules = [
            $(
                { $($entry:tt)* }
            ),+ $(,)?
        ] $(,)?
    ) => {
        /// Return the plugin ABI version.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub extern "C" fn tzlint_abi_version() -> u32 {
            $crate::__abi::ABI_VERSION
        }

        /// Allocate a host-visible guest buffer of `len` bytes.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub extern "C" fn tzlint_alloc(len: u32) -> u32 {
            let ptr = $crate::guest::guest_alloc(len);
            match u32::try_from(ptr as usize) {
                Ok(addr) => addr,
                Err(_) => {
                    // SAFETY: `ptr` was just allocated by `guest_alloc(len)` and has not
                    // been freed.
                    unsafe { $crate::guest::guest_free(ptr, len) };
                    0
                }
            }
        }

        /// Free a host-visible guest buffer allocated by `tzlint_alloc`.
        ///
        /// # Safety
        ///
        /// `ptr` and `len` must come from a previous `tzlint_alloc(len)` call and must not
        /// have been freed yet.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub unsafe extern "C" fn tzlint_free(ptr: u32, len: u32) {
            // SAFETY: the caller guarantees `(ptr, len)` is a live allocation from
            // `tzlint_alloc(len)`; null or zero-length pairs are a no-op.
            unsafe { $crate::guest::guest_free(ptr as usize as *mut u8, len) };
        }

        /// Return the archived pack metadata directory as a packed `(ptr, len)` buffer.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub extern "C" fn tzlint_meta() -> u64 {
            let mut probe_rules = $crate::__private::Vec::new();
            let mut descriptions = $crate::__private::Vec::new();
            let mut default_enableds = $crate::__private::Vec::new();
            $(
                $crate::__tzlint_meta_one!(
                    probe_rules,
                    descriptions,
                    default_enableds,
                    { $($entry)* }
                );
            )+
            let entries = probe_rules
                .iter()
                .zip(descriptions.iter())
                .zip(default_enableds.iter())
                .map(|((rule, description), default_enabled)| $crate::guest::PluginRuleEntry {
                    rule: rule.as_ref(),
                    description: *description,
                    default_enabled: *default_enabled,
                })
                .collect::<$crate::__private::Vec<_>>();
            match $crate::guest::handle_meta(entries.as_slice(), $version) {
                Ok(bytes) => $crate::guest::copy_to_guest_packed(bytes.as_slice()),
                Err(_) => 0,
            }
        }

        /// Lint a file described by a host-written interface directory, returning a packed
        /// `(ptr, len)` guest buffer holding the symmetric lint-response directory.
        ///
        /// # Safety
        ///
        /// `dir_ptr` and `dir_len` must describe a host-written interface directory whose
        /// `ast-core` payload is a valid `AstCoreV1` archive for the current file.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub unsafe extern "C" fn tzlint_lint(dir_ptr: u32, dir_len: u32) -> u64 {
            let dir_bytes: &[u8] = if dir_ptr == 0 || dir_len == 0 {
                &[]
            } else {
                // SAFETY: the caller guarantees `dir_ptr`/`dir_len` describe a host-written
                // directory buffer valid for `dir_len` bytes for the duration of this call.
                unsafe {
                    core::slice::from_raw_parts(dir_ptr as usize as *const u8, dir_len as usize)
                }
            };
            let mut descriptors = $crate::__private::Vec::new();
            $(
                $crate::__tzlint_descriptor_one!(descriptors, { $($entry)* });
            )+
            // SAFETY: the caller guarantees `dir_bytes` carries the host-written AST archive.
            let response = unsafe {
                $crate::guest::handle_lint_dir_pack(descriptors.as_slice(), dir_bytes)
            };
            $crate::guest::copy_to_guest_packed(response.as_slice())
        }
    };
}

/// Export the five `tzlint_*` C ABI entry points for a single-rule plugin.
///
/// Accepts either a static rule expression or an options-aware factory:
///
/// ```ignore
/// tzlint_pdk::export_plugin!(
///     rule = MyRule::new(),
///     description = "Short rule description",
///     version = "0.1.0",
/// );
/// tzlint_pdk::export_plugin!(
///     rule_with_options = MyRule::from_options,
///     description = "Options-aware rule",
///     version = "0.1.0",
///     default_enabled = false,
/// );
/// ```
#[macro_export]
macro_rules! export_plugin {
    (
        $(id = $id:expr,)?
        rule = $rule:expr,
        description = $description:expr,
        version = $version:expr
        $(, default_enabled = $enabled:expr)? $(,)?
    ) => {
        $crate::export_plugin_pack!(
            version = $version,
            rules = [
                {
                    $(id = $id,)?
                    rule = $rule,
                    description = $description
                    $(, default_enabled = $enabled)?
                },
            ],
        );
    };
    (
        $(id = $id:expr,)?
        rule_with_options = $factory:expr,
        description = $description:expr,
        version = $version:expr
        $(, default_enabled = $enabled:expr)? $(,)?
    ) => {
        $crate::export_plugin_pack!(
            version = $version,
            rules = [
                {
                    $(id = $id,)?
                    rule_with_options = $factory,
                    description = $description
                    $(, default_enabled = $enabled)?
                },
            ],
        );
    };
}

#[cfg(test)]
mod tests {
    #![allow(unsafe_code)]

    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use std::sync::Mutex;

    use tzlint_abi::wire::ArchivedWireSeverity;
    use tzlint_abi::{
        ActiveRuleConfig, ArchivedWireRuleMeta, IFACE_LOCALE, IFACE_RUN_CONFIG,
        InterfaceDirectoryBuilder, LOCALE_MAJOR, LOCALE_MINOR, LocaleV1, RUN_CONFIG_MAJOR,
        RunConfigV1, WireSeverity, to_archive_locale, to_archive_run_config,
    };
    use tzlint_ast::morphology::{Lang, access_morphology, to_archive_morphology};
    use tzlint_ast::{Ast, Node, NodeId, NodeKind, OptionNodeId, Span, to_archive};

    use super::*;
    use crate::morphology::MorphologyProvider;
    use crate::{Fix, RuleMeta, Severity, WhitespaceProvider};

    const TEST_TEXT: &str = "# Hi\n\nbody";

    fn sample_ast() -> Ast {
        let nodes = vec![
            Node {
                kind: NodeKind::ROOT,
                span: Span::new(0, 10),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(1)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::HEADING,
                span: Span::new(0, 4),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(2)),
                next_sibling: OptionNodeId::some(NodeId(3)),
            },
            Node {
                kind: NodeKind::TEXT,
                span: Span::new(2, 4),
                parent: NodeId(1),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::PARAGRAPH,
                span: Span::new(6, 10),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(4)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::TEXT,
                span: Span::new(6, 10),
                parent: NodeId(3),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            },
        ];
        Ast {
            nodes,
            text: String::from(TEST_TEXT),
            root: NodeId(0),
        }
    }

    fn directory_with(entries: &[(&str, u16, u16, &[u8])]) -> AlignedVec {
        let mut builder = InterfaceDirectoryBuilder::new();
        for &(name, major, minor, payload) in entries {
            builder.add(name, major, minor, payload).unwrap();
        }
        builder.finish_aligned().unwrap()
    }

    fn decode_diagnostics(bytes: &[u8]) -> LintResponseV1 {
        let view = InterfaceDirView::parse(bytes).unwrap();
        let archived = view.lint_response_checked().unwrap();
        let diagnostics = archived
            .diagnostics
            .iter()
            .map(|diagnostic| WireDiagnostic {
                rule_id: diagnostic.rule_id.as_str().to_owned(),
                severity: match diagnostic.severity {
                    ArchivedWireSeverity::Error => WireSeverity::Error,
                    ArchivedWireSeverity::Warning => WireSeverity::Warning,
                    ArchivedWireSeverity::Info => WireSeverity::Info,
                    ArchivedWireSeverity::Hint => WireSeverity::Hint,
                },
                span: diagnostic.span.get(),
                message: diagnostic.message.as_str().to_owned(),
                fixes: diagnostic
                    .fixes
                    .iter()
                    .map(|fix| WireFix {
                        span: fix.span.get(),
                        replacement: fix.replacement.as_str().to_owned(),
                    })
                    .collect(),
            })
            .collect();
        LintResponseV1 {
            diagnostics,
            error: archived
                .error
                .as_ref()
                .map(|value| value.as_str().to_owned()),
        }
    }

    fn run_config_dir(ast_bytes: &[u8], active_rules: Vec<ActiveRuleConfig>) -> AlignedVec {
        let config = RunConfigV1 { active_rules };
        let config_bytes = to_archive_run_config(&config).unwrap();
        directory_with(&[
            (IFACE_AST_CORE, AST_CORE_MAJOR, AST_CORE_MINOR, ast_bytes),
            (
                IFACE_RUN_CONFIG,
                RUN_CONFIG_MAJOR,
                0,
                config_bytes.as_slice(),
            ),
        ])
    }

    struct RecordingRule {
        meta: RuleMeta,
        seen: Mutex<Vec<u32>>,
    }

    impl RecordingRule {
        fn new(node_kinds: Vec<NodeKind>) -> Self {
            Self {
                meta: RuleMeta::new("recording", Severity::Warning, node_kinds),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn with_id(id: &str, node_kinds: Vec<NodeKind>) -> Self {
            Self {
                meta: RuleMeta::new(id, Severity::Warning, node_kinds),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn seen(&self) -> Vec<u32> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Rule for RecordingRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, node: NodeRef<'ast>, _cx: &mut Context<'ast>) {
            self.seen.lock().unwrap().push(node.id().0);
        }

        fn finish<'ast>(&self, cx: &mut Context<'ast>) {
            cx.report(Span::new(0, 0), "finished");
        }
    }

    struct TextFixRule {
        meta: RuleMeta,
    }

    impl TextFixRule {
        fn new() -> Self {
            Self {
                meta: RuleMeta::new("text-fix", Severity::Error, vec![NodeKind::TEXT]),
            }
        }
    }

    impl Rule for TextFixRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report_with_fixes(node.span(), "fix me", [Fix::replace(node.span(), "ok")]);
        }
    }

    struct MorphRule {
        meta: RuleMeta,
    }

    impl MorphRule {
        fn new() -> Self {
            Self {
                meta: RuleMeta::new("morph", Severity::Warning, vec![NodeKind::ROOT])
                    .with_morphology(Lang::JA),
            }
        }
    }

    impl Rule for MorphRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report(
                node.span(),
                format!("{} tokens", cx.tokens_of(node.id()).count()),
            );
        }

        fn finish<'ast>(&self, cx: &mut Context<'ast>) {
            cx.report(Span::new(0, 0), "finished");
        }
    }

    struct OptionsRule {
        meta: RuleMeta,
        prefix: String,
    }

    impl OptionsRule {
        fn new(id: &str) -> Self {
            Self {
                meta: RuleMeta::new(id, Severity::Info, vec![NodeKind::TEXT]),
                prefix: String::from("opts"),
            }
        }

        fn from_options(options: Option<&str>) -> Result<Self, String> {
            match options {
                None => Ok(Self::new("options-rule")),
                Some(options) => {
                    if !options.starts_with('{') || !options.ends_with('}') {
                        return Err(String::from("options must be a JSON object"));
                    }
                    let mut rule = Self::new("options-rule");
                    rule.prefix = format!("opts:{options}");
                    Ok(rule)
                }
            }
        }
    }

    impl Rule for OptionsRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            let options = cx.rule_options_json().unwrap_or("none");
            cx.report(node.span(), format!("{}:{}", self.prefix, options));
        }
    }

    struct UnsortedRule {
        meta: RuleMeta,
    }

    impl Rule for UnsortedRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, _node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report(Span::new(5, 6), "b");
            cx.report(Span::new(1, 2), "a");
            cx.report(Span::new(1, 2), "a");
            cx.report(Span::new(0, 9), "z");
        }
    }

    #[test]
    fn rule_meta_to_wire_maps_universal_language_and_morphology_rules() {
        let universal = RuleMeta::new("universal", Severity::Error, vec![NodeKind::TEXT]);
        let wire = rule_meta_to_wire(&universal, "desc", true);
        assert_eq!(wire.rule_id.as_str(), "universal");
        assert_eq!(wire.description.as_str(), "desc");
        assert!(wire.default_enabled);
        assert_eq!(wire.default_severity, WireSeverity::Error);
        assert_eq!(wire.applicability, WireApplicability::Universal);
        assert_eq!(wire.node_kinds, vec![NodeKind::TEXT]);
        assert_eq!(
            wire.requires_interfaces,
            vec![InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            }]
        );

        let scoped = RuleMeta::new("scoped", Severity::Warning, vec![NodeKind::PARAGRAPH])
            .for_language(Lang::JA)
            .for_language(Lang::KO);
        let wire = rule_meta_to_wire(&scoped, "scoped", false);
        assert!(!wire.default_enabled);
        assert_eq!(
            wire.applicability,
            WireApplicability::Languages(vec![Lang::JA, Lang::KO])
        );
        assert_eq!(wire.requires_interfaces.len(), 1);

        let morph =
            RuleMeta::new("morph", Severity::Info, vec![NodeKind::TEXT]).with_morphology(Lang::JA);
        let wire = rule_meta_to_wire(&morph, "morph", true);
        assert_eq!(
            wire.applicability,
            WireApplicability::Languages(vec![Lang::JA])
        );
        assert_eq!(wire.default_severity, WireSeverity::Info);
        assert_eq!(
            wire.requires_interfaces,
            vec![
                InterfaceRequirement {
                    name: String::from(IFACE_AST_CORE),
                    major: AST_CORE_MAJOR,
                    minor: AST_CORE_MINOR,
                },
                InterfaceRequirement {
                    name: String::from(IFACE_MORPHOLOGY),
                    major: MORPHOLOGY_MAJOR,
                    minor: MORPHOLOGY_MINOR,
                },
            ]
        );
    }

    #[test]
    fn handle_lint_dir_pack_forwards_optional_morphology_without_skipping_when_absent() {
        struct OptionalMorphRule(RuleMeta);
        impl Rule for OptionalMorphRule {
            fn meta(&self) -> &RuleMeta {
                &self.0
            }
            fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
                let msg = if cx.morphology().is_some() {
                    "with-morph"
                } else {
                    "without-morph"
                };
                cx.report(node.span(), msg);
            }
        }

        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let morph_bytes = tzlint_ast::morphology::to_archive_morphology(
            &tzlint_ast::morphology::MorphologyBuilder::new().finish(),
        )
        .unwrap();

        let descriptors = [RuleDescriptor::from_factory(
            |_| {
                Ok(Box::new(OptionalMorphRule(
                    RuleMeta::new("acme/opt", Severity::Warning, vec![NodeKind::TEXT])
                        .with_optional_morphology(Lang::JA),
                )) as Box<dyn Rule>)
            },
            true,
        )];

        // Without morphology in the request directory: rule still runs with cx.morphology() == None.
        let mut without_builder = InterfaceDirectoryBuilder::new();
        without_builder
            .add(
                IFACE_AST_CORE,
                AST_CORE_MAJOR,
                AST_CORE_MINOR,
                ast_bytes.as_slice(),
            )
            .unwrap();
        let dir_without = without_builder.finish_aligned().unwrap();
        let encoded_without = unsafe { handle_lint_dir_pack(&descriptors, dir_without.as_slice()) };
        let decoded_without = decode_diagnostics(encoded_without.as_slice());
        assert!(decoded_without.error.is_none());
        assert!(!decoded_without.diagnostics.is_empty());
        assert!(
            decoded_without
                .diagnostics
                .iter()
                .all(|d| d.message == "without-morph")
        );

        // With morphology in the request directory: rule runs and receives the table.
        let mut with_builder = InterfaceDirectoryBuilder::new();
        with_builder
            .add(
                IFACE_AST_CORE,
                AST_CORE_MAJOR,
                AST_CORE_MINOR,
                ast_bytes.as_slice(),
            )
            .unwrap()
            .add(
                IFACE_MORPHOLOGY,
                MORPHOLOGY_MAJOR,
                MORPHOLOGY_MINOR,
                morph_bytes.as_slice(),
            )
            .unwrap();
        let dir_with = with_builder.finish_aligned().unwrap();
        let encoded_with = unsafe { handle_lint_dir_pack(&descriptors, dir_with.as_slice()) };
        let decoded_with = decode_diagnostics(encoded_with.as_slice());
        assert!(decoded_with.error.is_none());
        assert_eq!(
            decoded_with.diagnostics.len(),
            decoded_without.diagnostics.len()
        );
        assert!(
            decoded_with
                .diagnostics
                .iter()
                .all(|d| d.message == "with-morph")
        );
    }

    #[test]
    fn run_rule_on_ast_visits_preorder_filters_kinds_and_runs_finish() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();

        let all_kinds = RecordingRule::new(vec![
            NodeKind::ROOT,
            NodeKind::HEADING,
            NodeKind::TEXT,
            NodeKind::PARAGRAPH,
        ]);
        let diagnostics = run_rule_on_ast(&all_kinds, ast, None);
        assert_eq!(all_kinds.seen(), vec![0, 1, 2, 3, 4]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, "finished");

        let text_only = RecordingRule::new(vec![NodeKind::TEXT]);
        let diagnostics = run_rule_on_ast(&text_only, ast, None);
        assert_eq!(text_only.seen(), vec![2, 4]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, "finished");
    }

    #[test]
    fn run_rules_on_ast_combines_multiple_rules_and_propagates_options() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();

        let text_rule = RecordingRule::with_id("text-rule", vec![NodeKind::TEXT]);
        let options_rule = OptionsRule::from_options(Some(r#"{"word":"TODO"}"#)).unwrap();
        let rules: Vec<(&dyn Rule, Severity, Option<&str>)> = vec![
            (&text_rule, Severity::Warning, None),
            (&options_rule, Severity::Warning, Some(r#"{"word":"TODO"}"#)),
        ];
        let diagnostics = run_rules_on_ast(&rules, ast, None);
        assert_eq!(text_rule.seen(), vec![2, 4]);
        // Two text-node diagnostics from OptionsRule plus one `finished`; ordered by span.
        assert_eq!(diagnostics.len(), 3);
        assert_eq!(diagnostics[0].message, "finished");
        assert_eq!(diagnostics[0].rule_id.as_str(), "text-rule");
        let option_messages: Vec<&str> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.rule_id.as_str() == "options-rule")
            .map(|diagnostic| diagnostic.message.as_str())
            .collect();
        assert_eq!(
            option_messages,
            vec![
                r#"opts:{"word":"TODO"}:{"word":"TODO"}"#,
                r#"opts:{"word":"TODO"}:{"word":"TODO"}"#,
            ]
        );

        // Without options, the same rule reports `none`.
        let no_options = OptionsRule::from_options(None).unwrap();
        let diagnostics = run_rules_on_ast(&[(&no_options, Severity::Info, None)], ast, None);
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].message, "opts:none");
        assert_eq!(diagnostics[0].severity, Severity::Info);
    }

    #[test]
    fn run_rules_on_ast_skips_whole_walk_when_no_rules_are_runnable() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let morph_rule = MorphRule::new();
        let rules: Vec<(&dyn Rule, Severity, Option<&str>)> =
            vec![(&morph_rule, Severity::Warning, None)];
        assert!(run_rules_on_ast(&rules, ast, None).is_empty());
        assert!(run_rules_on_ast(&[], ast, None).is_empty());
    }

    #[test]
    fn run_rule_on_ast_gates_morphology_rules() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = MorphRule::new();

        // Without a table the rule is fully dormant: no check, no finish.
        assert!(run_rule_on_ast(&rule, ast, None).is_empty());

        let table = WhitespaceProvider::new(Lang::JA)
            .analyze("hello world", 0, NodeId(0))
            .unwrap();
        let mbytes = to_archive_morphology(&table).unwrap();
        let morphology = access_morphology(&mbytes).unwrap();

        let diagnostics = run_rule_on_ast(&rule, ast, Some(morphology));
        assert_eq!(diagnostics.len(), 2);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message == "2 tokens")
        );
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message == "finished")
        );
    }

    #[test]
    fn run_rule_on_ast_sorts_diagnostics_stably() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = UnsortedRule {
            meta: RuleMeta::new("unsorted", Severity::Warning, vec![NodeKind::ROOT]),
        };
        let diagnostics = run_rule_on_ast(&rule, ast, None);
        let keys: Vec<_> = diagnostics
            .iter()
            .map(|diagnostic| diagnostic.sort_key())
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        assert_eq!(
            diagnostics
                .iter()
                .map(|diagnostic| diagnostic.message.as_str())
                .collect::<Vec<_>>(),
            vec!["z", "a", "a", "b"]
        );
    }

    #[test]
    fn run_rule_on_ast_is_cycle_safe_on_malformed_links() {
        let ast = Ast {
            nodes: vec![
                Node {
                    kind: NodeKind::ROOT,
                    span: Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::PARAGRAPH,
                    span: Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(2)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::TEXT,
                    span: Span::new(0, 1),
                    parent: NodeId(1),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
            ],
            text: String::from("x"),
            root: NodeId(0),
        };
        let bytes = to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();
        let rule = RecordingRule::new(vec![NodeKind::PARAGRAPH]);
        let diagnostics = run_rule_on_ast(&rule, archived, None);
        assert_eq!(rule.seen(), vec![1]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, "finished");
    }

    #[test]
    fn handle_meta_encodes_multi_rule_symmetric_directory() {
        let rule_a = TextFixRule::new();
        let rule_b = RecordingRule::with_id("recording-default-off", vec![NodeKind::TEXT]);
        let entries = [
            PluginRuleEntry::new(&rule_a, "Meta test rule"),
            PluginRuleEntry::new(&rule_b, "Off by default").default_off(),
        ];
        let bytes = handle_meta(&entries, "0.2.0").unwrap();
        let view = InterfaceDirView::parse(bytes.as_slice()).unwrap();
        let archived = view.plugin_meta_checked().unwrap();
        assert_eq!(archived.plugin_version.as_ref(), "0.2.0");
        assert_eq!(archived.rules.len(), 2);
        let first: &ArchivedWireRuleMeta = archived.rules.first().unwrap();
        assert_eq!(first.rule_id.as_ref(), "text-fix");
        assert_eq!(first.description.as_ref(), "Meta test rule");
        assert!(first.default_enabled);
        assert!(matches!(
            first.default_severity,
            ArchivedWireSeverity::Error
        ));
        assert_eq!(first.node_kinds.len(), 1);
        assert_eq!(first.requires_interfaces.len(), 1);
        assert_eq!(
            first.requires_interfaces.first().unwrap().name.as_ref(),
            IFACE_AST_CORE
        );
        let second = archived.rules.get(1).unwrap();
        assert_eq!(second.rule_id.as_ref(), "recording-default-off");
        assert!(!second.default_enabled);
    }

    #[test]
    fn handle_lint_dir_round_trips_ast_diagnostics_and_fixes() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let dir = directory_with(&[(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())]);
        let rule = TextFixRule::new();

        let response_bytes = unsafe { handle_lint_dir(&rule, dir.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());

        assert!(response.error.is_none());
        assert_eq!(response.diagnostics.len(), 2);
        let first = &response.diagnostics[0];
        assert_eq!(first.rule_id, "text-fix");
        assert_eq!(first.message, "fix me");
        assert_eq!(first.span, Span::new(2, 4));
        assert!(matches!(first.severity, WireSeverity::Error));
        assert_eq!(first.fixes.len(), 1);
        let fix = &first.fixes[0];
        assert_eq!(fix.span, Span::new(2, 4));
        assert_eq!(fix.replacement, "ok");
    }

    #[test]
    fn handle_lint_dir_reads_optional_morphology_table() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let table = WhitespaceProvider::new(Lang::JA)
            .analyze("hello world", 0, NodeId(0))
            .unwrap();
        let morph_bytes = to_archive_morphology(&table).unwrap();
        let rule = MorphRule::new();

        let dir = directory_with(&[
            (
                IFACE_AST_CORE,
                AST_CORE_MAJOR,
                AST_CORE_MINOR,
                ast_bytes.as_slice(),
            ),
            (
                IFACE_MORPHOLOGY,
                MORPHOLOGY_MAJOR,
                0,
                morph_bytes.as_slice(),
            ),
        ]);
        let response_bytes = unsafe { handle_lint_dir(&rule, dir.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_none());
        assert_eq!(response.diagnostics.len(), 2);
        assert!(
            response
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message == "2 tokens")
        );

        // Without the optional table, the morphology rule is skipped but the call succeeds.
        let only_ast = directory_with(&[(
            IFACE_AST_CORE,
            AST_CORE_MAJOR,
            AST_CORE_MINOR,
            ast_bytes.as_slice(),
        )]);
        let response_bytes = unsafe { handle_lint_dir(&rule, only_ast.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_none());
        assert!(response.diagnostics.is_empty());
    }

    #[test]
    fn guest_morphology_gate_skips_unneeded_or_corrupted_tables() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let corrupted_morph = directory_with(&[
            (
                IFACE_AST_CORE,
                AST_CORE_MAJOR,
                AST_CORE_MINOR,
                ast_bytes.as_slice(),
            ),
            (IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR, 0, &[0xFFu8; 8]),
        ]);

        // A non-morphology rule must not even validate the morphology entry.
        let plain = TextFixRule::new();
        let response_bytes = unsafe { handle_lint_dir(&plain, corrupted_morph.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_none());
        assert_eq!(response.diagnostics.len(), 2);

        // A morphology rule does validate it, surfacing the boundary error.
        let morph = MorphRule::new();
        let response_bytes = unsafe { handle_lint_dir(&morph, corrupted_morph.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_some());
        assert!(response.diagnostics.is_empty());
    }

    #[test]
    fn handle_lint_dir_encodes_parse_and_boundary_errors() {
        let rule = TextFixRule::new();

        for bad_dir in [&[][..], &[0xFFu8; 32][..]] {
            let response_bytes = unsafe { handle_lint_dir(&rule, bad_dir) };
            let response = decode_diagnostics(response_bytes.as_slice());
            assert!(response.diagnostics.is_empty());
            assert!(response.error.is_some());
        }

        // Valid directory but missing `ast-core`.
        let missing = directory_with(&[(IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR, 0, b"")]);
        let response_bytes = unsafe { handle_lint_dir(&rule, missing.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_some());
    }

    #[test]
    fn handle_lint_dir_pack_honors_run_config_options_and_severity() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();

        // Active rule with options and severity override.
        let dir = run_config_dir(
            ast_bytes.as_slice(),
            vec![ActiveRuleConfig {
                rule_id: String::from("options-rule"),
                severity: WireSeverity::Error,
                options_json: Some(String::from(r#"{"word":"TODO"}"#)),
            }],
        );
        let descriptors = [RuleDescriptor::from_factory(
            |options| OptionsRule::from_options(options).map(box_rule),
            true,
        )];
        let response_bytes = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_none());
        assert_eq!(response.diagnostics.len(), 2);
        for diagnostic in &response.diagnostics {
            assert_eq!(diagnostic.rule_id, "options-rule");
            assert!(matches!(diagnostic.severity, WireSeverity::Error));
            assert_eq!(
                diagnostic.message,
                r#"opts:{"word":"TODO"}:{"word":"TODO"}"#
            );
        }

        // Empty active_rules responds immediately with an empty response, even when the
        // directory has no ast-core entry at all.
        let config = RunConfigV1 {
            active_rules: Vec::new(),
        };
        let config_bytes = to_archive_run_config(&config).unwrap();
        let empty_request = directory_with(&[(
            IFACE_RUN_CONFIG,
            RUN_CONFIG_MAJOR,
            0,
            config_bytes.as_slice(),
        )]);
        let response_bytes =
            unsafe { handle_lint_dir_pack(&descriptors, empty_request.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_none());
        assert!(response.diagnostics.is_empty());
    }

    #[test]
    fn handle_lint_dir_pack_reports_unknown_rules_and_factory_errors() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let descriptors = [RuleDescriptor::from_factory(
            |options| OptionsRule::from_options(options).map(box_rule),
            true,
        )];

        let unknown_dir = run_config_dir(
            ast_bytes.as_slice(),
            vec![ActiveRuleConfig {
                rule_id: String::from("does/not-exist"),
                severity: WireSeverity::Warning,
                options_json: None,
            }],
        );
        let response_bytes = unsafe { handle_lint_dir_pack(&descriptors, unknown_dir.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        let error = response.error.unwrap();
        assert!(error.contains("unknown rule_id"), "{error}");

        let bad_options_dir = run_config_dir(
            ast_bytes.as_slice(),
            vec![ActiveRuleConfig {
                rule_id: String::from("options-rule"),
                severity: WireSeverity::Warning,
                options_json: Some(String::from("not-json")),
            }],
        );
        let response_bytes =
            unsafe { handle_lint_dir_pack(&descriptors, bad_options_dir.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        let error = response.error.unwrap();
        assert!(error.contains("options must be a JSON object"), "{error}");
    }

    #[test]
    fn handle_lint_dir_pack_default_enabled_filtering_without_run_config() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let dir = directory_with(&[(
            IFACE_AST_CORE,
            AST_CORE_MAJOR,
            AST_CORE_MINOR,
            ast_bytes.as_slice(),
        )]);
        let enabled = TextFixRule::new();
        let disabled = RecordingRule::with_id("disabled-rule", vec![NodeKind::TEXT]);
        let descriptors = [
            RuleDescriptor::from_ref(&enabled, true),
            RuleDescriptor::from_ref(&disabled, false),
        ];
        let response_bytes = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_none());
        assert_eq!(response.diagnostics.len(), 2);
        assert!(
            response
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.rule_id == "text-fix")
        );
        assert!(disabled.seen().is_empty());

        // An explicit run config can opt a disabled rule in.
        let dir = run_config_dir(
            ast_bytes.as_slice(),
            vec![ActiveRuleConfig {
                rule_id: String::from("disabled-rule"),
                severity: WireSeverity::Warning,
                options_json: None,
            }],
        );
        let response_bytes = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
        let response = decode_diagnostics(response_bytes.as_slice());
        assert!(response.error.is_none());
        assert_eq!(response.diagnostics.len(), 1);
        assert_eq!(response.diagnostics[0].rule_id, "disabled-rule");
    }

    #[test]
    fn guest_rules_receive_message_language_and_english_preference() {
        struct LocaleRule {
            meta: RuleMeta,
        }

        impl LocaleRule {
            fn new() -> Self {
                Self {
                    meta: RuleMeta::new("locale-rule", Severity::Warning, vec![NodeKind::ROOT]),
                }
            }
        }

        impl Rule for LocaleRule {
            fn meta(&self) -> &RuleMeta {
                &self.meta
            }

            fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}

            fn finish<'ast>(&self, cx: &mut Context<'ast>) {
                let language = cx.message_language().unwrap_or("<none>");
                cx.report(
                    Span::new(0, 0),
                    format!("{language}:{}", cx.prefers_english_messages()),
                );
            }
        }

        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let rule = LocaleRule::new();
        let descriptors = [RuleDescriptor::from_ref(&rule, true)];

        fn request(ast_bytes: &[u8], message_language: Option<&str>) -> AlignedVec {
            let mut builder = InterfaceDirectoryBuilder::new();
            builder
                .add(IFACE_AST_CORE, AST_CORE_MAJOR, AST_CORE_MINOR, ast_bytes)
                .unwrap();
            if let Some(tag) = message_language {
                let locale = LocaleV1 {
                    message_language: String::from(tag),
                };
                let locale_bytes = to_archive_locale(&locale).unwrap();
                builder
                    .add(
                        IFACE_LOCALE,
                        LOCALE_MAJOR,
                        LOCALE_MINOR,
                        locale_bytes.as_slice(),
                    )
                    .unwrap();
            }
            builder.finish_aligned().unwrap()
        }

        for (tag, expected) in [
            (Some("en"), "en:true"),
            (Some("ja"), "ja:false"),
            (Some("ko"), "ko:true"),
            (Some("ja-JP"), "ja-JP:false"),
            (None, "<none>:false"),
        ] {
            let dir = request(ast_bytes.as_slice(), tag);
            let encoded = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
            let decoded = decode_diagnostics(encoded.as_slice());
            assert_eq!(decoded.error, None, "tag={tag:?}");
            assert_eq!(decoded.diagnostics.len(), 1, "tag={tag:?}");
            assert_eq!(decoded.diagnostics[0].message, expected, "tag={tag:?}");
        }

        // A corrupt locale entry is reported as a structured error response, not a panic.
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(
                IFACE_AST_CORE,
                AST_CORE_MAJOR,
                AST_CORE_MINOR,
                ast_bytes.as_slice(),
            )
            .unwrap()
            .add(
                IFACE_LOCALE,
                LOCALE_MAJOR,
                LOCALE_MINOR,
                &[0xC3, 0x28, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
            )
            .unwrap();
        let dir = builder.finish_aligned().unwrap();
        let encoded = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
        let decoded = decode_diagnostics(encoded.as_slice());
        assert!(decoded.error.is_some());
        assert!(decoded.diagnostics.is_empty());
    }

    #[test]
    fn guest_alloc_and_free_round_trip_with_alignment() {
        assert!(guest_alloc(0).is_null());
        let len = 64u32;
        let ptr = guest_alloc(len);
        let Some(nn) = core::ptr::NonNull::new(ptr) else {
            panic!("guest_alloc({len}) returned null");
        };
        assert_eq!((nn.as_ptr() as usize) % GUEST_ALIGN, 0);
        assert_eq!(GUEST_ALIGN, tzlint_abi::DIR_PAYLOAD_ALIGN);
        unsafe {
            nn.write(0xAB);
            assert_eq!(nn.read(), 0xAB);
            guest_free(nn.as_ptr(), len);
            guest_free(core::ptr::null_mut(), 0);
            guest_free(core::ptr::null_mut(), 16);
        }

        assert_eq!(copy_to_guest_packed(&[]), 0);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(copy_to_guest_packed(&[1, 2, 3]), 0);
        #[cfg(target_pointer_width = "32")]
        {
            let packed = copy_to_guest_packed(&[1, 2, 3]);
            let (ptr, len) = tzlint_abi::unpack_ptr_len(packed);
            assert_eq!(len, 3);
            assert_ne!(ptr, 0);
            let slice = unsafe { core::slice::from_raw_parts(ptr as usize as *const u8, 3) };
            assert_eq!(slice, &[1, 2, 3]);
            unsafe { guest_free(ptr as usize as *mut u8, len) };
        }
    }

    mod macro_export {
        use super::{Context, NodeRef, Rule, RuleMeta, Severity};
        use tzlint_ast::NodeKind;

        struct MacroRule {
            meta: RuleMeta,
        }

        impl MacroRule {
            fn new() -> Self {
                Self {
                    meta: RuleMeta::new("macro-rule", Severity::Hint, vec![NodeKind::ROOT]),
                }
            }
        }

        impl Rule for MacroRule {
            fn meta(&self) -> &RuleMeta {
                &self.meta
            }

            fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
        }

        crate::export_plugin!(
            rule = MacroRule::new(),
            description = "Macro compile test",
            version = "0.1.0",
        );

        #[test]
        fn exported_functions_are_callable_and_emit_meta_directory() {
            assert_eq!(tzlint_abi_version(), tzlint_abi::ABI_VERSION);
            let ptr = tzlint_alloc(16);
            unsafe {
                tzlint_free(ptr, 16);
                let _ = tzlint_lint(0, 0);
            }
            let _ = tzlint_meta();
        }
    }

    #[test]
    fn response_archive_helper_round_trips_directory_bytes() {
        let response = LintResponseV1 {
            diagnostics: Vec::new(),
            error: Some(String::from("boom")),
        };
        let encoded = tzlint_abi::encode_response_directory(&response).unwrap();
        let decoded = decode_diagnostics(encoded.as_slice());
        assert_eq!(decoded.error.as_deref(), Some("boom"));
    }

    #[test]
    fn lint_pack_rejects_duplicate_active_rule_ids() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let run_config = RunConfigV1 {
            active_rules: vec![
                ActiveRuleConfig {
                    rule_id: String::from("test/dup"),
                    severity: WireSeverity::Warning,
                    options_json: None,
                },
                ActiveRuleConfig {
                    rule_id: String::from("test/dup"),
                    severity: WireSeverity::Error,
                    options_json: None,
                },
            ],
        };
        let rc_bytes = to_archive_run_config(&run_config).unwrap();
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())
            .unwrap();
        builder
            .add(IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, 0, rc_bytes.as_slice())
            .unwrap();
        let dir = builder.finish_aligned().unwrap();

        let rule = OptionsRule::new("test/dup");
        let descriptors = [RuleDescriptor::from_ref(&rule, true)];
        let encoded = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
        let decoded = decode_diagnostics(encoded.as_slice());
        let error = decoded
            .error
            .as_deref()
            .expect("duplicate rule_id must produce an error response");
        assert!(error.contains("duplicate rule_id"), "unexpected: {error}");
    }

    #[test]
    fn lint_pack_avoids_redundant_factory_and_lazy_construction() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let ast_bytes = to_archive(&sample_ast()).unwrap();

        // 1. With static ids, inactive lazy/factory rules are never constructed and an active
        //    factory with options is invoked once (never probed with `None` first).
        let inactive_factory_calls = Arc::new(AtomicUsize::new(0));
        let inactive_lazy_calls = Arc::new(AtomicUsize::new(0));
        let active_factory_calls = Arc::new(AtomicUsize::new(0));

        let c_inactive_f = Arc::clone(&inactive_factory_calls);
        let c_inactive_l = Arc::clone(&inactive_lazy_calls);
        let c_active_f = Arc::clone(&active_factory_calls);

        let descriptors = [
            RuleDescriptor::from_factory(
                move |_opts| {
                    c_inactive_f.fetch_add(1, Ordering::Relaxed);
                    Ok(box_rule(OptionsRule::new("pack/inactive-f")))
                },
                true,
            )
            .with_id("pack/inactive-f"),
            RuleDescriptor::from_lazy(
                move || {
                    c_inactive_l.fetch_add(1, Ordering::Relaxed);
                    box_rule(OptionsRule::new("pack/inactive-l"))
                },
                true,
            )
            .with_id("pack/inactive-l"),
            RuleDescriptor::from_factory(
                move |_opts| {
                    c_active_f.fetch_add(1, Ordering::Relaxed);
                    Ok(box_rule(OptionsRule::new("pack/active-f")))
                },
                true,
            )
            .with_id("pack/active-f"),
        ];

        let run_config = RunConfigV1 {
            active_rules: vec![ActiveRuleConfig {
                rule_id: String::from("pack/active-f"),
                severity: WireSeverity::Error,
                options_json: Some(String::from(r#"{"needle":"FIXME"}"#)),
            }],
        };
        let rc_bytes = to_archive_run_config(&run_config).unwrap();
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())
            .unwrap();
        builder
            .add(IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, 0, rc_bytes.as_slice())
            .unwrap();
        let dir = builder.finish_aligned().unwrap();

        let encoded = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
        let decoded = decode_diagnostics(encoded.as_slice());
        assert_eq!(decoded.error, None);
        assert_eq!(decoded.diagnostics.len(), 2);
        assert_eq!(inactive_factory_calls.load(Ordering::Relaxed), 0);
        assert_eq!(inactive_lazy_calls.load(Ordering::Relaxed), 0);
        assert_eq!(active_factory_calls.load(Ordering::Relaxed), 1);

        // 2. Even without static ids, an earlier inactive factory is probed at most once
        //    (never `active_rules.len()` times) and an active factory with `options_json == None`
        //    reuses the probed rule instance (1 call total, not 2).
        let probe_inactive = Arc::new(AtomicUsize::new(0));
        let probe_active_a = Arc::new(AtomicUsize::new(0));
        let probe_active_b = Arc::new(AtomicUsize::new(0));
        let p0 = Arc::clone(&probe_inactive);
        let p1 = Arc::clone(&probe_active_a);
        let p2 = Arc::clone(&probe_active_b);
        let unnamed = [
            RuleDescriptor::from_factory(
                move |_| {
                    p0.fetch_add(1, Ordering::Relaxed);
                    Ok(box_rule(OptionsRule::new("unnamed/off")))
                },
                true,
            ),
            RuleDescriptor::from_factory(
                move |_| {
                    p1.fetch_add(1, Ordering::Relaxed);
                    Ok(box_rule(OptionsRule::new("unnamed/a")))
                },
                true,
            ),
            RuleDescriptor::from_factory(
                move |_| {
                    p2.fetch_add(1, Ordering::Relaxed);
                    Ok(box_rule(OptionsRule::new("unnamed/b")))
                },
                true,
            ),
        ];
        let run_config_two = RunConfigV1 {
            active_rules: vec![
                ActiveRuleConfig {
                    rule_id: String::from("unnamed/a"),
                    severity: WireSeverity::Warning,
                    options_json: None,
                },
                ActiveRuleConfig {
                    rule_id: String::from("unnamed/b"),
                    severity: WireSeverity::Warning,
                    options_json: None,
                },
            ],
        };
        let rc2 = to_archive_run_config(&run_config_two).unwrap();
        let mut builder2 = InterfaceDirectoryBuilder::new();
        builder2
            .add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())
            .unwrap();
        builder2
            .add(IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, 0, rc2.as_slice())
            .unwrap();
        let dir2 = builder2.finish_aligned().unwrap();

        let encoded2 = unsafe { handle_lint_dir_pack(&unnamed, dir2.as_slice()) };
        let decoded2 = decode_diagnostics(encoded2.as_slice());
        assert_eq!(decoded2.error, None);
        assert_eq!(decoded2.diagnostics.len(), 4);
        assert_eq!(probe_inactive.load(Ordering::Relaxed), 1);
        assert_eq!(probe_active_a.load(Ordering::Relaxed), 1);
        assert_eq!(probe_active_b.load(Ordering::Relaxed), 1);

        // 3. When no run-config is provided, default-enabled factories are constructed once.
        let mut builder3 = InterfaceDirectoryBuilder::new();
        builder3
            .add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())
            .unwrap();
        let dir3 = builder3.finish_aligned().unwrap();
        let encoded3 = unsafe { handle_lint_dir_pack(&unnamed, dir3.as_slice()) };
        let decoded3 = decode_diagnostics(encoded3.as_slice());
        assert_eq!(decoded3.error, None);
        assert_eq!(probe_inactive.load(Ordering::Relaxed), 2);
        assert_eq!(probe_active_a.load(Ordering::Relaxed), 2);
        assert_eq!(probe_active_b.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn handle_lint_dir_and_macros_inherit_rule_meta_default_off() {
        struct DefaultOffRule {
            meta: RuleMeta,
        }

        impl DefaultOffRule {
            fn new(id: &str) -> Self {
                Self {
                    meta: RuleMeta::new(id, Severity::Warning, vec![NodeKind::TEXT]).default_off(),
                }
            }
        }

        impl Rule for DefaultOffRule {
            fn meta(&self) -> &RuleMeta {
                &self.meta
            }

            fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
                cx.report(node.span(), "default-off fired");
            }
        }

        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())
            .unwrap();
        let dir_no_config = builder.finish_aligned().unwrap();

        // 1. `handle_lint_dir` inherits `RuleMeta::default_off()` when no `run-config` is given.
        let rule = DefaultOffRule::new("test/default-off");
        let encoded = unsafe { handle_lint_dir(&rule, dir_no_config.as_slice()) };
        let decoded = decode_diagnostics(encoded.as_slice());
        assert_eq!(decoded.error, None);
        assert!(decoded.diagnostics.is_empty());

        // 2. `export_plugin!` without `default_enabled = ...` preserves `default_off()` in both
        //    `tzlint_meta()` and `tzlint_lint` (via `__tzlint_meta_one!` / `__tzlint_descriptor_one!`).
        let mut probe_rules = Vec::new();
        let mut descriptions = Vec::new();
        let mut default_enableds = Vec::new();
        crate::__tzlint_meta_one!(
            probe_rules,
            descriptions,
            default_enableds,
            { rule = DefaultOffRule::new("macro/inherited-off"), description = "Inherited off" }
        );
        crate::__tzlint_meta_one!(
            probe_rules,
            descriptions,
            default_enableds,
            {
                rule = DefaultOffRule::new("macro/overridden-on"),
                description = "Overridden on",
                default_enabled = true
            }
        );
        assert_eq!(default_enableds, vec![false, true]);

        let entries: Vec<_> = probe_rules
            .iter()
            .zip(descriptions.iter())
            .zip(default_enableds.iter())
            .map(|((r, d), e)| PluginRuleEntry {
                rule: r.as_ref(),
                description: d,
                default_enabled: *e,
            })
            .collect();
        let meta_dir = handle_meta(entries.as_slice(), "0.1.0").unwrap();
        let view = InterfaceDirView::parse(meta_dir.as_slice()).unwrap();
        let archived_meta = view.plugin_meta_checked().unwrap();
        assert!(!archived_meta.rules[0].default_enabled);
        assert!(archived_meta.rules[1].default_enabled);

        let mut descriptors = Vec::new();
        crate::__tzlint_descriptor_one!(
            descriptors,
            { rule = DefaultOffRule::new("macro/inherited-off"), description = "Inherited off" }
        );
        crate::__tzlint_descriptor_one!(
            descriptors,
            {
                rule = DefaultOffRule::new("macro/overridden-on"),
                description = "Overridden on",
                default_enabled = true
            }
        );
        let encoded_pack =
            unsafe { handle_lint_dir_pack(descriptors.as_slice(), dir_no_config.as_slice()) };
        let decoded_pack = decode_diagnostics(encoded_pack.as_slice());
        assert_eq!(decoded_pack.error, None);
        assert_eq!(decoded_pack.diagnostics.len(), 2);
        assert!(
            decoded_pack
                .diagnostics
                .iter()
                .all(|d| d.rule_id.as_str() == "macro/overridden-on")
        );
    }

    #[test]
    fn unnamed_factory_changing_rule_id_with_options_is_rejected() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let run_config = RunConfigV1 {
            active_rules: vec![ActiveRuleConfig {
                rule_id: String::from("pack/a"),
                severity: WireSeverity::Warning,
                options_json: Some(String::from("{}")),
            }],
        };
        let rc_bytes = to_archive_run_config(&run_config).unwrap();
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())
            .unwrap();
        builder
            .add(IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, 0, rc_bytes.as_slice())
            .unwrap();
        let dir = builder.finish_aligned().unwrap();

        let descriptors = [RuleDescriptor::from_factory(
            |options| match options {
                None => Ok(box_rule(OptionsRule::new("pack/a"))),
                Some(_) => Ok(box_rule(OptionsRule::new("pack/b"))),
            },
            true,
        )];
        let encoded = unsafe { handle_lint_dir_pack(&descriptors, dir.as_slice()) };
        let decoded = decode_diagnostics(encoded.as_slice());
        let error = decoded
            .error
            .as_deref()
            .expect("factory returning a different rule id with options must error");
        assert!(
            error.contains("pack/a") && error.contains("pack/b"),
            "unexpected error: {error}"
        );
    }
}
