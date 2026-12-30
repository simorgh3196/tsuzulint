#![allow(unsafe_code)]

//! Compile test for `export_plugin_pack!` covering static/factory and default-enabled
//! variants in one plugin pack.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

struct RuleA {
    meta: RuleMeta,
}

impl RuleA {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new("pack/a", Severity::Warning, vec![NodeKind::TEXT]),
        }
    }
}

impl Rule for RuleA {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
}

struct RuleB {
    meta: RuleMeta,
}

impl RuleB {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new("pack/b", Severity::Error, vec![NodeKind::PARAGRAPH]),
        }
    }
}

impl Rule for RuleB {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
}

struct RuleC {
    meta: RuleMeta,
}

impl RuleC {
    fn from_options(options: Option<&str>) -> Result<Self, String> {
        if options.is_some_and(|value| !value.starts_with('{')) {
            return Err(String::from("options must be an object"));
        }
        Ok(Self {
            meta: RuleMeta::new("pack/c", Severity::Info, vec![NodeKind::HEADING]),
        })
    }
}

impl Rule for RuleC {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
}

struct RuleD {
    meta: RuleMeta,
}

impl RuleD {
    fn from_options(_options: Option<&str>) -> Result<Self, String> {
        Ok(Self {
            meta: RuleMeta::new("pack/d", Severity::Hint, vec![NodeKind::ROOT]),
        })
    }
}

impl Rule for RuleD {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
}

tzlint_pdk::export_plugin_pack!(
    version = "0.1.0",
    rules = [
        { rule = RuleA::new(), description = "Rule A" },
        { rule = RuleB::new(), description = "Rule B", default_enabled = false },
        { rule_with_options = RuleC::from_options, description = "Rule C" },
        { rule_with_options = RuleD::from_options, description = "Rule D", default_enabled = false },
    ],
);

#[test]
fn pack_exports_compile_and_are_callable() {
    assert_eq!(tzlint_abi_version(), tzlint_pdk::__abi::ABI_VERSION);
    let _ = tzlint_meta();
    let ptr = tzlint_alloc(16);
    unsafe {
        tzlint_free(ptr, 16);
        let _ = tzlint_lint(0, 0);
    }
}
