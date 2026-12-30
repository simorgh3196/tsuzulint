//! Type-safe byte coordinate newtypes.
//!
//! [`FileOffset`] is an absolute byte offset from the start of the original file. [`LocalSpan`]
//! is a byte span relative to a sub-slice (for example, a BOM-stripped parse buffer or a CSV
//! cell). Keeping the two in distinct newtypes prevents accidentally mixing local parser spans
//! with file-absolute diagnostic coordinates; rebasing is an explicit, saturating conversion.

use tzlint_ast::Span;
use tzlint_pdk::Diagnostic;

/// An absolute byte offset from the start of the original file.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileOffset(u32);

impl FileOffset {
    /// The start of the file (byte offset 0).
    pub const ZERO: Self = Self(0);

    /// Construct a file offset from a byte count.
    #[inline]
    #[must_use]
    pub const fn new(bytes: u32) -> Self {
        Self(bytes)
    }

    /// The raw byte offset.
    #[inline]
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// The canonical UTF-8 BOM prefix length of `source`: 3 bytes when it starts with U+FEFF,
    /// otherwise 0.
    #[must_use]
    pub fn bom_of(source: &str) -> Self {
        if source.starts_with('\u{feff}') {
            Self(3)
        } else {
            Self::ZERO
        }
    }

    /// Advance by `delta` bytes, saturating at [`u32::MAX`].
    #[inline]
    #[must_use]
    pub const fn advance(self, delta: Self) -> Self {
        Self(self.0.saturating_add(delta.0))
    }

    /// Whether this offset is the start of the file.
    #[inline]
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// Rebase a local span into file-absolute coordinates, saturating at [`u32::MAX`].
    #[inline]
    #[must_use]
    pub const fn rebase_span(self, local: LocalSpan) -> Span {
        let span = local.as_span();
        Span::new(
            self.advance(Self(span.start)).as_u32(),
            self.advance(Self(span.end)).as_u32(),
        )
    }

    /// Rebase every diagnostic span and every fix span from local coordinates into
    /// original-file coordinates. A no-op when this offset is [`FileOffset::ZERO`].
    pub fn rebase_diagnostics(self, diagnostics: &mut [Diagnostic]) {
        if self.is_zero() {
            return;
        }
        for diagnostic in diagnostics {
            diagnostic.span = self.rebase_span(LocalSpan::from_span(diagnostic.span));
            for fix in &mut diagnostic.fixes {
                fix.span = self.rebase_span(LocalSpan::from_span(fix.span));
            }
        }
    }
}

/// A byte span strictly relative to a sub-slice or BOM-stripped parse buffer.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalSpan(Span);

impl LocalSpan {
    /// Construct a local span covering `[start, end)`.
    #[inline]
    #[must_use]
    pub const fn new(start: u32, end: u32) -> Self {
        Self(Span::new(start, end))
    }

    /// Wrap an existing span as a local span.
    #[inline]
    #[must_use]
    pub const fn from_span(span: Span) -> Self {
        Self(span)
    }

    /// The underlying byte span.
    #[inline]
    #[must_use]
    pub const fn as_span(self) -> Span {
        self.0
    }

    /// Rebase this local span by `base` into file-absolute coordinates.
    #[inline]
    #[must_use]
    pub const fn rebase(self, base: FileOffset) -> Span {
        base.rebase_span(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tzlint_pdk::{Fix, Severity};

    #[test]
    fn newtypes_are_zero_cost_wrappers() {
        assert_eq!(
            core::mem::size_of::<FileOffset>(),
            core::mem::size_of::<u32>()
        );
        assert_eq!(
            core::mem::size_of::<LocalSpan>(),
            core::mem::size_of::<Span>()
        );
    }

    #[test]
    fn file_offset_accessors_and_saturating_advance() {
        assert_eq!(FileOffset::ZERO.as_u32(), 0);
        assert!(FileOffset::ZERO.is_zero());
        assert!(!FileOffset::new(1).is_zero());
        assert_eq!(FileOffset::new(7).as_u32(), 7);
        assert_eq!(
            FileOffset::new(u32::MAX - 2).advance(FileOffset::new(10)),
            FileOffset::new(u32::MAX)
        );
        assert_eq!(
            FileOffset::new(10).advance(FileOffset::new(5)),
            FileOffset::new(15)
        );
    }

    #[test]
    fn bom_of_detects_only_a_leading_utf8_bom() {
        assert_eq!(FileOffset::bom_of(""), FileOffset::ZERO);
        assert_eq!(FileOffset::bom_of("plain"), FileOffset::ZERO);
        assert_eq!(FileOffset::bom_of("a\u{feff}b"), FileOffset::ZERO);
        assert_eq!(FileOffset::bom_of("\u{feff}plain"), FileOffset::new(3));
        assert_eq!(FileOffset::bom_of("\u{feff}"), FileOffset::new(3));
    }

    #[test]
    fn local_span_constructors_and_rebase() {
        let local = LocalSpan::new(2, 6);
        assert_eq!(local.as_span(), Span::new(2, 6));
        assert_eq!(LocalSpan::from_span(Span::new(2, 6)), local);

        let base = FileOffset::new(10);
        assert_eq!(local.rebase(base), Span::new(12, 16));
        assert_eq!(base.rebase_span(local), Span::new(12, 16));

        // Rebase uses the same saturating arithmetic as `advance`.
        let far = LocalSpan::new(u32::MAX - 1, u32::MAX);
        assert_eq!(
            far.rebase(FileOffset::new(10)),
            Span::new(u32::MAX, u32::MAX)
        );
    }

    #[test]
    fn rebase_diagnostics_shifts_span_and_fix_spans() {
        let mut diagnostics = vec![
            Diagnostic::new("rule-a", Severity::Warning, Span::new(1, 3), "first")
                .with_fix(Fix::replace(Span::new(2, 4), "x"))
                .with_fix(Fix::delete(Span::new(0, 1))),
            Diagnostic::new("rule-b", Severity::Error, Span::new(5, 6), "second"),
        ];

        FileOffset::new(10).rebase_diagnostics(&mut diagnostics);

        assert_eq!(diagnostics[0].span, Span::new(11, 13));
        assert_eq!(diagnostics[0].fixes[0].span, Span::new(12, 14));
        assert_eq!(diagnostics[0].fixes[1].span, Span::new(10, 11));
        assert_eq!(diagnostics[1].span, Span::new(15, 16));
    }

    #[test]
    fn rebase_diagnostics_at_zero_is_a_no_op() {
        let original = vec![
            Diagnostic::new("rule-a", Severity::Warning, Span::new(1, 3), "first")
                .with_fix(Fix::replace(Span::new(2, 4), "x")),
        ];
        let mut diagnostics = original.clone();
        FileOffset::ZERO.rebase_diagnostics(&mut diagnostics);
        assert_eq!(diagnostics, original);
    }
}
