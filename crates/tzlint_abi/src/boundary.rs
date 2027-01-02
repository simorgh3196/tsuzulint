//! Checked plugin-boundary readers and the narrowly scoped host-AST carve-out.
//!
//! Every read of bytes the host did not produce in-process uses checked `rkyv::access`
//! (bytecheck) through [`read_untrusted_meta`], [`read_untrusted_response`],
//! [`read_untrusted_ast`], and [`read_untrusted_morphology`]. A malformed or adversarial
//! buffer becomes a recoverable [`BoundaryError`], never UB.
//!
//! The single unchecked path is [`access_host_ast_unchecked`] (and its directory-level
//! wrapper [`InterfaceDirView::ast_core_host_unchecked`]) for the host-written AST archive
//! the host passed to a plugin for the current file. It is never valid for plugin meta,
//! lint responses, plugin output, caches, or any external bytes; see `docs/design/abi-spec.md`.

use core::fmt;

use rkyv::util::AlignedVec;

use tzlint_ast::ArchivedAst;
use tzlint_ast::morphology::ArchivedMorphologyV1;

use crate::dir::{
    DirError, IFACE_AST_CORE, IFACE_LINT_RESPONSE, IFACE_LOCALE, IFACE_MORPHOLOGY,
    IFACE_PLUGIN_META, IFACE_RUN_CONFIG, InterfaceDirView, InterfaceDirectoryBuilder,
};
use crate::wire::{
    AbiError, ArchivedLintResponseV1, ArchivedLocaleV1, ArchivedPluginMetaV1, ArchivedRunConfigV1,
    LintResponseV1, PluginMetaV1,
};

/// Major version of the frozen `AstCoreV1` interface.
pub const AST_CORE_MAJOR: u16 = 1;
/// Minor version of the frozen `AstCoreV1` interface.
pub const AST_CORE_MINOR: u16 = 0;
/// Major version of the `MorphologyV1` interface.
pub const MORPHOLOGY_MAJOR: u16 = 1;
/// Minor version of the `MorphologyV1` interface.
pub const MORPHOLOGY_MINOR: u16 = 0;
/// Major version of the run-configuration interface.
pub const RUN_CONFIG_MAJOR: u16 = 1;
/// Minor version of the run-configuration interface.
pub const RUN_CONFIG_MINOR: u16 = 0;
/// Major version of the plugin-metadata interface.
pub const PLUGIN_META_MAJOR: u16 = 1;
/// Minor version of the plugin-metadata interface.
pub const PLUGIN_META_MINOR: u16 = 0;
/// Major version of the lint-response interface.
pub const LINT_RESPONSE_MAJOR: u16 = 1;
/// Minor version of the lint-response interface.
pub const LINT_RESPONSE_MINOR: u16 = 0;
/// Major version of the diagnostic-locale interface.
pub const LOCALE_MAJOR: u16 = 1;
/// Minor version of the diagnostic-locale interface.
pub const LOCALE_MINOR: u16 = 0;

/// Errors produced by the checked plugin-boundary readers.
#[non_exhaustive]
#[derive(Debug)]
pub enum BoundaryError {
    /// The interface directory could not be parsed.
    Dir(DirError),
    /// Plugin metadata or lint-response archive decoding failed.
    Abi(AbiError),
    /// An AST or morphology archive failed checked `rkyv::access`.
    Ast(rkyv::rancor::Error),
    /// A required interface is absent from the directory.
    MissingInterface(&'static str),
    /// An interface's major version does not match the host's supported major version.
    IncompatibleInterfaceVersion {
        /// Interface name.
        name: &'static str,
        /// Major version the host supports.
        expected_major: u16,
        /// Major version found in the directory entry.
        found_major: u16,
        /// Minor version found in the directory entry.
        found_minor: u16,
    },
    /// A buffer's address does not satisfy the required alignment.
    Misaligned {
        /// Required alignment in bytes.
        required: usize,
        /// Actual buffer address.
        addr: usize,
    },
    /// A buffer is shorter than the minimum required archived size.
    BufferTooShort {
        /// Minimum required length in bytes.
        required: usize,
        /// Actual buffer length.
        actual: usize,
    },
}

impl fmt::Display for BoundaryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dir(error) => write!(f, "interface directory error: {error}"),
            Self::Abi(error) => write!(f, "ABI archive error: {error}"),
            Self::Ast(error) => write!(f, "AST archive error: {error}"),
            Self::MissingInterface(name) => write!(f, "missing required interface '{name}'"),
            Self::IncompatibleInterfaceVersion {
                name,
                expected_major,
                found_major,
                found_minor,
            } => write!(
                f,
                "interface '{name}' major version mismatch: expected {expected_major}, found {found_major}.{found_minor}"
            ),
            Self::Misaligned { required, addr } => {
                write!(
                    f,
                    "buffer address {addr:#x} is not aligned to {required} bytes"
                )
            }
            Self::BufferTooShort { required, actual } => {
                write!(
                    f,
                    "buffer too short: need at least {required} bytes, got {actual}"
                )
            }
        }
    }
}

impl core::error::Error for BoundaryError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Dir(error) => Some(error),
            Self::Abi(error) => Some(error),
            Self::Ast(error) => Some(error),
            Self::MissingInterface(_)
            | Self::IncompatibleInterfaceVersion { .. }
            | Self::Misaligned { .. }
            | Self::BufferTooShort { .. } => None,
        }
    }
}

impl From<DirError> for BoundaryError {
    fn from(value: DirError) -> Self {
        Self::Dir(value)
    }
}

impl From<AbiError> for BoundaryError {
    fn from(value: AbiError) -> Self {
        Self::Abi(value)
    }
}

fn check_major(
    name: &'static str,
    found_major: u16,
    found_minor: u16,
    expected_major: u16,
) -> Result<(), BoundaryError> {
    if found_major != expected_major {
        return Err(BoundaryError::IncompatibleInterfaceVersion {
            name,
            expected_major,
            found_major,
            found_minor,
        });
    }
    Ok(())
}

/// Checked read of plugin metadata from untrusted bytes.
pub fn read_untrusted_meta(bytes: &[u8]) -> Result<&ArchivedPluginMetaV1, BoundaryError> {
    crate::wire::access_meta(bytes).map_err(BoundaryError::Abi)
}

/// Checked read of a run configuration from untrusted bytes.
pub fn read_untrusted_run_config(bytes: &[u8]) -> Result<&ArchivedRunConfigV1, BoundaryError> {
    crate::wire::access_run_config(bytes).map_err(BoundaryError::Abi)
}

/// Checked read of a lint response from untrusted bytes.
pub fn read_untrusted_response(bytes: &[u8]) -> Result<&ArchivedLintResponseV1, BoundaryError> {
    crate::wire::access_response(bytes).map_err(BoundaryError::Abi)
}

/// Checked read of a diagnostic locale from untrusted bytes.
pub fn read_untrusted_locale(bytes: &[u8]) -> Result<&ArchivedLocaleV1, BoundaryError> {
    crate::wire::access_locale(bytes).map_err(BoundaryError::Abi)
}

/// Encode plugin metadata into a symmetric `"TZLD"` interface directory carrying the
/// `plugin-meta` interface.
///
/// # Errors
///
/// Returns [`BoundaryError`] if the metadata archive cannot be serialized or the directory
/// cannot be constructed.
pub fn encode_meta_directory(meta: &PluginMetaV1) -> Result<AlignedVec, BoundaryError> {
    let payload = crate::wire::to_archive_meta(meta)?;
    let mut builder = InterfaceDirectoryBuilder::new();
    builder.add(
        IFACE_PLUGIN_META,
        PLUGIN_META_MAJOR,
        PLUGIN_META_MINOR,
        payload.as_slice(),
    )?;
    Ok(builder.finish_aligned()?)
}

/// Encode a lint response into a symmetric `"TZLD"` interface directory carrying the
/// `lint-response` interface.
///
/// # Errors
///
/// Returns [`BoundaryError`] if the response archive cannot be serialized or the directory
/// cannot be constructed.
pub fn encode_response_directory(response: &LintResponseV1) -> Result<AlignedVec, BoundaryError> {
    let payload = crate::wire::to_archive_response(response)?;
    let mut builder = InterfaceDirectoryBuilder::new();
    builder.add(
        IFACE_LINT_RESPONSE,
        LINT_RESPONSE_MAJOR,
        LINT_RESPONSE_MINOR,
        payload.as_slice(),
    )?;
    Ok(builder.finish_aligned()?)
}

/// Checked read of an `AstCoreV1` archive from untrusted bytes.
pub fn read_untrusted_ast(bytes: &[u8]) -> Result<&ArchivedAst, BoundaryError> {
    tzlint_ast::access(bytes).map_err(BoundaryError::Ast)
}

/// Checked read of a `MorphologyV1` archive from untrusted bytes.
pub fn read_untrusted_morphology(bytes: &[u8]) -> Result<&ArchivedMorphologyV1, BoundaryError> {
    tzlint_ast::morphology::access_morphology(bytes).map_err(BoundaryError::Ast)
}

impl<'a> InterfaceDirView<'a> {
    /// Read the `ast-core` payload with checked validation.
    pub fn ast_core_checked(&self) -> Result<&'a ArchivedAst, BoundaryError> {
        let (entry, payload) = self
            .find(IFACE_AST_CORE)
            .ok_or(BoundaryError::MissingInterface(IFACE_AST_CORE))?;
        check_major(
            IFACE_AST_CORE,
            entry.ver_major,
            entry.ver_minor,
            AST_CORE_MAJOR,
        )?;
        read_untrusted_ast(payload)
    }

    /// Read the optional `morphology` payload with checked validation.
    pub fn morphology_checked(&self) -> Result<Option<&'a ArchivedMorphologyV1>, BoundaryError> {
        let Some((entry, payload)) = self.find(IFACE_MORPHOLOGY) else {
            return Ok(None);
        };
        check_major(
            IFACE_MORPHOLOGY,
            entry.ver_major,
            entry.ver_minor,
            MORPHOLOGY_MAJOR,
        )?;
        read_untrusted_morphology(payload).map(Some)
    }

    /// Read the optional `run-config` payload with checked validation.
    pub fn run_config_checked(&self) -> Result<Option<&'a ArchivedRunConfigV1>, BoundaryError> {
        let Some((entry, payload)) = self.find(IFACE_RUN_CONFIG) else {
            return Ok(None);
        };
        check_major(
            IFACE_RUN_CONFIG,
            entry.ver_major,
            entry.ver_minor,
            RUN_CONFIG_MAJOR,
        )?;
        read_untrusted_run_config(payload).map(Some)
    }

    /// Read the optional `locale` payload with checked validation.
    pub fn locale_checked(&self) -> Result<Option<&'a ArchivedLocaleV1>, BoundaryError> {
        let Some((entry, payload)) = self.find(IFACE_LOCALE) else {
            return Ok(None);
        };
        check_major(IFACE_LOCALE, entry.ver_major, entry.ver_minor, LOCALE_MAJOR)?;
        read_untrusted_locale(payload).map(Some)
    }

    /// Read the required `plugin-meta` payload with checked validation.
    pub fn plugin_meta_checked(&self) -> Result<&'a ArchivedPluginMetaV1, BoundaryError> {
        let (entry, payload) = self
            .find(IFACE_PLUGIN_META)
            .ok_or(BoundaryError::MissingInterface(IFACE_PLUGIN_META))?;
        check_major(
            IFACE_PLUGIN_META,
            entry.ver_major,
            entry.ver_minor,
            PLUGIN_META_MAJOR,
        )?;
        read_untrusted_meta(payload)
    }

    /// Read the required `lint-response` payload with checked validation.
    pub fn lint_response_checked(&self) -> Result<&'a ArchivedLintResponseV1, BoundaryError> {
        let (entry, payload) = self
            .find(IFACE_LINT_RESPONSE)
            .ok_or(BoundaryError::MissingInterface(IFACE_LINT_RESPONSE))?;
        check_major(
            IFACE_LINT_RESPONSE,
            entry.ver_major,
            entry.ver_minor,
            LINT_RESPONSE_MAJOR,
        )?;
        read_untrusted_response(payload)
    }

    /// Read the host-written `ast-core` payload without re-running bytecheck.
    ///
    /// # Safety
    ///
    /// The `ast-core` payload must be a valid `AstCoreV1` archive that the host produced
    /// in-process with `tzlint_ast::to_archive` for the current file. It must never be
    /// plugin output, a cached archive, or any external/untrusted bytes. The caller must
    /// also ensure the payload remains valid for the returned borrow.
    pub unsafe fn ast_core_host_unchecked(&self) -> Result<&'a ArchivedAst, BoundaryError> {
        let (entry, payload) = self
            .find(IFACE_AST_CORE)
            .ok_or(BoundaryError::MissingInterface(IFACE_AST_CORE))?;
        check_major(
            IFACE_AST_CORE,
            entry.ver_major,
            entry.ver_minor,
            AST_CORE_MAJOR,
        )?;
        // SAFETY: This delegates to `access_host_ast_unchecked`, whose full safety contract
        // applies to the `ast-core` payload. The directory entry major version was checked
        // above; the caller of this unsafe method owns the host-written-archive guarantee.
        unsafe { access_host_ast_unchecked(payload) }
    }
}

/// Access a host-written `ast-core` archive without re-running bytecheck.
///
/// Performs O(1) defensive guards for minimum archived size and address alignment before
/// calling `rkyv::access_unchecked`.
///
/// # Safety
///
/// `bytes` must be a host-written `AstCoreV1` archive produced in-process by
/// `tzlint_ast::to_archive` for the current file, with a valid archive layout (including
/// all internal relative pointers). It must **never** point at plugin output, a cached
/// archive, or any bytes received across an untrusted boundary; those must use
/// [`read_untrusted_ast`]. A corruption or forged layout here is a host bug and invoking
/// this function with such bytes is undefined behavior.
pub unsafe fn access_host_ast_unchecked(bytes: &[u8]) -> Result<&ArchivedAst, BoundaryError> {
    let required = core::mem::size_of::<ArchivedAst>();
    let actual = bytes.len();
    if actual < required {
        return Err(BoundaryError::BufferTooShort { required, actual });
    }
    let required_align = core::mem::align_of::<ArchivedAst>();
    let addr = bytes.as_ptr() as usize;
    // `rkyv::access_unchecked` places the root at the end of the buffer, so both the
    // buffer base and the root address (`addr + (len - size_of::<ArchivedAst>())`) must
    // satisfy the archived type's alignment; a non-multiple length can misalign the root
    // even when the base is aligned.
    let root_addr = addr.wrapping_add(actual - required);
    if !addr.is_multiple_of(required_align) || !root_addr.is_multiple_of(required_align) {
        let offending = if !addr.is_multiple_of(required_align) {
            addr
        } else {
            root_addr
        };
        return Err(BoundaryError::Misaligned {
            required: required_align,
            addr: offending,
        });
    }
    // SAFETY: The caller guarantees `bytes` is a valid host-produced `AstCoreV1` archive,
    // and the guards above ensure its length and alignment meet the archived type's
    // requirements before `access_unchecked` reads it in place. This is the single
    // `access_unchecked` carve-out in the ABI; untrusted data stays on checked `access`.
    let archived = unsafe { rkyv::access_unchecked::<ArchivedAst>(bytes) };
    Ok(archived)
}

#[cfg(test)]
mod tests {
    use super::*;

    use alloc::string::String;
    use alloc::vec;

    use tzlint_ast::morphology::{MorphologyBuilder, to_archive_morphology};
    use tzlint_ast::{Ast, Node, NodeId, NodeKind, OptionNodeId, Span, to_archive};

    use crate::dir::InterfaceDirectoryBuilder;

    fn canonical_ast() -> Ast {
        let nodes = vec![
            Node {
                kind: NodeKind::ROOT,
                span: Span::new(0, 2),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(1)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::PARAGRAPH,
                span: Span::new(0, 2),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(2)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::TEXT,
                span: Span::new(0, 2),
                parent: NodeId(1),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            },
        ];
        Ast {
            nodes,
            text: String::from("Hi"),
            root: NodeId(0),
        }
    }

    fn expect_err<T>(result: Result<T, BoundaryError>) -> BoundaryError {
        match result {
            Ok(_) => panic!("expected a boundary error"),
            Err(error) => error,
        }
    }

    fn directory_with(
        name: &str,
        ver_major: u16,
        ver_minor: u16,
        payload: &[u8],
    ) -> crate::AlignedVec {
        let mut builder = InterfaceDirectoryBuilder::new();
        builder.add(name, ver_major, ver_minor, payload).unwrap();
        builder.finish_aligned().unwrap()
    }

    #[test]
    fn access_host_ast_unchecked_guards_alignment_and_length() {
        let ast = canonical_ast();
        let aligned = to_archive(&ast).unwrap();
        let required = core::mem::size_of::<ArchivedAst>();

        // A 1-byte-shifted base is misaligned even when the trailing root happens to remain
        // aligned; the offending base address is reported.
        let shifted = aligned.get(1..).unwrap();
        let err = expect_err(unsafe { access_host_ast_unchecked(shifted) });
        match err {
            BoundaryError::Misaligned {
                required: req,
                addr,
            } => {
                assert_eq!(req, core::mem::align_of::<ArchivedAst>());
                assert_eq!(addr, shifted.as_ptr() as usize);
            }
            other => panic!("expected Misaligned, got {other:?}"),
        }

        // An aligned base with a length that leaves the root misaligned (size + 1) must be
        // rejected before `access_unchecked`.
        let mut misaligned_root = crate::AlignedVec::<16>::with_capacity(required + 1);
        misaligned_root.resize(required + 1, 0);
        assert_eq!(misaligned_root.as_ptr() as usize % 16, 0);
        let base = misaligned_root.as_ptr() as usize;
        let err = expect_err(unsafe { access_host_ast_unchecked(misaligned_root.as_slice()) });
        match err {
            BoundaryError::Misaligned {
                required: req,
                addr,
            } => {
                assert_eq!(req, core::mem::align_of::<ArchivedAst>());
                assert_eq!(addr, base + 1);
            }
            other => panic!("expected Misaligned root, got {other:?}"),
        }

        // Short buffers fail the minimum-size guard before the alignment check.
        let short = [0u8; 1];
        let err = expect_err(unsafe { access_host_ast_unchecked(&short) });
        match err {
            BoundaryError::BufferTooShort {
                required: req,
                actual,
            } => {
                assert_eq!(req, required);
                assert_eq!(actual, 1);
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }

        let truncated = aligned.get(..required - 1).unwrap();
        let err = expect_err(unsafe { access_host_ast_unchecked(truncated) });
        assert!(matches!(err, BoundaryError::BufferTooShort { .. }));
    }

    #[test]
    fn finish_aligned_and_host_reader_match_checked_reader() {
        let ast = canonical_ast();
        let ast_bytes = to_archive(&ast).unwrap();
        let dir = directory_with(IFACE_AST_CORE, 1, 0, ast_bytes.as_slice());
        assert_eq!(dir.as_ptr() as usize % 16, 0);

        let view = InterfaceDirView::parse(dir.as_slice()).unwrap();
        let checked = view.ast_core_checked().unwrap();
        // SAFETY: `dir` was built in this test from a host-written `to_archive` payload,
        // only the host-owned `ast-core` interface is read unchecked, and the directory
        // view is validated before access.
        let host = unsafe { view.ast_core_host_unchecked() }.unwrap();

        assert_eq!(host.root(), checked.root());
        assert_eq!(host.len(), checked.len());
        assert_eq!(host.text(), checked.text());
        assert_eq!(host.text(), "Hi");
        assert_eq!(host.node(NodeId(0)).unwrap().kind(), NodeKind::ROOT);
        assert_eq!(host.node(NodeId(1)).unwrap().kind(), NodeKind::PARAGRAPH);
        let text = host.node(NodeId(2)).unwrap();
        assert_eq!(text.kind(), NodeKind::TEXT);
        assert_eq!(text.span(), Span::new(0, 2));
        assert_eq!(text.parent(), NodeId(1));
        assert_eq!(text.first_child(), None);
        assert_eq!(text.next_sibling(), None);
        assert_eq!(host.text_of(text.span()), Some("Hi"));
        assert_eq!(host.node(NodeId(0)).unwrap().span(), Span::new(0, 2));
    }

    #[test]
    fn run_config_checked_validates_archive_and_versions() {
        use crate::wire::{ActiveRuleConfig, RunConfigV1, WireSeverity, to_archive_run_config};

        let config = RunConfigV1 {
            active_rules: vec![ActiveRuleConfig {
                rule_id: String::from("acme/no-foo"),
                severity: WireSeverity::Warning,
                options_json: Some(String::from(r#"{"x":1}"#)),
            }],
        };
        let payload = to_archive_run_config(&config).unwrap();
        let valid = directory_with(IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, 0, payload.as_slice());
        let view = InterfaceDirView::parse(valid.as_slice()).unwrap();
        let archived = view.run_config_checked().unwrap().unwrap();
        assert_eq!(archived.active_rules.len(), 1);
        assert_eq!(
            archived.active_rules.first().unwrap().rule_id.as_ref(),
            "acme/no-foo"
        );

        let invalid = directory_with(IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, 0, &[0xFF, 0xFE]);
        let view = InterfaceDirView::parse(invalid.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.run_config_checked()),
            BoundaryError::Abi(_)
        ));

        let incompatible = directory_with(IFACE_RUN_CONFIG, 2, 5, payload.as_slice());
        let view = InterfaceDirView::parse(incompatible.as_slice()).unwrap();
        match expect_err(view.run_config_checked()) {
            BoundaryError::IncompatibleInterfaceVersion {
                name,
                expected_major,
                found_major,
                found_minor,
            } => {
                assert_eq!(name, IFACE_RUN_CONFIG);
                assert_eq!(expected_major, RUN_CONFIG_MAJOR);
                assert_eq!(found_major, 2);
                assert_eq!(found_minor, 5);
            }
            other => panic!("expected IncompatibleInterfaceVersion, got {other:?}"),
        }
    }

    #[test]
    fn locale_checked_validates_archive_and_versions() {
        use crate::wire::{LocaleV1, to_archive_locale};

        let locale = LocaleV1 {
            message_language: String::from("en"),
        };
        let payload = to_archive_locale(&locale).unwrap();
        let valid = directory_with(IFACE_LOCALE, LOCALE_MAJOR, LOCALE_MINOR, payload.as_slice());
        let view = InterfaceDirView::parse(valid.as_slice()).unwrap();
        let archived = view.locale_checked().unwrap().unwrap();
        assert_eq!(archived.message_language.as_ref(), "en");

        let invalid = directory_with(
            IFACE_LOCALE,
            LOCALE_MAJOR,
            LOCALE_MINOR,
            &[0xC3, 0x28, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        );
        let view = InterfaceDirView::parse(invalid.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.locale_checked()),
            BoundaryError::Abi(_)
        ));

        let truncated = directory_with(IFACE_LOCALE, LOCALE_MAJOR, LOCALE_MINOR, &payload[..3]);
        let view = InterfaceDirView::parse(truncated.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.locale_checked()),
            BoundaryError::Abi(_)
        ));

        let missing = InterfaceDirectoryBuilder::new().finish_aligned().unwrap();
        let view = InterfaceDirView::parse(missing.as_slice()).unwrap();
        assert!(view.locale_checked().unwrap().is_none());

        let incompatible = directory_with(IFACE_LOCALE, 2, 5, payload.as_slice());
        let view = InterfaceDirView::parse(incompatible.as_slice()).unwrap();
        match expect_err(view.locale_checked()) {
            BoundaryError::IncompatibleInterfaceVersion {
                name,
                expected_major,
                found_major,
                found_minor,
            } => {
                assert_eq!(name, IFACE_LOCALE);
                assert_eq!(expected_major, LOCALE_MAJOR);
                assert_eq!(found_major, 2);
                assert_eq!(found_minor, 5);
            }
            other => panic!("expected IncompatibleInterfaceVersion, got {other:?}"),
        }
    }

    #[test]
    fn symmetric_meta_and_response_directories_roundtrip_and_ignore_unknown_entries() {
        use crate::wire::{
            LintResponseV1, PluginMetaV1, WireRuleMeta, WireSeverity, to_archive_meta,
            to_archive_response,
        };

        let rule = WireRuleMeta {
            rule_id: String::from("acme/no-foo"),
            description: String::from("No foo"),
            default_severity: WireSeverity::Warning,
            default_enabled: true,
            requires_interfaces: vec![crate::InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            }],
            node_kinds: vec![NodeKind::TEXT],
            applicability: crate::WireApplicability::Universal,
        };
        let meta = PluginMetaV1 {
            plugin_version: String::from("0.1.0"),
            rules: vec![rule],
        };
        let meta_dir = encode_meta_directory(&meta).unwrap();
        let view = InterfaceDirView::parse(meta_dir.as_slice()).unwrap();
        assert_eq!(view.header().magic, crate::DIR_MAGIC);
        let archived_meta = view.plugin_meta_checked().unwrap();
        assert_eq!(archived_meta.plugin_version.as_ref(), "0.1.0");
        assert_eq!(archived_meta.rules.len(), 1);

        let response = LintResponseV1 {
            diagnostics: Vec::new(),
            error: Some(String::from("partial")),
        };
        let response_dir = encode_response_directory(&response).unwrap();
        let view = InterfaceDirView::parse(response_dir.as_slice()).unwrap();
        let archived_response = view.lint_response_checked().unwrap();
        assert_eq!(
            archived_response.error.as_ref().unwrap().as_str(),
            "partial"
        );

        // A forward-compatible extra directory entry is ignored by the named readers.
        let meta_payload = to_archive_meta(&meta).unwrap();
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(
                IFACE_PLUGIN_META,
                PLUGIN_META_MAJOR,
                PLUGIN_META_MINOR,
                meta_payload.as_slice(),
            )
            .unwrap()
            .add("future-entry", 9, 9, b"junk")
            .unwrap();
        let dir = builder.finish_aligned().unwrap();
        let view = InterfaceDirView::parse(dir.as_slice()).unwrap();
        assert_eq!(view.plugin_meta_checked().unwrap().rules.len(), 1);

        let response_payload = to_archive_response(&response).unwrap();
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(
                IFACE_LINT_RESPONSE,
                LINT_RESPONSE_MAJOR,
                LINT_RESPONSE_MINOR,
                response_payload.as_slice(),
            )
            .unwrap()
            .add("future-entry", 9, 9, b"junk")
            .unwrap();
        let dir = builder.finish_aligned().unwrap();
        let view = InterfaceDirView::parse(dir.as_slice()).unwrap();
        assert!(view.lint_response_checked().unwrap().diagnostics.is_empty());

        // Wrong major versions are rejected for both named interfaces.
        let bad_meta = directory_with(IFACE_PLUGIN_META, 2, 1, meta_payload.as_slice());
        let view = InterfaceDirView::parse(bad_meta.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.plugin_meta_checked()),
            BoundaryError::IncompatibleInterfaceVersion {
                name: IFACE_PLUGIN_META,
                expected_major: PLUGIN_META_MAJOR,
                found_major: 2,
                found_minor: 1,
            }
        ));
        let bad_response = directory_with(IFACE_LINT_RESPONSE, 2, 1, response_payload.as_slice());
        let view = InterfaceDirView::parse(bad_response.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.lint_response_checked()),
            BoundaryError::IncompatibleInterfaceVersion {
                name: IFACE_LINT_RESPONSE,
                expected_major: LINT_RESPONSE_MAJOR,
                found_major: 2,
                found_minor: 1,
            }
        ));
    }

    #[test]
    fn directory_readers_handle_missing_optional_and_major_versions() {
        let empty = InterfaceDirectoryBuilder::new().finish_aligned().unwrap();
        let view = InterfaceDirView::parse(empty.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.ast_core_checked()),
            BoundaryError::MissingInterface(IFACE_AST_CORE)
        ));
        assert!(view.morphology_checked().unwrap().is_none());
        assert!(view.run_config_checked().unwrap().is_none());
        assert!(view.locale_checked().unwrap().is_none());
        assert!(matches!(
            expect_err(view.plugin_meta_checked()),
            BoundaryError::MissingInterface(IFACE_PLUGIN_META)
        ));
        assert!(matches!(
            expect_err(view.lint_response_checked()),
            BoundaryError::MissingInterface(IFACE_LINT_RESPONSE)
        ));

        let ast_bytes = to_archive(&canonical_ast()).unwrap();
        let incompatible = directory_with(IFACE_AST_CORE, 2, 1, ast_bytes.as_slice());
        let view = InterfaceDirView::parse(incompatible.as_slice()).unwrap();
        match expect_err(view.ast_core_checked()) {
            BoundaryError::IncompatibleInterfaceVersion {
                name,
                expected_major,
                found_major,
                found_minor,
            } => {
                assert_eq!(name, IFACE_AST_CORE);
                assert_eq!(expected_major, AST_CORE_MAJOR);
                assert_eq!(found_major, 2);
                assert_eq!(found_minor, 1);
            }
            other => panic!("expected IncompatibleInterfaceVersion, got {other:?}"),
        }

        // A newer minor on the same major is forward-compatible and accepted.
        let newer_minor = directory_with(IFACE_AST_CORE, 1, 3, ast_bytes.as_slice());
        let view = InterfaceDirView::parse(newer_minor.as_slice()).unwrap();
        assert_eq!(view.ast_core_checked().unwrap().text(), "Hi");

        // Morphology follows the same major-only compatibility rule.
        let morph = MorphologyBuilder::new().finish();
        let morph_bytes = to_archive_morphology(&morph).unwrap();
        let newer_minor = directory_with(IFACE_MORPHOLOGY, 1, 3, morph_bytes.as_slice());
        let view = InterfaceDirView::parse(newer_minor.as_slice()).unwrap();
        assert_eq!(
            view.morphology_checked()
                .unwrap()
                .unwrap()
                .interface_version(),
            1
        );

        let bad_major = directory_with(IFACE_MORPHOLOGY, 2, 0, morph_bytes.as_slice());
        let view = InterfaceDirView::parse(bad_major.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.morphology_checked()),
            BoundaryError::IncompatibleInterfaceVersion {
                name: IFACE_MORPHOLOGY,
                expected_major: MORPHOLOGY_MAJOR,
                found_major: 2,
                found_minor: 0
            }
        ));
    }
}
