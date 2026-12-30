//! Reproducible plugin-dispatch benchmark (M3i).
//!
//! Run with:
//!
//! ```text
//! cargo run --release -p tzlint_plugin_host --example bench_plugin
//! ```
//!
//! The harness builds two representative Markdown-like index-based AST fixtures (a typical
//! ~500-node document and a large ~10,000-node document), compiles a deterministic WAT guest
//! that traverses every archived AST node and verifies a checksum before returning a
//! pre-encoded heading diagnostic response, and times the five dispatch paths:
//!
//! 1. cold compile + instantiate (`CompiledPlugin::from_bytes` per call),
//! 2. on-demand fresh instantiation + lint,
//! 3. pooled instantiation + lint,
//! 4. reusable `PluginWorker` + lint (host scratch reuse),
//! 5. native Rust baseline over the same archived AST.
//!
//! Correctness is cross-checked by requiring all paths to return the exact same diagnostics
//! (and diagnostic digest) as the native baseline, and the guest traps unless its own AST
//! traversal checksum matches the host-computed checksum.

#![forbid(unsafe_code)]

use std::hint::black_box;
use std::time::Instant;

use tzlint_abi::{
    AST_CORE_MAJOR, AST_CORE_MINOR, ActiveRuleConfig, AlignedVec, DIR_ENTRY_SIZE, DIR_HEADER_SIZE,
    IFACE_AST_CORE, InterfaceRequirement, PluginMetaV1, WireApplicability, WireRuleMeta,
    WireSeverity, encode_meta_directory, encode_response_directory, pack_ptr_len,
};
use tzlint_ast::{ArchivedAst, Ast, Node, NodeId, NodeKind, OptionNodeId, Span, to_archive};
use tzlint_pdk::guest::diagnostics_to_wire;
use tzlint_pdk::{Diagnostic, RuleId, Severity};
use tzlint_plugin_host::{AllocatorMode, CompiledPlugin, PluginWorker, SandboxLimits};

const RULE_ID: &str = "bench/heading-spans";
const META_PTR: u32 = 1024;
const TYPICAL_SECTIONS: usize = 10;
const LARGE_SECTIONS: usize = 200;
const SECTION_BYTES: usize = 2048;
const FILLER: &str = "日本語の補足テキストとASCII filler 0123456789. ";

const COLD_WARMUP: usize = 1;
const COLD_ITERATIONS: usize = 10;
const LINT_WARMUP: usize = 3;
const LINT_ITERATIONS: usize = 50;
const NATIVE_WARMUP: usize = 10;
const NATIVE_ITERATIONS: usize = 200;

fn main() -> Result<(), String> {
    println!("# Plugin dispatch benchmarks (M3i)");
    println!();

    let typical = build_fixture("typical", TYPICAL_SECTIONS)?;
    let large = build_fixture("large", LARGE_SECTIONS)?;

    run_fixture(&typical)?;
    println!();
    run_fixture(&large)?;
    Ok(())
}

struct Fixture {
    name: &'static str,
    archive: AlignedVec,
    nodes: usize,
    text_bytes: usize,
}

struct AstBuilder {
    text: String,
    nodes: Vec<Node>,
    last_child: Vec<Option<NodeId>>,
}

impl AstBuilder {
    fn new() -> Self {
        let root = Node {
            kind: NodeKind::ROOT,
            span: Span::new(0, 0),
            parent: NodeId(0),
            first_child: OptionNodeId::NONE,
            next_sibling: OptionNodeId::NONE,
        };
        Self {
            text: String::new(),
            nodes: vec![root],
            last_child: vec![None],
        }
    }

    fn root(&self) -> NodeId {
        NodeId(0)
    }

    fn text_len(&self) -> Result<u32, String> {
        u32::try_from(self.text.len())
            .map_err(|_| String::from("fixture text exceeds u32 byte length"))
    }

    fn push_text(&mut self, value: &str) -> Result<Span, String> {
        let start = self.text_len()?;
        self.text.push_str(value);
        let end = self.text_len()?;
        Ok(Span::new(start, end))
    }

    fn add_node(&mut self, kind: NodeKind, span: Span, parent: NodeId) -> Result<NodeId, String> {
        let id = NodeId(
            u32::try_from(self.nodes.len())
                .map_err(|_| String::from("fixture node count exceeds u32"))?,
        );
        self.nodes.push(Node {
            kind,
            span,
            parent,
            first_child: OptionNodeId::NONE,
            next_sibling: OptionNodeId::NONE,
        });
        self.last_child.push(None);

        let parent_index = usize::try_from(parent.0)
            .map_err(|_| String::from("parent node index does not fit usize"))?;
        let previous = self
            .last_child
            .get(parent_index)
            .copied()
            .ok_or_else(|| format!("parent node {} does not exist", parent.0))?;
        *self
            .last_child
            .get_mut(parent_index)
            .ok_or_else(|| format!("parent node {} has no child slot", parent.0))? = Some(id);

        match previous {
            Some(previous) => {
                let previous_index = usize::try_from(previous.0)
                    .map_err(|_| String::from("sibling node index does not fit usize"))?;
                let previous_node = self
                    .nodes
                    .get_mut(previous_index)
                    .ok_or_else(|| format!("sibling node {} does not exist", previous.0))?;
                previous_node.next_sibling = OptionNodeId::some(id);
            }
            None => {
                let parent_node = self
                    .nodes
                    .get_mut(parent_index)
                    .ok_or_else(|| format!("parent node {} does not exist", parent.0))?;
                parent_node.first_child = OptionNodeId::some(id);
            }
        }
        Ok(id)
    }

    fn open(&mut self, kind: NodeKind, parent: NodeId) -> Result<NodeId, String> {
        let start = self.text_len()?;
        self.add_node(kind, Span::new(start, start), parent)
    }

    fn close(&mut self, id: NodeId) -> Result<(), String> {
        let end = self.text_len()?;
        let index =
            usize::try_from(id.0).map_err(|_| String::from("node index does not fit usize"))?;
        let node = self
            .nodes
            .get_mut(index)
            .ok_or_else(|| format!("node {} does not exist", id.0))?;
        node.span.end = end;
        Ok(())
    }

    fn text_leaf(&mut self, parent: NodeId, value: &str) -> Result<NodeId, String> {
        let span = self.push_text(value)?;
        self.add_node(NodeKind::TEXT, span, parent)
    }

    fn finish(mut self) -> Result<Ast, String> {
        let end = self.text_len()?;
        let root = self
            .nodes
            .get_mut(0)
            .ok_or_else(|| String::from("root node missing"))?;
        root.span = Span::new(0, end);
        Ok(Ast {
            nodes: self.nodes,
            text: self.text,
            root: NodeId(0),
        })
    }
}

fn append_section(
    builder: &mut AstBuilder,
    section_index: usize,
    section_bytes: usize,
) -> Result<(), String> {
    let root = builder.root();
    let section_start = usize::try_from(builder.text_len()?)
        .map_err(|_| String::from("fixture offset does not fit usize"))?;
    let section_target = section_start
        .checked_add(section_bytes)
        .ok_or_else(|| String::from("fixture section end overflow"))?;

    let heading = builder.open(NodeKind::HEADING, root)?;
    builder.text_leaf(
        heading,
        &format!("## 第{section_index}節 Section {section_index}\n\n"),
    )?;
    builder.close(heading)?;

    for paragraph in 0..4 {
        let paragraph_node = builder.open(NodeKind::PARAGRAPH, root)?;
        builder.text_leaf(
            paragraph_node,
            &format!(
                "これは第{section_index}節の段落{paragraph}の日本語テキストです。ASCII note {section_index}-{paragraph}: The quick brown fox jumps over the lazy dog. "
            ),
        )?;
        let emphasis = builder.open(NodeKind::EMPHASIS, paragraph_node)?;
        builder.text_leaf(emphasis, &format!("強調テキスト{paragraph}"))?;
        builder.close(emphasis)?;
        let strong = builder.open(NodeKind::STRONG, paragraph_node)?;
        builder.text_leaf(
            strong,
            &format!("strong text {paragraph} を確認します。\n\n"),
        )?;
        builder.close(strong)?;
        builder.close(paragraph_node)?;
    }

    let list = builder.open(NodeKind::LIST, root)?;
    for item in 0..2 {
        let list_item = builder.open(NodeKind::LIST_ITEM, list)?;
        builder.text_leaf(
            list_item,
            &format!("・項目{section_index}-{item}: リスト内の説明文です。 "),
        )?;
        let emphasis = builder.open(NodeKind::EMPHASIS, list_item)?;
        builder.text_leaf(emphasis, &format!("重要ポイント{item}\n"))?;
        builder.close(emphasis)?;
        builder.close(list_item)?;
    }
    builder.close(list)?;

    let quote = builder.open(NodeKind::BLOCKQUOTE, root)?;
    let quote_paragraph = builder.open(NodeKind::PARAGRAPH, quote)?;
    builder.text_leaf(
        quote_paragraph,
        &format!("> 引用ブロック{section_index}のテキストです。 "),
    )?;
    let quote_strong = builder.open(NodeKind::STRONG, quote_paragraph)?;
    builder.text_leaf(quote_strong, "引用の強調\n\n")?;
    builder.close(quote_strong)?;
    builder.close(quote_paragraph)?;
    builder.close(quote)?;

    let code = builder.open(NodeKind::CODE, root)?;
    builder.text_leaf(
        code,
        &format!(
            "```rust\nfn section_{section_index}() -> u32 {{ {section_index} }} // サンプルコード\n```\n\n"
        ),
    )?;
    builder.close(code)?;

    let table = builder.open(NodeKind::TABLE, root)?;
    let row = builder.open(NodeKind::TABLE_ROW, table)?;
    for cell in 0..2 {
        let table_cell = builder.open(NodeKind::TABLE_CELL, row)?;
        builder.text_leaf(table_cell, &format!("| 列{cell} | 値{section_index} |\n"))?;
        builder.close(table_cell)?;
    }
    builder.close(row)?;
    builder.close(table)?;

    let thematic_break = builder.open(NodeKind::THEMATIC_BREAK, root)?;
    builder.push_text("---\n\n")?;
    builder.close(thematic_break)?;

    let html = builder.open(NodeKind::HTML, root)?;
    let current = usize::try_from(builder.text_len()?)
        .map_err(|_| String::from("fixture offset does not fit usize"))?;
    if current > section_target {
        return Err(format!(
            "fixture section {section_index} already exceeds {section_bytes} bytes ({current} bytes)"
        ));
    }
    let mut remaining = section_target - current;
    while remaining >= FILLER.len() {
        builder.push_text(FILLER)?;
        remaining -= FILLER.len();
    }
    if remaining > 0 {
        builder.push_text(&"a".repeat(remaining))?;
    }
    builder.close(html)?;
    Ok(())
}

fn build_fixture(name: &'static str, sections: usize) -> Result<Fixture, String> {
    let mut builder = AstBuilder::new();
    for section_index in 0..sections {
        append_section(&mut builder, section_index, SECTION_BYTES)?;
    }
    let ast = builder.finish()?;
    let nodes = ast.nodes.len();
    let text_bytes = ast.text.len();
    let archive = to_archive(&ast).map_err(|error| format!("fixture archive: {error}"))?;
    Ok(Fixture {
        name,
        archive,
        nodes,
        text_bytes,
    })
}

fn mix(state: &mut u32, value: u32) {
    *state = state
        .wrapping_mul(1_664_525)
        .wrapping_add(value)
        .wrapping_add(1_013_904_223);
}

fn native_lint(ast: &ArchivedAst, rule_id: &str) -> Result<(Vec<Diagnostic>, u32), String> {
    let nodes_len = u32::try_from(ast.len())
        .map_err(|_| String::from("archived AST node count exceeds u32"))?;
    let mut state = 0x811c_9dc5u32;
    mix(&mut state, nodes_len);

    let mut diagnostics = Vec::new();
    let rule_id = RuleId::new(rule_id);
    for index in 0..ast.len() {
        let id = NodeId(
            u32::try_from(index)
                .map_err(|_| String::from("archived AST node index exceeds u32"))?,
        );
        let node = ast
            .node(id)
            .ok_or_else(|| format!("archived AST node {index} missing"))?;
        let span = node.span();
        mix(&mut state, node.kind().as_u32());
        mix(&mut state, span.start);
        mix(&mut state, span.end);
        mix(&mut state, node.parent().0);
        mix(
            &mut state,
            node.first_child().map_or(u32::MAX, |child| child.0),
        );
        mix(
            &mut state,
            node.next_sibling().map_or(u32::MAX, |sibling| sibling.0),
        );
        if node.kind() == NodeKind::HEADING {
            diagnostics.push(Diagnostic::new(
                rule_id.clone(),
                Severity::Warning,
                span,
                format!("heading {index}"),
            ));
        }
    }
    Ok((diagnostics, state))
}

fn diagnostics_digest(diagnostics: &[Diagnostic]) -> u64 {
    fn feed(state: &mut u64, bytes: &[u8]) {
        for &byte in bytes {
            *state ^= u64::from(byte);
            *state = state.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    let mut state = 0xcbf2_9ce4_8422_2325u64;
    feed(&mut state, &(diagnostics.len() as u64).to_le_bytes());
    for diagnostic in diagnostics {
        feed(&mut state, diagnostic.rule_id.as_str().as_bytes());
        let severity = match diagnostic.severity {
            Severity::Error => 0u8,
            Severity::Warning => 1,
            Severity::Info => 2,
            Severity::Hint => 3,
        };
        feed(&mut state, &[severity]);
        feed(&mut state, &diagnostic.span.start.to_le_bytes());
        feed(&mut state, &diagnostic.span.end.to_le_bytes());
        feed(&mut state, diagnostic.message.as_bytes());
        feed(&mut state, &(diagnostic.fixes.len() as u64).to_le_bytes());
        for fix in &diagnostic.fixes {
            feed(&mut state, &fix.span.start.to_le_bytes());
            feed(&mut state, &fix.span.end.to_le_bytes());
            feed(&mut state, fix.replacement.as_bytes());
        }
    }
    state
}

fn align_up(value: usize, alignment: usize) -> Result<usize, String> {
    let remainder = value % alignment;
    if remainder == 0 {
        Ok(value)
    } else {
        value
            .checked_add(alignment - remainder)
            .ok_or_else(|| String::from("layout alignment overflow"))
    }
}

fn wat_data(bytes: &[u8]) -> String {
    let mut escaped = String::with_capacity(bytes.len() * 3);
    for byte in bytes {
        escaped.push_str(&format!("\\{byte:02x}"));
    }
    escaped
}

fn build_meta_archive() -> Result<AlignedVec, String> {
    let meta = PluginMetaV1 {
        plugin_version: String::from("0.1.0"),
        rules: vec![WireRuleMeta {
            rule_id: String::from(RULE_ID),
            description: String::from("Benchmark heading span rule"),
            default_severity: WireSeverity::Warning,
            default_enabled: true,
            requires_interfaces: vec![InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            }],
            node_kinds: vec![NodeKind::HEADING],
            applicability: WireApplicability::Universal,
        }],
    };
    encode_meta_directory(&meta).map_err(|error| format!("meta archive: {error}"))
}

struct GuestSpec<'a> {
    fixture: &'a Fixture,
    meta_bytes: &'a [u8],
    response_bytes: &'a [u8],
    expected_nodes: u32,
    expected_checksum: u32,
}

fn build_guest_wat(spec: &GuestSpec<'_>) -> Result<String, String> {
    let meta_len = u32::try_from(spec.meta_bytes.len())
        .map_err(|_| String::from("meta archive exceeds u32"))?;
    let response_len = u32::try_from(spec.response_bytes.len())
        .map_err(|_| String::from("response archive exceeds u32"))?;
    let meta_packed = pack_ptr_len(META_PTR, meta_len);

    let response_ptr = align_up(META_PTR as usize + spec.meta_bytes.len(), 16)?;
    let response_ptr_u32 =
        u32::try_from(response_ptr).map_err(|_| String::from("response pointer exceeds u32"))?;
    let response_packed = pack_ptr_len(response_ptr_u32, response_len);

    let heap_start = align_up(response_ptr + spec.response_bytes.len(), 16)?;
    let heap_start_u32 =
        u32::try_from(heap_start).map_err(|_| String::from("heap start exceeds u32"))?;

    let directory_bytes = DIR_ENTRY_SIZE
        .checked_mul(2)
        .and_then(|entries| DIR_HEADER_SIZE.checked_add(entries))
        .and_then(|size| size.checked_add(spec.fixture.archive.len()))
        .and_then(|size| size.checked_add(512))
        .ok_or_else(|| String::from("directory size overflow"))?;
    let needed = heap_start
        .checked_add(directory_bytes)
        .and_then(|size| size.checked_add(1024))
        .ok_or_else(|| String::from("guest memory size overflow"))?;
    let pages = needed.div_ceil(65_536).max(1);

    let checksum_const = spec.expected_checksum as i32;
    let mut field_mix = String::new();
    for offset in [0usize, 4, 8, 12, 16, 20] {
        field_mix.push_str(&format!(
            "      (local.set $state (i32.add (i32.add (i32.mul (local.get $state) (i32.const 1664525)) (i32.load offset={offset} (local.get $node_addr))) (i32.const 1013904223)))\n"
        ));
    }

    Ok(format!(
        "(module\n\
         \x20 (memory (export \"memory\") {pages})\n\
         \x20 (global $heap (mut i32) (i32.const {heap_start_u32}))\n\
         \x20 (data (i32.const {META_PTR}) \"{meta_data}\")\n\
         \x20 (data (i32.const {response_ptr_u32}) \"{response_data}\")\n\
         \x20 (func (export \"tzlint_abi_version\") (result i32)\n\
         \x20   i32.const 1)\n\
         \x20 (func (export \"tzlint_meta\") (result i64)\n\
         \x20   i64.const 0x{meta_packed:016x})\n\
         \x20 (func (export \"tzlint_alloc\") (param $len i32) (result i32)\n\
         \x20   (local $ptr i32)\n\
         \x20   (if (result i32)\n\
         \x20     (i32.eqz (local.get $len))\n\
         \x20     (then (i32.const 0))\n\
         \x20     (else\n\
         \x20       (local.set $ptr (global.get $heap))\n\
         \x20       (global.set $heap\n\
         \x20         (i32.add (local.get $ptr)\n\
         \x20           (i32.and (i32.add (local.get $len) (i32.const 15)) (i32.const -16))))\n\
         \x20       (local.get $ptr))))\n\
         \x20 (func (export \"tzlint_free\") (param i32 i32))\n\
         \x20 (func (export \"tzlint_lint\") (param $dir_ptr i32) (param $dir_len i32) (result i64)\n\
         \x20   (local $entry_ptr i32)\n\
         \x20   (local $payload_ptr i32)\n\
         \x20   (local $payload_len i32)\n\
         \x20   (local $root_addr i32)\n\
         \x20   (local $nodes_ptr i32)\n\
         \x20   (local $nodes_len i32)\n\
         \x20   (local $node_addr i32)\n\
         \x20   (local $index i32)\n\
         \x20   (local $state i32)\n\
         \x20   (if\n\
         \x20     (i32.or\n\
         \x20       (i32.lt_u (local.get $dir_len) (i32.const 80))\n\
         \x20       (i32.or\n\
         \x20         (i32.ne (i32.load (local.get $dir_ptr)) (i32.const 0x444c5a54))\n\
         \x20         (i32.or\n\
         \x20           (i32.ne (i32.load offset=4 (local.get $dir_ptr)) (i32.const 1))\n\
         \x20           (i32.ne (i32.load offset=8 (local.get $dir_ptr)) (i32.const 2)))))\n\
         \x20     (then unreachable))\n\
         \x20   (local.set $entry_ptr (i32.add (local.get $dir_ptr) (i32.const 16)))\n\
         \x20   (if (i64.ne (i64.load (local.get $entry_ptr)) (i64.const 0x65726f632d747361))\n\
         \x20     (then unreachable))\n\
         \x20   (if (i32.ne (i32.load16_u offset=16 (local.get $entry_ptr)) (i32.const 1))\n\
         \x20     (then unreachable))\n\
         \x20   (local.set $payload_ptr\n\
         \x20     (i32.add (local.get $dir_ptr) (i32.load offset=20 (local.get $entry_ptr))))\n\
         \x20   (local.set $payload_len (i32.load offset=24 (local.get $entry_ptr)))\n\
         \x20   (if (i32.lt_u (local.get $payload_len) (i32.const 20))\n\
         \x20     (then unreachable))\n\
         \x20   (local.set $root_addr\n\
         \x20     (i32.sub\n\
         \x20       (i32.add (local.get $payload_ptr) (local.get $payload_len))\n\
         \x20       (i32.const 20)))\n\
         \x20   (local.set $nodes_ptr\n\
         \x20     (i32.add (local.get $root_addr) (i32.load (local.get $root_addr))))\n\
         \x20   (local.set $nodes_len (i32.load offset=4 (local.get $root_addr)))\n\
         \x20   (if (i32.ne (local.get $nodes_len) (i32.const {expected_nodes}))\n\
         \x20     (then unreachable))\n\
         \x20   (local.set $state (i32.const 0x811c9dc5))\n\
         \x20   (local.set $state (i32.add (i32.add (i32.mul (local.get $state) (i32.const 1664525)) (local.get $nodes_len)) (i32.const 1013904223)))\n\
         \x20   (local.set $index (i32.const 0))\n\
         \x20   (local.set $node_addr (local.get $nodes_ptr))\n\
         \x20   (block $done\n\
         \x20     (loop $loop\n\
         \x20       (br_if $done (i32.ge_u (local.get $index) (local.get $nodes_len)))\n\
         {field_mix}\
         \x20       (local.set $index (i32.add (local.get $index) (i32.const 1)))\n\
         \x20       (local.set $node_addr (i32.add (local.get $node_addr) (i32.const 24)))\n\
         \x20       (br $loop)))\n\
         \x20   (if (i32.ne (local.get $state) (i32.const {checksum_const}))\n\
         \x20     (then unreachable))\n\
         \x20   i64.const 0x{response_packed:016x})\n\
         )\n",
        meta_data = wat_data(spec.meta_bytes),
        response_data = wat_data(spec.response_bytes),
        expected_nodes = spec.expected_nodes,
    ))
}

struct Stats {
    mean_us: f64,
    median_us: f64,
    iterations: usize,
}

fn measure_us<F>(
    warmup: usize,
    iterations: usize,
    label: &str,
    mut operation: F,
) -> Result<Stats, String>
where
    F: FnMut() -> Result<(), String>,
{
    for _ in 0..warmup {
        operation()?;
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        operation()?;
        samples.push(start.elapsed().as_secs_f64() * 1_000_000.0);
    }
    if samples.is_empty() {
        return Err(format!("no samples collected for {label}"));
    }
    samples.sort_by(f64::total_cmp);
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let mid = samples.len() / 2;
    let median = if samples.len() % 2 == 1 {
        *samples
            .get(mid)
            .ok_or_else(|| format!("missing median sample for {label}"))?
    } else {
        let upper = *samples
            .get(mid)
            .ok_or_else(|| format!("missing upper median sample for {label}"))?;
        let lower = *samples
            .get(mid - 1)
            .ok_or_else(|| format!("missing lower median sample for {label}"))?;
        (lower + upper) / 2.0
    };
    Ok(Stats {
        mean_us: mean,
        median_us: median,
        iterations,
    })
}

fn ratio(numerator: f64, denominator: f64, label: &str) -> Result<f64, String> {
    if denominator <= 0.0 {
        return Err(format!("non-positive denominator for ratio {label}"));
    }
    Ok(numerator / denominator)
}

fn run_fixture(fixture: &Fixture) -> Result<(), String> {
    let archived = tzlint_ast::access(fixture.archive.as_slice())
        .map_err(|error| format!("archived AST access: {error}"))?;
    if archived.len() != fixture.nodes {
        return Err(format!(
            "archived node count mismatch for {}: {} != {}",
            fixture.name,
            archived.len(),
            fixture.nodes
        ));
    }
    let (native_diagnostics, expected_checksum) = native_lint(archived, RULE_ID)?;
    let native_digest = diagnostics_digest(&native_diagnostics);

    let meta_bytes = build_meta_archive()?;
    let response = diagnostics_to_wire(native_diagnostics.clone());
    let response_bytes = encode_response_directory(&response)
        .map_err(|error| format!("response archive: {error}"))?;
    let expected_nodes =
        u32::try_from(fixture.nodes).map_err(|_| String::from("fixture node count exceeds u32"))?;
    let wat = build_guest_wat(&GuestSpec {
        fixture,
        meta_bytes: meta_bytes.as_slice(),
        response_bytes: response_bytes.as_slice(),
        expected_nodes,
        expected_checksum,
    })?;

    let limits = SandboxLimits::default();
    let on_demand =
        CompiledPlugin::from_bytes_with_config(wat.as_bytes(), limits, AllocatorMode::OnDemand)
            .map_err(|error| format!("compile on-demand plugin: {error}"))?;
    let pooling =
        CompiledPlugin::from_bytes_with_config(wat.as_bytes(), limits, AllocatorMode::Pooling)
            .map_err(|error| format!("compile pooled plugin: {error}"))?;
    if on_demand.allocator_mode() != AllocatorMode::OnDemand {
        return Err(String::from(
            "on-demand plugin did not use on-demand allocation",
        ));
    }
    if pooling.allocator_mode() != AllocatorMode::Pooling {
        return Err(String::from(
            "pooled plugin did not use the pooling allocator",
        ));
    }
    let mut worker: PluginWorker = pooling.new_worker();
    let active_rules = [ActiveRuleConfig {
        rule_id: String::from(RULE_ID),
        severity: WireSeverity::Warning,
        options_json: None,
    }];

    let archive_bytes = fixture.archive.as_slice();
    let cold_check = CompiledPlugin::from_bytes(wat.as_bytes())
        .map_err(|error| format!("cold compile check: {error}"))?
        .lint(archive_bytes, None, &active_rules)
        .map_err(|error| format!("cold lint check: {error}"))?;
    let on_demand_check = on_demand
        .lint(archive_bytes, None, &active_rules)
        .map_err(|error| format!("on-demand lint check: {error}"))?;
    let pooled_check = pooling
        .lint(archive_bytes, None, &active_rules)
        .map_err(|error| format!("pooled lint check: {error}"))?;
    let worker_check = worker
        .lint(archive_bytes, None, &active_rules)
        .map_err(|error| format!("worker lint check: {error}"))?;

    for (label, diagnostics) in [
        ("cold", &cold_check),
        ("on-demand", &on_demand_check),
        ("pooled", &pooled_check),
        ("worker", &worker_check),
    ] {
        if diagnostics != &native_diagnostics {
            return Err(format!(
                "{label} diagnostics differ from native baseline for {}",
                fixture.name
            ));
        }
        let digest = diagnostics_digest(diagnostics);
        if digest != native_digest {
            return Err(format!(
                "{label} diagnostic digest mismatch for {}: {digest:016x} != {native_digest:016x}",
                fixture.name
            ));
        }
    }

    let cold_stats = measure_us(COLD_WARMUP, COLD_ITERATIONS, "cold compile", || {
        let plugin = CompiledPlugin::from_bytes(wat.as_bytes())
            .map_err(|error| format!("cold compile: {error}"))?;
        black_box(
            plugin
                .metadata()
                .rule(RULE_ID)
                .map(|rule| rule.rule_id.as_str()),
        );
        Ok(())
    })?;

    let on_demand_stats = measure_us(LINT_WARMUP, LINT_ITERATIONS, "on-demand", || {
        let diagnostics = on_demand
            .lint(archive_bytes, None, &active_rules)
            .map_err(|error| format!("on-demand lint: {error}"))?;
        black_box(diagnostics.len());
        Ok(())
    })?;

    let pooled_stats = measure_us(LINT_WARMUP, LINT_ITERATIONS, "pooled", || {
        let diagnostics = pooling
            .lint(archive_bytes, None, &active_rules)
            .map_err(|error| format!("pooled lint: {error}"))?;
        black_box(diagnostics.len());
        Ok(())
    })?;

    let worker_stats = measure_us(LINT_WARMUP, LINT_ITERATIONS, "worker", || {
        let diagnostics = worker
            .lint(archive_bytes, None, &active_rules)
            .map_err(|error| format!("worker lint: {error}"))?;
        black_box(diagnostics.len());
        Ok(())
    })?;

    let native_stats = measure_us(NATIVE_WARMUP, NATIVE_ITERATIONS, "native", || {
        let (diagnostics, checksum) = native_lint(archived, RULE_ID)?;
        black_box((diagnostics.len(), checksum));
        Ok(())
    })?;

    let cold_over_pooled = ratio(cold_stats.median_us, pooled_stats.median_us, "cold/pooled")?;
    let on_demand_over_pooled = ratio(
        on_demand_stats.median_us,
        pooled_stats.median_us,
        "on-demand/pooled",
    )?;
    let plugin_over_native = ratio(
        pooled_stats.median_us,
        native_stats.median_us,
        "pooled/native",
    )?;
    let worker_over_native = ratio(
        worker_stats.median_us,
        native_stats.median_us,
        "worker/native",
    )?;

    println!(
        "## {} document — {} nodes, {} text bytes, {}-byte AST archive",
        fixture.name,
        fixture.nodes,
        fixture.text_bytes,
        fixture.archive.len()
    );
    println!(
        "Correctness: diagnostics={}, digest=0x{native_digest:016x}, guest traversal checksum=0x{expected_checksum:08x}",
        native_diagnostics.len()
    );
    println!(
        "Allocator modes: on-demand={:?}, pooled={:?}",
        on_demand.allocator_mode(),
        pooling.allocator_mode()
    );
    println!();
    println!("| mode | iterations | mean (µs) | median (µs) |");
    println!("| --- | ---: | ---: | ---: |");
    print_row("cold compile + instantiate", &cold_stats);
    print_row("on-demand instantiate + lint", &on_demand_stats);
    print_row("pooled instantiate + lint", &pooled_stats);
    print_row("worker reuse + lint", &worker_stats);
    print_row("native baseline", &native_stats);
    println!();
    println!(
        "Ratios: cold/pooled = {cold_over_pooled:.2}×, on-demand/pooled = {on_demand_over_pooled:.2}×, plugin/native = {plugin_over_native:.2}× (pooled), worker/native = {worker_over_native:.2}×"
    );
    Ok(())
}

fn print_row(label: &str, stats: &Stats) {
    println!(
        "| {label} | {} | {:.2} | {:.2} |",
        stats.iterations, stats.mean_us, stats.median_us
    );
}
