//! Fixed-layout, little-endian interface directory (not rkyv).
//!
//! The directory is the top-level framing for the bytes exchanged across the plugin
//! boundary. It has a 16-byte header, a 32-byte-per-entry table, and payloads that start
//! on 16-byte aligned offsets after the table.

use alloc::vec::Vec;
use core::fmt;

use rkyv::util::AlignedVec;

use crate::ABI_VERSION;

/// The directory magic (`"TZLD"`).
pub const DIR_MAGIC: [u8; 4] = *b"TZLD";
/// Size of the directory header in bytes.
pub const DIR_HEADER_SIZE: usize = 16;
/// Size of one entry-table record in bytes.
pub const DIR_ENTRY_SIZE: usize = 32;
/// Alignment of every payload offset, in bytes.
pub const DIR_PAYLOAD_ALIGN: usize = 16;
/// Maximum length of an interface name, including NUL padding, in bytes.
pub const DIR_NAME_LEN: usize = 16;

/// Well-known interface name for the frozen [`AstCoreV1`](tzlint_ast::Ast) payload.
pub const IFACE_AST_CORE: &str = "ast-core";
/// Well-known interface name for the `MorphologyV1` payload.
pub const IFACE_MORPHOLOGY: &str = "morphology";
/// Well-known interface name for the active-rule run configuration payload.
pub const IFACE_RUN_CONFIG: &str = "run-config";
/// Well-known interface name for the plugin metadata payload.
pub const IFACE_PLUGIN_META: &str = "plugin-meta";
/// Well-known interface name for the lint response payload.
pub const IFACE_LINT_RESPONSE: &str = "lint-response";
/// Well-known interface name for the diagnostic locale payload.
pub const IFACE_LOCALE: &str = "locale";

// Compile-time guards for the fixed on-disk layout constants.
const _: () = {
    assert!(DIR_HEADER_SIZE == 16);
    assert!(DIR_ENTRY_SIZE == 32);
    assert!(DIR_NAME_LEN == 16);
    assert!(DIR_PAYLOAD_ALIGN == 16);
    assert!(AlignedVec::<16>::ALIGNMENT >= DIR_PAYLOAD_ALIGN);
};

/// The parsed directory header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceDirHeader {
    /// Directory magic, always [`DIR_MAGIC`].
    pub magic: [u8; 4],
    /// ABI version, always [`ABI_VERSION`] for a valid directory.
    pub abi_version: u32,
    /// Number of entries in the directory table.
    pub entry_count: u32,
    /// Reserved flags, always `0` for a valid directory.
    pub flags: u32,
}

/// One parsed interface directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceDirEntry<'a> {
    /// Interface name (ASCII, validated as non-empty).
    pub name: &'a str,
    /// Interface major version.
    pub ver_major: u16,
    /// Interface minor version.
    pub ver_minor: u16,
    /// Byte offset of the payload within the directory buffer.
    pub off: u32,
    /// Byte length of the payload.
    pub len: u32,
    /// Reserved field, always `0` for a valid directory.
    pub reserved: u32,
}

/// Errors produced when building or parsing an interface directory.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirError {
    /// The buffer is shorter than the header or entry table requires.
    Truncated,
    /// The four-byte magic did not match [`DIR_MAGIC`].
    InvalidMagic,
    /// The header's ABI version is not [`ABI_VERSION`].
    UnsupportedVersion(u32),
    /// The header's reserved flags field is nonzero.
    NonZeroFlags(u32),
    /// A size or offset calculation overflowed `u32` or `usize`.
    Overflow,
    /// An interface name is empty, longer than [`DIR_NAME_LEN`], non-ASCII, contains NUL,
    /// or has nonzero padding bytes.
    InvalidName,
    /// Two entries declare the same interface name.
    DuplicateName,
    /// An entry's reserved field is nonzero.
    NonZeroReserved,
    /// An entry payload offset is not aligned to [`DIR_PAYLOAD_ALIGN`].
    UnalignedPayload(u32),
    /// An entry payload starts before the end of the entry table.
    PayloadBeforeTable(u32),
    /// An entry payload extends past the end of the buffer or the table end overflows.
    PayloadOutOfBounds,
    /// Two entry payload ranges overlap.
    OverlappingPayloads,
}

impl fmt::Display for DirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("interface directory is truncated"),
            Self::InvalidMagic => f.write_str("interface directory magic is invalid"),
            Self::UnsupportedVersion(v) => {
                write!(f, "unsupported interface directory ABI version {v}")
            }
            Self::NonZeroFlags(v) => write!(f, "interface directory flags must be zero, got {v}"),
            Self::Overflow => f.write_str("interface directory size or offset overflowed"),
            Self::InvalidName => f.write_str("interface name is invalid"),
            Self::DuplicateName => f.write_str("duplicate interface name"),
            Self::NonZeroReserved => f.write_str("interface entry reserved field must be zero"),
            Self::UnalignedPayload(off) => {
                write!(f, "interface payload offset {off} is not 16-byte aligned")
            }
            Self::PayloadBeforeTable(off) => {
                write!(
                    f,
                    "interface payload offset {off} falls inside the entry table"
                )
            }
            Self::PayloadOutOfBounds => f.write_str("interface payload is out of bounds"),
            Self::OverlappingPayloads => f.write_str("interface payload ranges overlap"),
        }
    }
}

impl core::error::Error for DirError {}

/// Encode an interface name into its 16-byte NUL-padded form.
fn encode_name(name: &str) -> Result<[u8; DIR_NAME_LEN], DirError> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > DIR_NAME_LEN {
        return Err(DirError::InvalidName);
    }
    if !bytes.is_ascii() || bytes.contains(&0) {
        return Err(DirError::InvalidName);
    }
    let mut out = [0u8; DIR_NAME_LEN];
    let dst = out.get_mut(..bytes.len()).ok_or(DirError::InvalidName)?;
    dst.copy_from_slice(bytes);
    Ok(out)
}

/// Decode a 16-byte NUL-padded name, rejecting invalid encodings.
fn decode_name(raw: &[u8]) -> Result<&str, DirError> {
    if raw.len() != DIR_NAME_LEN {
        return Err(DirError::InvalidName);
    }
    let (prefix, suffix) = match raw.iter().position(|&byte| byte == 0) {
        Some(index) => {
            let (prefix, rest) = raw.split_at_checked(index).ok_or(DirError::InvalidName)?;
            let suffix = rest.get(1..).ok_or(DirError::InvalidName)?;
            (prefix, suffix)
        }
        None => (raw, &[][..]),
    };
    if prefix.is_empty() || !prefix.is_ascii() || suffix.iter().any(|&byte| byte != 0) {
        return Err(DirError::InvalidName);
    }
    core::str::from_utf8(prefix).map_err(|_| DirError::InvalidName)
}

/// Round `value` up to the next [`DIR_PAYLOAD_ALIGN`]-byte boundary.
fn align_up(value: usize) -> Result<usize, DirError> {
    if value.is_multiple_of(DIR_PAYLOAD_ALIGN) {
        Ok(value)
    } else {
        let remainder = value % DIR_PAYLOAD_ALIGN;
        value
            .checked_add(DIR_PAYLOAD_ALIGN - remainder)
            .ok_or(DirError::Overflow)
    }
}

fn read_array<const N: usize>(buf: &[u8], offset: usize) -> Option<[u8; N]> {
    let end = offset.checked_add(N)?;
    let slice = buf.get(offset..end)?;
    slice.try_into().ok()
}

fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(read_array(buf, offset)?))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(read_array(buf, offset)?))
}

#[derive(Debug, Clone)]
struct BuilderEntry {
    name: [u8; DIR_NAME_LEN],
    ver_major: u16,
    ver_minor: u16,
    payload: Vec<u8>,
}

/// Builds a canonical, fixed-layout interface directory.
#[derive(Debug, Clone, Default)]
pub struct InterfaceDirectoryBuilder {
    entries: Vec<BuilderEntry>,
}

impl InterfaceDirectoryBuilder {
    /// A new, empty directory builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an interface entry with the given semver component and payload bytes.
    ///
    /// Rejects invalid names, duplicate names, and sizes that do not fit the `u32` wire
    /// fields.
    pub fn add(
        &mut self,
        name: &str,
        ver_major: u16,
        ver_minor: u16,
        payload: &[u8],
    ) -> Result<&mut Self, DirError> {
        let encoded = encode_name(name)?;
        if self.entries.iter().any(|entry| entry.name == encoded) {
            return Err(DirError::DuplicateName);
        }
        let new_count = self
            .entries
            .len()
            .checked_add(1)
            .ok_or(DirError::Overflow)?;
        u32::try_from(new_count).map_err(|_| DirError::Overflow)?;
        u32::try_from(payload.len()).map_err(|_| DirError::Overflow)?;
        self.entries.push(BuilderEntry {
            name: encoded,
            ver_major,
            ver_minor,
            payload: payload.to_vec(),
        });
        Ok(self)
    }

    /// Finish the directory, laying out payloads on aligned offsets after the entry table.
    pub fn finish(&self) -> Result<Vec<u8>, DirError> {
        let entry_count = u32::try_from(self.entries.len()).map_err(|_| DirError::Overflow)?;
        let table_bytes = self
            .entries
            .len()
            .checked_mul(DIR_ENTRY_SIZE)
            .ok_or(DirError::Overflow)?;
        let table_end = DIR_HEADER_SIZE
            .checked_add(table_bytes)
            .ok_or(DirError::Overflow)?;

        let mut cursor = table_end;
        let mut offsets: Vec<(u32, u32)> = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let aligned = align_up(cursor)?;
            let off = u32::try_from(aligned).map_err(|_| DirError::Overflow)?;
            let len = u32::try_from(entry.payload.len()).map_err(|_| DirError::Overflow)?;
            let next = aligned
                .checked_add(entry.payload.len())
                .ok_or(DirError::Overflow)?;
            u32::try_from(next).map_err(|_| DirError::Overflow)?;
            offsets.push((off, len));
            cursor = next;
        }

        let mut out = Vec::with_capacity(cursor);
        out.extend_from_slice(&DIR_MAGIC);
        out.extend_from_slice(&ABI_VERSION.to_le_bytes());
        out.extend_from_slice(&entry_count.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());

        for (entry, &(off, len)) in self.entries.iter().zip(offsets.iter()) {
            out.extend_from_slice(&entry.name);
            out.extend_from_slice(&entry.ver_major.to_le_bytes());
            out.extend_from_slice(&entry.ver_minor.to_le_bytes());
            out.extend_from_slice(&off.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        }

        for (entry, &(off, _len)) in self.entries.iter().zip(offsets.iter()) {
            let target = off as usize;
            if target < out.len() {
                return Err(DirError::Overflow);
            }
            out.resize(target, 0);
            out.extend_from_slice(&entry.payload);
        }

        Ok(out)
    }

    /// Finish the directory into a 16-byte-aligned buffer, ready for host-side use.
    ///
    /// The bytes are identical to [`finish`](Self::finish), but the allocation is aligned
    /// to at least [`DIR_PAYLOAD_ALIGN`] so the buffer's base address satisfies the
    /// aligned-archive guarantees expected by the host boundary.
    pub fn finish_aligned(&self) -> Result<AlignedVec, DirError> {
        let bytes = self.finish()?;
        let mut aligned = AlignedVec::with_capacity(bytes.len());
        aligned.extend_from_slice(&bytes);
        Ok(aligned)
    }
}

/// A validated, read-only view over an interface directory buffer.
#[derive(Debug, Clone)]
pub struct InterfaceDirView<'a> {
    header: InterfaceDirHeader,
    entries: Vec<InterfaceDirEntry<'a>>,
    buf: &'a [u8],
}

impl<'a> InterfaceDirView<'a> {
    /// Parse and validate a directory buffer from an untrusted boundary.
    ///
    /// Validates the header, entry-table bounds, every name, reserved fields, payload
    /// alignment/bounds, duplicate names, and payload overlap regardless of entry order.
    pub fn parse(buf: &'a [u8]) -> Result<Self, DirError> {
        if buf.len() < DIR_HEADER_SIZE {
            return Err(DirError::Truncated);
        }
        let magic = read_array::<4>(buf, 0).ok_or(DirError::Truncated)?;
        let abi_version = read_u32_le(buf, 4).ok_or(DirError::Truncated)?;
        let entry_count = read_u32_le(buf, 8).ok_or(DirError::Truncated)?;
        let flags = read_u32_le(buf, 12).ok_or(DirError::Truncated)?;

        if magic != DIR_MAGIC {
            return Err(DirError::InvalidMagic);
        }
        if abi_version != ABI_VERSION {
            return Err(DirError::UnsupportedVersion(abi_version));
        }
        if flags != 0 {
            return Err(DirError::NonZeroFlags(flags));
        }

        let count = entry_count as usize;
        let table_bytes = count
            .checked_mul(DIR_ENTRY_SIZE)
            .ok_or(DirError::Overflow)?;
        let table_end = DIR_HEADER_SIZE
            .checked_add(table_bytes)
            .ok_or(DirError::Overflow)?;
        if table_end > buf.len() {
            return Err(DirError::Truncated);
        }
        let table_end_u32 = u32::try_from(table_end).map_err(|_| DirError::Overflow)?;

        let mut entries: Vec<InterfaceDirEntry<'a>> = Vec::with_capacity(count);
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(count);

        for index in 0..count {
            let entry_off = index
                .checked_mul(DIR_ENTRY_SIZE)
                .and_then(|offset| DIR_HEADER_SIZE.checked_add(offset))
                .ok_or(DirError::Overflow)?;
            let name_end = entry_off
                .checked_add(DIR_NAME_LEN)
                .ok_or(DirError::Overflow)?;
            let raw_name = buf.get(entry_off..name_end).ok_or(DirError::Truncated)?;
            let name = decode_name(raw_name)?;
            let ver_major = read_u16_le(buf, entry_off + 16).ok_or(DirError::Truncated)?;
            let ver_minor = read_u16_le(buf, entry_off + 18).ok_or(DirError::Truncated)?;
            let off = read_u32_le(buf, entry_off + 20).ok_or(DirError::Truncated)?;
            let len = read_u32_le(buf, entry_off + 24).ok_or(DirError::Truncated)?;
            let reserved = read_u32_le(buf, entry_off + 28).ok_or(DirError::Truncated)?;

            if reserved != 0 {
                return Err(DirError::NonZeroReserved);
            }
            if !(off as usize).is_multiple_of(DIR_PAYLOAD_ALIGN) {
                return Err(DirError::UnalignedPayload(off));
            }
            if off < table_end_u32 {
                return Err(DirError::PayloadBeforeTable(off));
            }
            let start = off as usize;
            let end = start.checked_add(len as usize).ok_or(DirError::Overflow)?;
            if end > buf.len() {
                return Err(DirError::PayloadOutOfBounds);
            }

            entries.push(InterfaceDirEntry {
                name,
                ver_major,
                ver_minor,
                off,
                len,
                reserved,
            });
            ranges.push((start, end));
        }

        let mut names: Vec<&str> = entries.iter().map(|entry| entry.name).collect();
        names.sort_unstable();
        if names.windows(2).any(|pair| pair.first() == pair.get(1)) {
            return Err(DirError::DuplicateName);
        }

        ranges.sort_unstable();
        let mut max_end = 0usize;
        for (start, end) in ranges {
            if start < max_end {
                return Err(DirError::OverlappingPayloads);
            }
            if end > max_end {
                max_end = end;
            }
        }

        Ok(Self {
            header: InterfaceDirHeader {
                magic,
                abi_version,
                entry_count,
                flags,
            },
            entries,
            buf,
        })
    }

    /// The parsed directory header.
    #[inline]
    #[must_use]
    pub const fn header(&self) -> InterfaceDirHeader {
        self.header
    }

    /// All parsed entries, in header order.
    #[inline]
    #[must_use]
    pub fn entries(&self) -> &[InterfaceDirEntry<'a>] {
        &self.entries
    }

    /// Find an interface entry by exact name and return it with its payload bytes.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<(InterfaceDirEntry<'a>, &'a [u8])> {
        let entry = self
            .entries
            .iter()
            .copied()
            .find(|entry| entry.name == name)?;
        let start = entry.off as usize;
        let end = start.checked_add(entry.len as usize)?;
        let payload = self.buf.get(start..end)?;
        Some((entry, payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical_dir() -> Vec<u8> {
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(IFACE_AST_CORE, 1, 0, b"AST")
            .unwrap()
            .add(IFACE_MORPHOLOGY, 1, 2, b"morphology-payload")
            .unwrap()
            .add(IFACE_RUN_CONFIG, 0, 1, &[])
            .unwrap();
        builder.finish().unwrap()
    }

    #[test]
    fn builder_and_view_roundtrip() {
        let bytes = canonical_dir();
        let view = InterfaceDirView::parse(&bytes).unwrap();
        let header = view.header();
        assert_eq!(header.magic, DIR_MAGIC);
        assert_eq!(header.abi_version, ABI_VERSION);
        assert_eq!(header.entry_count, 3);
        assert_eq!(header.flags, 0);
        assert_eq!(view.entries().len(), 3);

        let (entry, payload) = view.find(IFACE_AST_CORE).unwrap();
        assert_eq!(entry.name, IFACE_AST_CORE);
        assert_eq!((entry.ver_major, entry.ver_minor), (1, 0));
        assert_eq!(entry.off % 16, 0);
        assert_eq!(payload, b"AST");

        let (_, payload) = view.find(IFACE_MORPHOLOGY).unwrap();
        assert_eq!(payload, b"morphology-payload");

        let (_, payload) = view.find(IFACE_RUN_CONFIG).unwrap();
        assert!(payload.is_empty());
        assert!(view.find("missing").is_none());
    }

    #[test]
    fn builder_rejects_invalid_and_duplicate_names() {
        let mut b = InterfaceDirectoryBuilder::new();
        assert_eq!(b.add("", 0, 0, &[]).unwrap_err(), DirError::InvalidName);
        assert_eq!(
            b.add("0123456789abcdefX", 0, 0, &[]).unwrap_err(),
            DirError::InvalidName
        );
        assert_eq!(b.add("é", 0, 0, &[]).unwrap_err(), DirError::InvalidName);
        assert_eq!(b.add("a\0b", 0, 0, &[]).unwrap_err(), DirError::InvalidName);
        b.add("ok", 1, 0, &[]).unwrap();
        assert_eq!(b.add("ok", 2, 0, &[]).unwrap_err(), DirError::DuplicateName);
    }

    #[test]
    fn parse_rejects_header_and_table_errors() {
        let bytes = canonical_dir();

        assert_eq!(
            InterfaceDirView::parse(&bytes[..DIR_HEADER_SIZE - 1]).unwrap_err(),
            DirError::Truncated
        );

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            InterfaceDirView::parse(&bad_magic).unwrap_err(),
            DirError::InvalidMagic
        );

        let mut bad_version = bytes.clone();
        bad_version[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&bad_version).unwrap_err(),
            DirError::UnsupportedVersion(2)
        );

        let mut bad_flags = bytes.clone();
        bad_flags[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&bad_flags).unwrap_err(),
            DirError::NonZeroFlags(1)
        );

        let mut bad_count = bytes.clone();
        bad_count[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&bad_count).unwrap_err(),
            DirError::Truncated
        );
    }

    fn first_entry_offset() -> usize {
        DIR_HEADER_SIZE
    }

    #[test]
    fn parse_rejects_entry_errors() {
        let bytes = canonical_dir();
        let entry = first_entry_offset();

        let mut bad_name = bytes.clone();
        bad_name[entry] = 0xFF;
        assert_eq!(
            InterfaceDirView::parse(&bad_name).unwrap_err(),
            DirError::InvalidName
        );

        let mut bad_padding = bytes.clone();
        bad_padding[entry + DIR_NAME_LEN - 1] = b'x';
        assert_eq!(
            InterfaceDirView::parse(&bad_padding).unwrap_err(),
            DirError::InvalidName
        );

        let mut empty_name = bytes.clone();
        empty_name[entry] = 0;
        assert_eq!(
            InterfaceDirView::parse(&empty_name).unwrap_err(),
            DirError::InvalidName
        );

        let mut bad_reserved = bytes.clone();
        bad_reserved[entry + 28..entry + 32].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&bad_reserved).unwrap_err(),
            DirError::NonZeroReserved
        );

        let mut unaligned = bytes.clone();
        unaligned[entry + 20..entry + 24].copy_from_slice(&113u32.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&unaligned).unwrap_err(),
            DirError::UnalignedPayload(113)
        );

        let mut before_table = bytes.clone();
        before_table[entry + 20..entry + 24].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&before_table).unwrap_err(),
            DirError::PayloadBeforeTable(0)
        );

        let mut out_of_bounds = bytes.clone();
        out_of_bounds[entry + 24..entry + 28].copy_from_slice(&10_000u32.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&out_of_bounds).unwrap_err(),
            DirError::PayloadOutOfBounds
        );

        let mut duplicate = bytes.clone();
        let second = entry + DIR_ENTRY_SIZE;
        let name = duplicate[entry..entry + DIR_NAME_LEN].to_vec();
        duplicate[second..second + DIR_NAME_LEN].copy_from_slice(&name);
        assert_eq!(
            InterfaceDirView::parse(&duplicate).unwrap_err(),
            DirError::DuplicateName
        );
    }

    #[test]
    fn parse_allows_out_of_order_payloads_but_rejects_overlap() {
        let bytes = canonical_dir();
        let entry0 = DIR_HEADER_SIZE;
        let entry1 = DIR_HEADER_SIZE + DIR_ENTRY_SIZE;

        // Swap the first two payloads' offsets/lengths: entry 0 → [128, 146), entry 1 →
        // [112, 115). Valid ranges in non-ascending entry order still parse.
        let mut out_of_order = bytes.clone();
        out_of_order[entry0 + 20..entry0 + 24].copy_from_slice(&128u32.to_le_bytes());
        out_of_order[entry0 + 24..entry0 + 28].copy_from_slice(&18u32.to_le_bytes());
        out_of_order[entry1 + 20..entry1 + 24].copy_from_slice(&112u32.to_le_bytes());
        out_of_order[entry1 + 24..entry1 + 28].copy_from_slice(&3u32.to_le_bytes());
        let view = InterfaceDirView::parse(&out_of_order).unwrap();
        assert_eq!(view.find(IFACE_AST_CORE).unwrap().1, b"morphology-payload");
        assert_eq!(view.find(IFACE_MORPHOLOGY).unwrap().1, b"AST");

        // Now make entry 1's payload overlap entry 0's higher-offset payload.
        let mut overlap = out_of_order;
        overlap[entry1 + 24..entry1 + 28].copy_from_slice(&18u32.to_le_bytes());
        assert_eq!(
            InterfaceDirView::parse(&overlap).unwrap_err(),
            DirError::OverlappingPayloads
        );
    }

    #[test]
    fn accepts_full_length_interface_name() {
        let mut b = InterfaceDirectoryBuilder::new();
        b.add("0123456789abcdef", 1, 0, b"x").unwrap();
        let bytes = b.finish().unwrap();
        let view = InterfaceDirView::parse(&bytes).unwrap();
        assert_eq!(view.entries().len(), 1);
        assert_eq!(view.find("0123456789abcdef").unwrap().1, b"x");
    }

    #[test]
    fn golden_interface_dir_layout_is_frozen() {
        let bytes = canonical_dir();
        // The frozen interface-directory wire image of `canonical_dir()`. Regenerate ONLY
        // on a deliberate ABI change; accidental layout drift fails here.
        //
        // Header (16 bytes): magic "TZLD", abi_version=1, entry_count=3, flags=0.
        // Entries (3 × 32 bytes): name[16] NUL-padded, ver_major/minor u16 LE, off/len/
        // reserved u32 LE. Payloads: 16-byte aligned with zero padding between sections.
        #[rustfmt::skip]
        const EXPECTED: &[u8] = &[
            // header
            84, 90, 76, 68, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0,
            // entry 0: "ast-core" 1.0 off=112 len=3
            97, 115, 116, 45, 99, 111, 114, 101, 0, 0, 0, 0, 0, 0, 0, 0,
            1, 0, 0, 0, 112, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0,
            // entry 1: "morphology" 1.2 off=128 len=18
            109, 111, 114, 112, 104, 111, 108, 111, 103, 121, 0, 0, 0, 0, 0, 0,
            1, 0, 2, 0, 128, 0, 0, 0, 18, 0, 0, 0, 0, 0, 0, 0,
            // entry 2: "run-config" 0.1 off=160 len=0
            114, 117, 110, 45, 99, 111, 110, 102, 105, 103, 0, 0, 0, 0, 0, 0,
            0, 0, 1, 0, 160, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            // payload 0 at 112: "AST" + 13 zero padding bytes
            65, 83, 84, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            // payload 1 at 128: "morphology-payload" + 14 zero padding bytes
            109, 111, 114, 112, 104, 111, 108, 111, 103, 121, 45, 112, 97, 121, 108, 111,
            97, 100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];

        assert_eq!(
            bytes.as_slice(),
            EXPECTED,
            "interface directory wire layout changed — actual ({} bytes) = {:?}",
            bytes.len(),
            bytes.as_slice(),
        );
    }
}
