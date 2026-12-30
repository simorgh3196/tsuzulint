#![allow(unsafe_code)]

//! Compile test for the `export_plugin!` options-factory arm.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

struct FactoryRule {
    meta: RuleMeta,
}

impl FactoryRule {
    fn from_options(options: Option<&str>) -> Result<Self, String> {
        if options.is_some_and(|value| !value.starts_with('{')) {
            return Err(String::from("options must be an object"));
        }
        Ok(Self {
            meta: RuleMeta::new("macro-factory", Severity::Info, vec![NodeKind::ROOT]),
        })
    }
}

impl Rule for FactoryRule {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
}

tzlint_pdk::export_plugin!(
    rule_with_options = FactoryRule::from_options,
    description = "Factory compile test",
    version = "0.1.0",
    default_enabled = false,
);

#[test]
fn exports_compile_and_are_callable() {
    assert_eq!(tzlint_abi_version(), tzlint_pdk::__abi::ABI_VERSION);
    let _ = tzlint_meta();
    let ptr = tzlint_alloc(16);
    unsafe {
        tzlint_free(ptr, 16);
        let _ = tzlint_lint(0, 0);
    }
}
