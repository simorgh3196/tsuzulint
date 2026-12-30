#![allow(unsafe_code)]

//! Compile test for `export_plugin!` inheriting `RuleMeta::default_off()` when
//! `default_enabled` is omitted from the macro call.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

struct DefaultOffMacroRule {
    meta: RuleMeta,
}

impl DefaultOffMacroRule {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new("macro/default-off", Severity::Warning, vec![NodeKind::TEXT])
                .default_off(),
        }
    }
}

impl Rule for DefaultOffMacroRule {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
}

tzlint_pdk::export_plugin!(
    rule = DefaultOffMacroRule::new(),
    description = "Default-off single-rule macro compile test",
    version = "0.1.0",
);

#[test]
fn export_plugin_with_omitted_default_enabled_compiles_and_is_callable() {
    assert_eq!(tzlint_abi_version(), tzlint_pdk::__abi::ABI_VERSION);
    let _ = tzlint_meta();
    let ptr = tzlint_alloc(16);
    unsafe {
        tzlint_free(ptr, 16);
        let _ = tzlint_lint(0, 0);
    }
}
