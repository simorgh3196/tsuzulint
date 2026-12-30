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

use tzlint_ast::ArchivedAst;
use tzlint_ast::morphology::ArchivedMorphologyV1;

use crate::dir::{
    DirError, IFACE_AST_CORE, IFACE_MORPHOLOGY, IFACE_RULE_OPTIONS, InterfaceDirView,
};
use crate::wire::{AbiError, ArchivedLintResponseV1, ArchivedPluginMetaV1};

/// Major version of the frozen `AstCoreV1` interface.
pub const AST_CORE_MAJOR: u16 = 1;
/// Major version of the `MorphologyV1` interface.
pub const MORPHOLOGY_MAJOR: u16 = 1;
/// Major version of the rule-options JSON interface.
pub const RULE_OPTIONS_MAJOR: u16 = 1;

/// Errors produced by the checked plugin-boundary readers.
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
    /// A rule-options payload is not valid UTF-8.
    InvalidUtf8,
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
            Self::InvalidUtf8 => f.write_str("interface payload is not valid UTF-8"),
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
            | Self::InvalidUtf8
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

/// Checked read of a lint response from untrusted bytes.
pub fn read_untrusted_response(bytes: &[u8]) -> Result<&ArchivedLintResponseV1, BoundaryError> {
    crate::wire::access_response(bytes).map_err(BoundaryError::Abi)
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

    /// Read the optional `rule-options` payload as validated UTF-8 JSON text.
    pub fn rule_options_json(&self) -> Result<Option<&'a str>, BoundaryError> {
        let Some((entry, payload)) = self.find(IFACE_RULE_OPTIONS) else {
            return Ok(None);
        };
        check_major(
            IFACE_RULE_OPTIONS,
            entry.ver_major,
            entry.ver_minor,
            RULE_OPTIONS_MAJOR,
        )?;
        core::str::from_utf8(payload)
            .map(Some)
            .map_err(|_| BoundaryError::InvalidUtf8)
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

        // A 1-byte-shifted slice has a misaligned base even though its root address is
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
    fn rule_options_json_validates_utf8_and_versions() {
        let valid = directory_with(IFACE_RULE_OPTIONS, 1, 3, br#"{"x":1}"#);
        let view = InterfaceDirView::parse(valid.as_slice()).unwrap();
        assert_eq!(view.rule_options_json().unwrap(), Some(r#"{"x":1}"#));

        let invalid = directory_with(IFACE_RULE_OPTIONS, 1, 0, &[0xFF, 0xFE]);
        let view = InterfaceDirView::parse(invalid.as_slice()).unwrap();
        assert!(matches!(
            expect_err(view.rule_options_json()),
            BoundaryError::InvalidUtf8
        ));

        let incompatible = directory_with(IFACE_RULE_OPTIONS, 2, 5, b"{}");
        let view = InterfaceDirView::parse(incompatible.as_slice()).unwrap();
        match expect_err(view.rule_options_json()) {
            BoundaryError::IncompatibleInterfaceVersion {
                name,
                expected_major,
                found_major,
                found_minor,
            } => {
                assert_eq!(name, IFACE_RULE_OPTIONS);
                assert_eq!(expected_major, RULE_OPTIONS_MAJOR);
                assert_eq!(found_major, 2);
                assert_eq!(found_minor, 5);
            }
            other => panic!("expected IncompatibleInterfaceVersion, got {other:?}"),
        }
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
        assert!(view.rule_options_json().unwrap().is_none());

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
