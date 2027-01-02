//! `tzlint_pdk` — the rule-author SDK (Plugin Development Kit).
//!
//! Provides the ergonomic, zero-copy [`NodeRef`] cursor over the archived AST and the
//! diagnostic model rules produce ([`Diagnostic`], [`Fix`], [`Severity`], [`RuleId`]) plus
//! [`RuleMeta`]. v1 ships a single Rust PDK; the surface is `no_std` (alloc) so it can sit
//! on the `wasm32` guest side of the plugin ABI.
//!
//! Landed: the diagnostic model + `NodeRef` facade + `RuleMeta` (M1c-1), the [`Rule`]
//! trait + [`Context`] (M1c-2), and the guest-side calling-convention shims
//! ([`guest`]) plus the [`export_plugin!`] macro (M3c).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod diagnostic;
pub mod guest;
mod meta;
pub mod morphology;
mod node;
mod rule;

pub use diagnostic::{Diagnostic, Fix, RuleId, Severity};
pub use meta::{Applicability, Requirements, RuleMeta};
pub use morphology::{MorphologyError, MorphologyProvider, WhitespaceProvider};
pub use node::{Children, NodeRef};
pub use rule::{Context, DocIndex, Rule};

/// The locale for diagnostic messages emitted by language-neutral rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MessageLocale {
    /// Japanese diagnostics (the backwards-compatible default).
    #[default]
    Ja,
    /// English diagnostics.
    En,
}

/// Implemented by configuration types that can select a diagnostic message locale.
pub trait MessageLocalePreference {
    /// Whether diagnostics should be emitted in English rather than Japanese.
    fn prefers_english_messages(&self) -> bool;
}

impl MessageLocale {
    /// Resolve the diagnostic message locale from a configuration's language preference.
    #[must_use]
    pub fn from_config(config: &impl MessageLocalePreference) -> Self {
        if config.prefers_english_messages() {
            Self::En
        } else {
            Self::Ja
        }
    }
}

/// Re-export of the ABI crate for macro hygiene. Not part of the public API.
#[doc(hidden)]
pub use tzlint_abi as __abi;

/// Internal re-exports used by the exported plugin macros. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    pub use alloc::boxed::Box;
    pub use alloc::string::String;
    pub use alloc::vec::Vec;

    pub use crate::guest::box_rule;
}
