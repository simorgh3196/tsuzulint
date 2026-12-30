//! Morphology-dictionary provisioning: verify a hash-pinned compressed blob, decompress it
//! (zstd, via the pure-Rust `ruzstd` decoder), and cache the result on disk through the [`Host`]
//! boundary.
//!
//! This is the **verify → decompress → cache** half of provisioning. *Acquiring* the compressed
//! blob (a network fetch, with its SSRF guard and an HTTP client) is a separate, host-side
//! concern handled in a later step; here the blob is already present at a local path (a previous
//! download, or an embedder-provided file) and is read through [`Host::read_bytes`].
//!
//! The pinned hash is BLAKE3 over the **compressed** blob and is checked *before* decompression,
//! so a tampered or wrong file is rejected without processing its contents. The **verified
//! compressed blob** is then cached **hash-addressed** (filename = hex of the pinned hash): the
//! cache stores exactly the bytes the pin verifies, so every load — hit or miss — re-checks
//! `blake3(file) == pinned_hash` and decompresses on use. A dictionary upgrade changes the pinned
//! hash, so it is a different cache file and never serves the old one (the cache-invalidation
//! property the dictionary-version tests rely on); an old pre-M2m cache that stored *decompressed*
//! bytes simply fails the pin re-check and is transparently re-provisioned once.

/// The in-memory dictionary container codec: split a decompressed dictionary blob into its
/// component byte ranges (backend-agnostic, `wasm32`-clean, panic-free on untrusted bytes).
pub mod container;

use std::io::Read;
use std::path::Path;

use ruzstd::decoding::errors::FrameDecoderError;
use ruzstd::decoding::{DEFAULT_MAX_WINDOW_SIZE, StreamingDecoder};

use crate::io::{Host, IoError, MAX_DICT};
use crate::net::{UrlPolicyError, validate_dictionary_url};

/// A built-in default dictionary descriptor: the language it serves, its download URL, and the
/// BLAKE3 pin over the compressed `.dict.zst` container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultDict {
    /// The language code this dictionary serves (e.g. `"ja"`).
    pub lang: &'static str,
    /// The https URL the compressed dictionary container is fetched from.
    pub url: &'static str,
    /// The 64-character lowercase-hex BLAKE3 pin over the compressed container.
    pub pin_hex: &'static str,
}

impl DefaultDict {
    /// Decode [`pin_hex`](Self::pin_hex) into the 32-byte BLAKE3 pin, or `None` if it is not a
    /// valid 64-character hex string. Panic-free on malformed constants.
    #[must_use]
    pub fn pin(&self) -> Option<[u8; 32]> {
        blake3::Hash::from_hex(self.pin_hex)
            .ok()
            .map(|hash| *hash.as_bytes())
    }
}

/// The built-in default Japanese morphology dictionary (IPADIC `.dict.zst` hosted as a GitHub
/// release asset). The pin matches the artifact used by the benchmark configuration.
pub const DEFAULT_JA_DICT: DefaultDict = DefaultDict {
    lang: "ja",
    url: "https://github.com/simorgh3196/tsuzulint/releases/download/dict-ja-ipadic-v1/ipadic.dict.zst",
    pin_hex: "2b4e301558923497d4063dc46a04240284f002960b4a4d800545aa5ed2912494",
};

/// The built-in default dictionary for `lang`, if one ships in this build.
///
/// Matches the primary BCP-47 subtag case-insensitively (`"ja"`, `"JA"`, `"ja-JP"`, `"ja_JP"`),
/// so an editor- or config-style language tag resolves to the same descriptor.
#[must_use]
pub fn default_dictionary(lang: &str) -> Option<&'static DefaultDict> {
    let primary = lang.split(['-', '_']).next().unwrap_or(lang);
    if primary.eq_ignore_ascii_case(DEFAULT_JA_DICT.lang) {
        Some(&DEFAULT_JA_DICT)
    } else {
        None
    }
}

/// A failure while provisioning a dictionary.
#[derive(Debug)]
pub enum DictError {
    /// The fetch URL failed the SSRF safety guard (see [`crate::net`]).
    InvalidUrl(UrlPolicyError),
    /// The compressed blob's BLAKE3 hash did not equal the pinned value (wrong or tampered file).
    HashMismatch,
    /// The blob is not valid zstd / could not be decompressed.
    Decompress(String),
    /// The decompressed dictionary exceeded the `limit` bytes.
    TooLarge {
        /// The cap that was exceeded.
        limit: usize,
    },
    /// An underlying boundary-I/O failure (reading the blob, creating the cache dir, writing it).
    Io(IoError),
}

impl core::fmt::Display for DictError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DictError::InvalidUrl(error) => write!(f, "{error}"),
            DictError::HashMismatch => {
                write!(f, "dictionary hash does not match the pinned value")
            }
            DictError::Decompress(reason) => {
                write!(f, "dictionary decompression failed: {reason}")
            }
            DictError::TooLarge { limit } => {
                write!(f, "decompressed dictionary exceeds the {limit}-byte limit")
            }
            DictError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for DictError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DictError::Io(error) => Some(error),
            DictError::InvalidUrl(error) => Some(error),
            _ => None,
        }
    }
}

impl From<IoError> for DictError {
    fn from(error: IoError) -> Self {
        DictError::Io(error)
    }
}

impl From<UrlPolicyError> for DictError {
    fn from(error: UrlPolicyError) -> Self {
        DictError::InvalidUrl(error)
    }
}

/// The hash-addressed cache filename for a dictionary pinned to `hash`: lowercase hex + `.dict`.
fn cache_file_name(hash: &[u8; 32]) -> String {
    format!("{}.dict", blake3::Hash::from(*hash).to_hex())
}

/// Provision the dictionary pinned to `pinned_hash`, returning its decompressed bytes.
///
/// Returns the dictionary **in memory** (owned bytes), the one representation every host can use —
/// a browser/wasm embedder has no filesystem path to memory-map. A caller that needs the
/// dictionary repeatedly should hold onto the returned bytes: even a cache hit re-reads, re-hashes,
/// and re-decompresses the blob, so this is a provision-once-then-reuse API, not a per-use lookup.
/// (That per-load decompress is a one-time setup cost under that contract; a native backend that
/// would rather mmap the cached file can grow a path-returning variant later, when such a consumer
/// actually lands — there is none yet.)
///
/// **Cache hit:** [`try_cache_hit`] reads the cached **compressed** blob, re-checks
/// `blake3(file) == pinned_hash`, and decompresses it on use. Because the cache is content-addressed
/// by the pin, a verified hit returns offline without touching `compressed_source`. A hit whose
/// bytes no longer match the pin (bit-rot, truncation, a stale pre-M2m decompressed entry) can only
/// be benign corruption — the pin cannot be forged — so it is treated as a miss and **self-healed**
/// by re-provisioning over it. A genuine read fault ([`IoError::TooLarge`]/[`IoError::Other`]) is
/// **surfaced**, never silently re-provisioned, so a flaky disk is not masked.
///
/// **Cache miss:** read the compressed blob from `compressed_source` through the [`Host`], verify
/// `blake3(blob) == pinned_hash` **before** decompressing (never process an unverified blob),
/// zstd-decompress it (bounded by [`MAX_DICT`]) to produce the return value, cache the **verified
/// compressed blob** (creating `cache_dir` and writing atomically), and return the decompressed
/// bytes. A cache-write failure is **surfaced**, not swallowed: provisioning is a setup step, so a
/// non-writable cache directory is an environment problem the operator should fix rather than have
/// masked by silently re-decompressing on every run.
pub fn provision_dictionary(
    host: &dyn Host,
    cache_dir: &Path,
    compressed_source: &Path,
    pinned_hash: &[u8; 32],
) -> Result<Vec<u8>, DictError> {
    let cache_path = cache_dir.join(cache_file_name(pinned_hash));
    if let Some(hit) = try_cache_hit(host, &cache_path, pinned_hash)? {
        return Ok(hit);
    }

    let compressed = host.read_bytes(compressed_source, MAX_DICT)?;
    verify_decompress_and_cache(host, cache_dir, &cache_path, &compressed, pinned_hash)
}

/// Provision the dictionary pinned to `pinned_hash`, **fetching** the compressed blob from `url`
/// when it is not already cached.
///
/// Identical to [`provision_dictionary`] except the cache-miss source is the network rather than a
/// local path: `url` is first run through [`validate_dictionary_url`] (the SSRF guard) and only a
/// URL that passes is handed to [`Host::fetch`]. Everything else is shared — the cache hit (read +
/// pin re-check + decompress, self-healing a corrupt entry via a re-fetch) and the miss tail
/// (verify `blake3 == pin` **before** decompressing, zstd-decompress bounded by [`MAX_DICT`], cache
/// the verified compressed blob, return it in memory). A *verified* cache hit never touches the
/// network at all (so a pinned, already provisioned dictionary works offline).
pub fn provision_dictionary_from_url(
    host: &dyn Host,
    cache_dir: &Path,
    url: &str,
    pinned_hash: &[u8; 32],
) -> Result<Vec<u8>, DictError> {
    // Guard the URL *before* any cache or network access, so a forbidden URL is rejected even
    // when the pinned dictionary is already cached.
    let validated = validate_dictionary_url(url)?;
    let cache_path = cache_dir.join(cache_file_name(pinned_hash));
    if let Some(hit) = try_cache_hit(host, &cache_path, pinned_hash)? {
        return Ok(hit);
    }

    // Fetch through the single egress boundary.
    let compressed = host.fetch(validated.as_str(), MAX_DICT)?;
    verify_decompress_and_cache(host, cache_dir, &cache_path, &compressed, pinned_hash)
}

/// Try to serve the dictionary from the hash-addressed cache at `cache_path`.
///
/// Returns `Ok(Some(bytes))` for a verified hit (the cached compressed blob re-checked against
/// `pinned_hash` and decompressed), or `Ok(None)` to fall through to a re-provisioning **miss**.
/// Two cases become a miss rather than an error:
/// - **vanished** — [`Host::read_bytes`] returns [`IoError::NotFound`]: either a cold cache or a
///   file removed between an `exists()` check and the read. Reading directly (no pre-check) and
///   mapping `NotFound` to a miss closes that TOCTOU window — a benign miss never becomes fatal.
/// - **corrupt** — the bytes no longer hash to `pinned_hash`: in a content-addressed cache only
///   benign corruption (bit-rot/truncation/a stale pre-M2m decompressed entry) can do this, since
///   the pin cannot be forged; self-heal by re-provisioning over it.
///
/// Any *other* read fault ([`IoError::TooLarge`]/[`IoError::Other`] — e.g. EIO, or a present but
/// unreadable file) is **surfaced** as [`DictError::Io`], never silently downgraded to a miss, so a
/// failing disk is loud rather than masked. `NotFound` is matched specifically for exactly this
/// reason. A post-verify decompression failure is a logical impossibility (the blob hashed to the
/// pin, and the pinned blob decompressed cleanly when first cached) but is surfaced if it occurs.
fn try_cache_hit(
    host: &dyn Host,
    cache_path: &Path,
    pinned_hash: &[u8; 32],
) -> Result<Option<Vec<u8>>, DictError> {
    let compressed = match host.read_bytes(cache_path, MAX_DICT) {
        Ok(bytes) => bytes,
        Err(IoError::NotFound) => return Ok(None), // vanished/cold → miss
        Err(other) => return Err(DictError::Io(other)), // genuine fault → surface
    };
    match decompress_dictionary(&compressed, pinned_hash) {
        Ok(decompressed) => Ok(Some(decompressed)),
        // Benign corruption (the bytes no longer hash to the pin) → self-heal as a miss.
        Err(DictError::HashMismatch) => Ok(None),
        // A genuine post-verify decompression fault is surfaced (a logical impossibility for a blob
        // that hashed to the pin, but never silently downgraded to a miss).
        Err(other) => Err(other),
    }
}

/// Verify `compressed` against `pinned_hash`, decompress it (bounded by [`MAX_DICT`]), cache the
/// **verified compressed blob** at `cache_path` (creating `cache_dir`), and return the decompressed
/// bytes.
///
/// The shared **verify → decompress → cache** tail of both provisioning entry points; they differ
/// only in how `compressed` was acquired (a local read vs a network fetch). The cached bytes are the
/// *compressed* blob — the exact bytes the pin hashes — so [`try_cache_hit`] can re-verify a hit
/// against `pinned_hash`. Decompression happens before the cache write, so a verified-but-corrupt
/// (non-zstd) blob errors out without leaving a cache entry behind.
fn verify_decompress_and_cache(
    host: &dyn Host,
    cache_dir: &Path,
    cache_path: &Path,
    compressed: &[u8],
    pinned_hash: &[u8; 32],
) -> Result<Vec<u8>, DictError> {
    // Verify-before-decompress, then cache the verified compressed blob (so a hit re-verifies).
    let decompressed = decompress_dictionary(compressed, pinned_hash)?;

    host.create_dir_all(cache_dir)?;
    // Cache the verified COMPRESSED blob, not the decompressed bytes, so the pin re-verifies a hit.
    host.write_atomic(cache_path, compressed)?;
    Ok(decompressed)
}

/// Verify a hash-pinned **compressed** dictionary blob and decompress it in memory — the
/// `Host`-free core of provisioning, for callers that already hold the compressed bytes and manage
/// their own caching (a browser/wasm embedder hands the bytes in from JS and caches on the JS side,
/// e.g. IndexedDB). `blake3(compressed) == pinned_hash` is checked **before** decompressing (zstd,
/// bounded by [`MAX_DICT`]), so an unverified blob is never processed.
///
/// # Errors
///
/// [`DictError::HashMismatch`] if the blob does not match the pin; [`DictError::Decompress`] or
/// [`DictError::TooLarge`] if the verified blob is not valid zstd or its output exceeds [`MAX_DICT`].
pub fn decompress_dictionary(
    compressed: &[u8],
    pinned_hash: &[u8; 32],
) -> Result<Vec<u8>, DictError> {
    if blake3::hash(compressed).as_bytes() != pinned_hash {
        return Err(DictError::HashMismatch);
    }
    zstd_decompress(compressed, MAX_DICT)
}

/// Maximum expected output-to-compressed ratio used when sizing the output pre-allocation from
/// an explicit declared content size. A legitimate frame may expand more than this; the `Vec`
/// then grows normally. The bound stops a tiny blob with a forged content-size header from forcing
/// a huge upfront allocation.
const PREALLOC_AMPLIFICATION: usize = 16;

/// Minimum pre-allocation floor applied when clamping an explicit declared content size, so small
/// compressed inputs with a declared size get a useful initial capacity without trusting a forged
/// header's full claim.
const MIN_PREALLOC: usize = 64 * 1024;

/// Multiplier used to size the initial capacity when a frame omits its content size, keeping small
/// unknown-size frames from reserving a fixed 64 KiB floor.
const UNKNOWN_SIZE_PREALLOC_FACTOR: usize = 4;

/// The inclusive magic-number range for zstd skippable frames (RFC 8878 §3.1.2).
const SKIPPABLE_MAGIC_START: u32 = 0x184D_2A50;
const SKIPPABLE_MAGIC_END: u32 = 0x184D_2A5F;

/// Compute a safe initial capacity for the decompressed output buffer.
///
/// `declared_size` is the frame header's optional content size (absent when the frame does not
/// carry one). For an explicit declared size, the initial reservation is capped both by `limit`
/// and by a conservative multiple of the compressed input length (with a `MIN_PREALLOC` floor on
/// the cap), so a forged header claiming a huge content size cannot make the decompressor allocate
/// that much memory from a small blob. When the content size is absent, capacity scales from the
/// compressed length only, avoiding a 64 KiB over-allocation for small unknown-size frames.
fn initial_output_capacity(
    compressed_len: usize,
    declared_size: Option<u64>,
    limit: usize,
) -> usize {
    match declared_size {
        Some(declared) => {
            let conservative = compressed_len
                .saturating_mul(PREALLOC_AMPLIFICATION)
                .max(MIN_PREALLOC);
            usize::try_from(declared)
                .unwrap_or(usize::MAX)
                .min(limit)
                .min(conservative)
        }
        None => compressed_len
            .saturating_mul(UNKNOWN_SIZE_PREALLOC_FACTOR)
            .min(limit),
    }
}

/// Read a little-endian `u32` from exactly four bytes, or `None` if the slice is shorter.
fn little_endian_u32(bytes: &[u8]) -> Option<u32> {
    let bytes: [u8; 4] = bytes.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

/// Decompress a zstd stream (one or more RFC 8878 frames, including skippable frames),
/// rejecting cumulative output larger than `limit` bytes.
fn zstd_decompress(compressed: &[u8], limit: usize) -> Result<Vec<u8>, DictError> {
    if compressed.is_empty() {
        return Err(DictError::Decompress("empty zstd input".to_string()));
    }

    // `StreamingDecoder::new` enforces ruzstd's 100 MiB default window cap inside the constructor,
    // which rejects legitimate dictionaries up to `MAX_DICT` (512 MiB). Raise the cap to `limit`
    // while keeping the default floor for small limits so ordinary frames whose window exceeds a
    // tiny output limit still decode and enforce the limit on actual output.
    let max_window_size = (limit as u64).max(DEFAULT_MAX_WINDOW_SIZE);
    let mut remaining = compressed;
    let mut out = Vec::new();

    while !remaining.is_empty() {
        // Handle skippable frames directly so the cursor advances past them and a truncated
        // skippable frame is rejected instead of silently ignored.
        if let Some(magic) = remaining.get(..4).and_then(little_endian_u32)
            && (SKIPPABLE_MAGIC_START..=SKIPPABLE_MAGIC_END).contains(&magic)
        {
            let length_bytes = remaining.get(4..8).ok_or_else(|| {
                DictError::Decompress("truncated skippable frame header".to_string())
            })?;
            let length = little_endian_u32(length_bytes).ok_or_else(|| {
                DictError::Decompress("truncated skippable frame header".to_string())
            })?;
            let length = usize::try_from(length).map_err(|_| {
                DictError::Decompress("skippable frame length overflow".to_string())
            })?;
            let frame_len = 8usize.checked_add(length).ok_or_else(|| {
                DictError::Decompress("skippable frame length overflow".to_string())
            })?;
            remaining = remaining
                .get(frame_len..)
                .ok_or_else(|| DictError::Decompress("truncated skippable frame".to_string()))?;
            continue;
        }

        let decoder = StreamingDecoder::new_with_max_window_size(remaining, max_window_size)
            .map_err(|error| match error {
                FrameDecoderError::WindowSizeTooBig { requested, .. }
                    if requested > limit as u64 =>
                {
                    DictError::TooLarge { limit }
                }
                other => DictError::Decompress(other.to_string()),
            })?;
        // `content_size()` is 0 when the frame omits the optional Frame_Content_Size field; treat
        // that as unknown rather than a zero-byte payload so we do not mis-size the pre-allocation.
        let declared_size = match decoder.decoder.content_size() {
            0 => None,
            size => Some(size),
        };
        let remaining_budget = limit.saturating_sub(out.len());
        // A declared size over the remaining budget is rejected before allocating for or decoding
        // this frame (a security win: a huge forged header never reaches the block decoder).
        if let Some(declared) = declared_size
            && declared > remaining_budget as u64
        {
            return Err(DictError::TooLarge { limit });
        }
        let extra_capacity =
            initial_output_capacity(remaining.len(), declared_size, remaining_budget);
        out.try_reserve_exact(extra_capacity)
            .map_err(|error| DictError::Decompress(error.to_string()))?;

        // Cap this frame's reads one past the remaining budget so "exactly at the limit" is
        // distinguishable from "over it"; `saturating_add` keeps `usize::MAX` from overflowing.
        let frame_cap = (remaining_budget as u64).saturating_add(1);
        let mut reader = decoder.take(frame_cap);
        reader
            .read_to_end(&mut out)
            .map_err(|error| DictError::Decompress(error.to_string()))?;
        let decoder = reader.into_inner();
        remaining = decoder.into_inner();
        if out.len() > limit {
            return Err(DictError::TooLarge { limit });
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::NativeHost;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A known payload, zstd-compressed offline (`zstd -q -c`); decompresses to [`PAYLOAD`].
    const FIXTURE: &[u8] = &[
        0x28, 0xb5, 0x2f, 0xfd, 0x04, 0x58, 0x21, 0x02, 0x00, 0x74, 0x73, 0x75, 0x7a, 0x75, 0x6c,
        0x69, 0x6e, 0x74, 0x20, 0x6d, 0x6f, 0x72, 0x70, 0x68, 0x6f, 0x6c, 0x6f, 0x67, 0x79, 0x20,
        0x64, 0x69, 0x63, 0x74, 0x69, 0x6f, 0x6e, 0x61, 0x72, 0x79, 0x20, 0x66, 0x69, 0x78, 0x74,
        0x75, 0x72, 0x65, 0x20, 0xe2, 0x80, 0x94, 0x20, 0xe5, 0xbd, 0xa2, 0xe6, 0x85, 0x8b, 0xe7,
        0xb4, 0xa0, 0xe8, 0xbe, 0x9e, 0xe6, 0x9b, 0xb8, 0xe3, 0x83, 0x86, 0xe3, 0x82, 0xb9, 0xe3,
        0x83, 0x88, 0x85, 0x9e, 0x8c, 0x61,
    ];
    const PAYLOAD: &str = "tsuzulint morphology dictionary fixture — 形態素辞書テスト";

    /// A *second*, distinct payload zstd-compressed offline (`zstd -q -c`); decompresses to
    /// [`OTHER_PAYLOAD`]. Used to poison the cache with a blob that is **valid zstd** yet whose hash
    /// differs from the pin — so the `blake3 == pin` re-check (not the decompressor) is what must
    /// reject it.
    const OTHER_FIXTURE: &[u8] = &[
        0x28, 0xb5, 0x2f, 0xfd, 0x24, 0x37, 0xb9, 0x01, 0x00, 0x64, 0x69, 0x66, 0x66, 0x65, 0x72,
        0x65, 0x6e, 0x74, 0x20, 0x76, 0x61, 0x6c, 0x69, 0x64, 0x20, 0x70, 0x61, 0x79, 0x6c, 0x6f,
        0x61, 0x64, 0x20, 0xe2, 0x80, 0x94, 0x20, 0xe5, 0x88, 0xa5, 0xe3, 0x81, 0xae, 0xe6, 0x9c,
        0x89, 0xe5, 0x8a, 0xb9, 0xe3, 0x83, 0x9a, 0xe3, 0x82, 0xa4, 0xe3, 0x83, 0xad, 0xe3, 0x83,
        0xbc, 0xe3, 0x83, 0x89, 0xcb, 0xeb, 0x70, 0x82,
    ];
    const OTHER_PAYLOAD: &str = "different valid payload — 別の有効ペイロード";

    /// Unit repeated to build the 552 KiB multi-block payload (well over zstd's 128 KiB block cap).
    const MULTI_BLOCK_UNIT: &str = "tsuzulint morphology dictionary fixture — 形態素辞書テスト\n";
    const MULTI_BLOCK_REPEATS: usize = 8192;

    /// A larger, multi-block payload zstd-compressed offline (`zstd -q -c`); decompresses to
    /// [`multi_block_payload`]. Its header carries an explicit 4-byte `Frame_Content_Size`
    /// (565 248 bytes) and a content checksum, unlike [`FIXTURE`] whose header omits the size.
    const MULTI_BLOCK_FIXTURE: &[u8] = &[
        0x28, 0xb5, 0x2f, 0xfd, 0xa4, 0x00, 0xa0, 0x08, 0x00, 0x7c, 0x02, 0x00, 0x54, 0x04, 0x74,
        0x73, 0x75, 0x7a, 0x75, 0x6c, 0x69, 0x6e, 0x74, 0x20, 0x6d, 0x6f, 0x72, 0x70, 0x68, 0x6f,
        0x6c, 0x6f, 0x67, 0x79, 0x20, 0x64, 0x69, 0x63, 0x74, 0x69, 0x6f, 0x6e, 0x61, 0x72, 0x79,
        0x20, 0x66, 0x69, 0x78, 0x74, 0x75, 0x72, 0x65, 0x20, 0xe2, 0x80, 0x94, 0x20, 0xe5, 0xbd,
        0xa2, 0xe6, 0x85, 0x8b, 0xe7, 0xb4, 0xa0, 0xe8, 0xbe, 0x9e, 0xe6, 0x9b, 0xb8, 0xe3, 0x83,
        0x86, 0xe3, 0x82, 0xb9, 0xe3, 0x83, 0x88, 0x0a, 0x01, 0x00, 0x05, 0xee, 0x3f, 0x92, 0x87,
        0x28, 0x4c, 0x00, 0x00, 0x08, 0x80, 0x01, 0x00, 0xfc, 0xff, 0x39, 0x10, 0x02, 0x4c, 0x00,
        0x00, 0x08, 0x70, 0x01, 0x00, 0xfc, 0xff, 0x39, 0x10, 0x02, 0x4c, 0x00, 0x00, 0x08, 0xbe,
        0x01, 0x00, 0xfc, 0xff, 0x39, 0x10, 0x02, 0x4d, 0x00, 0x00, 0x08, 0x6f, 0x01, 0x00, 0xfc,
        0x1f, 0x1d, 0x08, 0x01, 0xf2, 0xa6, 0x73, 0x33,
    ];

    fn multi_block_payload() -> Vec<u8> {
        MULTI_BLOCK_UNIT.repeat(MULTI_BLOCK_REPEATS).into_bytes()
    }

    /// A bare zstd frame header (single segment, 4-byte Frame_Content_Size) declaring
    /// 100 000 000 bytes with no block payload at all. Used to prove the declared size is
    /// checked/capped before decoding or allocating.
    const FORGED_CONTENT_SIZE_HEADER: &[u8] =
        &[0x28, 0xb5, 0x2f, 0xfd, 0xa0, 0x00, 0xe1, 0xf5, 0x05];
    const FORGED_CONTENT_SIZE: u64 = 100_000_000;

    /// A unique, freshly-created temp directory (cleaned up by the caller).
    fn temp_dir() -> PathBuf {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        static N: AtomicU64 = AtomicU64::new(0);

        let r1 = RandomState::new().build_hasher().finish();
        let r2 = RandomState::new().build_hasher().finish();

        let dir = std::env::temp_dir().join(format!(
            "tzlint-dict-test-{}-{}-{:016x}-{:016x}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed),
            r1,
            r2
        ));
        NativeHost.create_dir_all(&dir).unwrap();
        dir
    }

    fn pin_of(blob: &[u8]) -> [u8; 32] {
        *blake3::hash(blob).as_bytes()
    }

    #[test]
    fn default_ja_dictionary_has_a_valid_pin_and_ssrf_safe_url() {
        assert!(DEFAULT_JA_DICT.pin().is_some());
        assert!(validate_dictionary_url(DEFAULT_JA_DICT.url).is_ok());
    }

    #[test]
    fn default_dictionary_matches_ja_tags_and_rejects_others() {
        for tag in ["ja", "JA", "ja-JP", "ja_JP"] {
            assert_eq!(default_dictionary(tag), Some(&DEFAULT_JA_DICT), "{tag}");
        }
        for tag in ["", "en", "ko", "zh", "japanese"] {
            assert_eq!(default_dictionary(tag), None, "{tag}");
        }
    }

    /// A [`Host`] whose filesystem operations are the real [`NativeHost`] (so caching is exercised
    /// against a temp dir) but whose [`fetch`](Host::fetch) returns a canned response — modeling the
    /// CLI's network host without any actual networking. Counts fetches so a test can assert a cache
    /// hit (or a rejected URL) never reached the network.
    struct FetchHost {
        fs: NativeHost,
        response: Vec<u8>,
        fail: bool,
        fetches: std::cell::Cell<u32>,
    }

    impl FetchHost {
        fn serving(response: &[u8]) -> Self {
            FetchHost {
                fs: NativeHost,
                response: response.to_vec(),
                fail: false,
                fetches: std::cell::Cell::new(0),
            }
        }
        fn failing() -> Self {
            FetchHost {
                fs: NativeHost,
                response: Vec::new(),
                fail: true,
                fetches: std::cell::Cell::new(0),
            }
        }
    }

    impl Host for FetchHost {
        fn read_to_string(&self, path: &Path, limit: usize) -> Result<String, IoError> {
            self.fs.read_to_string(path, limit)
        }
        fn write_atomic(&self, path: &Path, contents: &[u8]) -> Result<(), IoError> {
            self.fs.write_atomic(path, contents)
        }
        fn exists(&self, path: &Path) -> bool {
            self.fs.exists(path)
        }
        fn read_bytes(&self, path: &Path, limit: usize) -> Result<Vec<u8>, IoError> {
            self.fs.read_bytes(path, limit)
        }
        fn create_dir_all(&self, dir: &Path) -> Result<(), IoError> {
            self.fs.create_dir_all(dir)
        }
        fn fetch(&self, _url: &str, limit: usize) -> Result<Vec<u8>, IoError> {
            self.fetches.set(self.fetches.get() + 1);
            if self.fail {
                return Err(IoError::Other("network down".to_string()));
            }
            if self.response.len() > limit {
                return Err(IoError::TooLarge { limit });
            }
            Ok(self.response.clone())
        }
    }

    const SOURCE_URL: &str = "https://dict.example.com/ja/ipadic.dict.zst";

    #[test]
    fn provision_decompresses_caches_and_then_serves_from_the_cache() {
        let dir = temp_dir();
        let host = NativeHost;
        let source = dir.join("ipadic.zst");
        host.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);

        // Cache miss: verifies, decompresses, and caches.
        let first = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        assert_eq!(first, PAYLOAD.as_bytes());
        assert!(host.exists(&cache_dir.join(cache_file_name(&pinned))));

        // Remove the source so a re-read would fail; the second call must hit the cache instead.
        std::fs::remove_file(&source).unwrap();
        let second = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        assert_eq!(second, PAYLOAD.as_bytes());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provision_rejects_a_blob_whose_hash_is_not_pinned() {
        let dir = temp_dir();
        let host = NativeHost;
        let source = dir.join("tampered.zst");
        host.write_atomic(&source, FIXTURE).unwrap();
        // A pin that does not match the blob → rejected before any decompression, no cache write.
        let wrong = [0u8; 32];
        let err = provision_dictionary(&host, &dir.join("cache"), &source, &wrong).unwrap_err();
        assert!(matches!(err, DictError::HashMismatch));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provision_errors_on_a_verified_but_non_zstd_blob() {
        let dir = temp_dir();
        let host = NativeHost;
        let garbage: &[u8] = b"this is not a zstd frame";
        let source = dir.join("garbage.zst");
        host.write_atomic(&source, garbage).unwrap();
        // The hash matches (so verification passes) but the bytes are not zstd → Decompress error.
        let pinned = pin_of(garbage);
        let err = provision_dictionary(&host, &dir.join("cache"), &source, &pinned).unwrap_err();
        assert!(matches!(err, DictError::Decompress(_)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provision_surfaces_a_missing_source_as_an_io_error() {
        let dir = temp_dir();
        let host = NativeHost;
        let missing = dir.join("does-not-exist.zst");
        let err = provision_dictionary(&host, &dir.join("cache"), &missing, &pin_of(FIXTURE))
            .unwrap_err();
        assert!(matches!(err, DictError::Io(IoError::NotFound)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn zstd_decompress_rejects_output_larger_than_the_limit() {
        // The fixture decompresses to exactly 68 bytes; a 10-byte cap must reject it as TooLarge.
        let err = zstd_decompress(FIXTURE, 10).unwrap_err();
        assert!(matches!(err, DictError::TooLarge { limit: 10 }));
        // Pin the off-by-one boundary (mirrors io.rs's read-cap tests): exactly-at-limit is
        // accepted, one under is rejected — guards the `> limit` / `take(limit+1)` arithmetic.
        assert_eq!(zstd_decompress(FIXTURE, 68).unwrap(), PAYLOAD.as_bytes());
        assert!(matches!(
            zstd_decompress(FIXTURE, 67).unwrap_err(),
            DictError::TooLarge { limit: 67 }
        ));
        // At a generous cap it decompresses fully.
        assert_eq!(
            zstd_decompress(FIXTURE, MAX_DICT).unwrap(),
            PAYLOAD.as_bytes()
        );
    }

    #[test]
    fn zstd_decompress_rejects_an_over_limit_declared_content_size_before_decoding() {
        // The header declares 100 000 000 bytes and carries no blocks: reading the declared
        // size before decoding must return TooLarge, not a truncated-stream Decompress error.
        let err = zstd_decompress(FORGED_CONTENT_SIZE_HEADER, 1024).unwrap_err();
        assert!(matches!(err, DictError::TooLarge { limit: 1024 }));
        // A real multi-block frame whose declared size exceeds the limit is rejected as well.
        let err = zstd_decompress(MULTI_BLOCK_FIXTURE, 1024).unwrap_err();
        assert!(matches!(err, DictError::TooLarge { limit: 1024 }));
    }

    #[test]
    fn zstd_decompress_caps_preallocation_for_a_forged_content_size() {
        // The tiny blob cannot make the decoder reserve 100 MB up front: the initial capacity
        // is bounded by the compressed length (9 * 16 < 64 KiB floor).
        assert_eq!(
            initial_output_capacity(
                FORGED_CONTENT_SIZE_HEADER.len(),
                Some(FORGED_CONTENT_SIZE),
                MAX_DICT
            ),
            MIN_PREALLOC
        );
        // A frame whose declared size is a reasonable multiple of the compressed input is
        // pre-allocated to the exact declared size in one allocation (the real IPADIC shape).
        assert_eq!(
            initial_output_capacity(12 * 1024 * 1024, Some(58 * 1024 * 1024), MAX_DICT),
            58 * 1024 * 1024
        );
        // Decoding the forged truncated frame fails cleanly instead of panicking or OOMing.
        let err = zstd_decompress(FORGED_CONTENT_SIZE_HEADER, MAX_DICT).unwrap_err();
        assert!(matches!(err, DictError::Decompress(_)));
    }

    #[test]
    fn zstd_decompress_round_trips_a_multi_block_frame() {
        let expected = multi_block_payload();
        assert_eq!(expected.len(), 565_248);
        assert!(
            expected.len() > 4 * 128 * 1024,
            "must span multiple zstd blocks"
        );
        assert_eq!(
            zstd_decompress(MULTI_BLOCK_FIXTURE, MAX_DICT).unwrap(),
            expected
        );
    }

    #[test]
    fn zstd_decompress_checks_the_exact_limit_boundary_for_declared_size_frames() {
        let expected = multi_block_payload();
        let exact = expected.len();
        assert_eq!(
            zstd_decompress(MULTI_BLOCK_FIXTURE, exact).unwrap(),
            expected
        );
        assert!(matches!(
            zstd_decompress(MULTI_BLOCK_FIXTURE, exact - 1).unwrap_err(),
            DictError::TooLarge { limit } if limit == exact - 1
        ));
    }

    #[test]
    fn zstd_decompress_rejects_single_segment_content_size_over_max_dict_as_too_large() {
        // Single-segment frame declaring 600_000_000 bytes (> MAX_DICT = 512 MiB). The decoder's
        // window size equals that declared content size, so it trips ruzstd's window check before
        // any block decode. That must surface as TooLarge(MAX_DICT), never Decompress.
        const OVERSIZE_SINGLE_SEGMENT_HEADER: &[u8] =
            &[0x28, 0xb5, 0x2f, 0xfd, 0xa0, 0x00, 0x46, 0xc3, 0x23];
        let err = zstd_decompress(OVERSIZE_SINGLE_SEGMENT_HEADER, MAX_DICT).unwrap_err();
        assert!(
            matches!(err, DictError::TooLarge { limit } if limit == MAX_DICT),
            "expected TooLarge(MAX_DICT), got {err:?}"
        );
    }

    #[test]
    fn zstd_decompress_decodes_concatenated_frames_and_enforces_cumulative_limit() {
        // RFC 8878 permits concatenated frames; both payloads must appear, never just Frame 1.
        let mut concatenated = Vec::new();
        concatenated.extend_from_slice(FIXTURE);
        concatenated.extend_from_slice(OTHER_FIXTURE);
        let mut expected = Vec::new();
        expected.extend_from_slice(PAYLOAD.as_bytes());
        expected.extend_from_slice(OTHER_PAYLOAD.as_bytes());

        assert_eq!(
            zstd_decompress(&concatenated, MAX_DICT).unwrap(),
            expected,
            "multi-frame stream must decode every frame, not truncate after the first"
        );
        // Exactly at the cumulative limit is accepted ...
        assert_eq!(
            zstd_decompress(&concatenated, expected.len()).unwrap(),
            expected
        );
        // ... and one byte under is rejected as TooLarge across the cumulative output.
        let tight = expected.len() - 1;
        let err = zstd_decompress(&concatenated, tight).unwrap_err();
        assert!(
            matches!(err, DictError::TooLarge { limit } if limit == tight),
            "expected TooLarge({tight}), got {err:?}"
        );
    }

    #[test]
    fn zstd_decompress_skips_skippable_frames_and_rejects_truncated_ones() {
        // Skippable frame: magic 0x184D2A50 (little-endian), payload length 4, 4 payload bytes.
        const SKIPPABLE_FRAME: &[u8] = &[
            0x50, 0x2a, 0x4d, 0x18, 0x04, 0x00, 0x00, 0x00, 0xde, 0xad, 0xbe, 0xef,
        ];
        let mut stream = Vec::new();
        stream.extend_from_slice(SKIPPABLE_FRAME);
        stream.extend_from_slice(FIXTURE);
        assert_eq!(
            zstd_decompress(&stream, MAX_DICT).unwrap(),
            PAYLOAD.as_bytes()
        );

        // Skippable frame declaring 8 payload bytes but carrying only 1 is truncated.
        const TRUNCATED_SKIPPABLE: &[u8] = &[0x50, 0x2a, 0x4d, 0x18, 0x08, 0x00, 0x00, 0x00, 0xaa];
        let err = zstd_decompress(TRUNCATED_SKIPPABLE, MAX_DICT).unwrap_err();
        assert!(matches!(err, DictError::Decompress(_)));

        // Empty input remains a Decompress error, matching the previous decoder's behavior.
        let err = zstd_decompress(&[], MAX_DICT).unwrap_err();
        assert!(matches!(err, DictError::Decompress(_)));
    }

    #[test]
    fn zstd_decompress_rejects_trailing_garbage_after_a_valid_frame() {
        let mut blob = FIXTURE.to_vec();
        blob.extend_from_slice(b"trailing garbage");
        let err = zstd_decompress(&blob, MAX_DICT).unwrap_err();
        assert!(
            matches!(err, DictError::Decompress(_)),
            "trailing garbage must not be silently truncated, got {err:?}"
        );
    }

    #[test]
    fn zstd_decompress_does_not_overallocate_small_unknown_size_frames() {
        // Unknown-size frames scale from the compressed length (x4), not a fixed 64 KiB floor.
        let capacity = initial_output_capacity(82, None, MAX_DICT);
        assert!(capacity <= 512, "got {capacity}");
        assert_eq!(capacity, 328);
        // Still bounded by the remaining output limit.
        assert_eq!(initial_output_capacity(82, None, 100), 100);
    }

    #[test]
    fn decompress_dictionary_verifies_the_pin_before_decompressing() {
        let pinned = pin_of(FIXTURE);
        // Correct pin → verified + decompressed.
        assert_eq!(
            decompress_dictionary(FIXTURE, &pinned).unwrap(),
            PAYLOAD.as_bytes()
        );
        // Wrong pin → rejected before any decompression.
        assert!(matches!(
            decompress_dictionary(FIXTURE, &[0u8; 32]).unwrap_err(),
            DictError::HashMismatch
        ));
        // Verified (its own pin) but not zstd → a decompression error, not a panic.
        let garbage: &[u8] = b"verified but not a zstd frame";
        assert!(matches!(
            decompress_dictionary(garbage, &pin_of(garbage)).unwrap_err(),
            DictError::Decompress(_)
        ));
    }

    #[test]
    fn provision_from_url_fetches_verifies_caches_then_serves_offline() {
        let dir = temp_dir();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);
        let host = FetchHost::serving(FIXTURE);

        // Cache miss: the SSRF guard passes, the blob is fetched, verified, decompressed, cached.
        let first = provision_dictionary_from_url(&host, &cache_dir, SOURCE_URL, &pinned).unwrap();
        assert_eq!(first, PAYLOAD.as_bytes());
        assert_eq!(host.fetches.get(), 1);
        assert!(host.exists(&cache_dir.join(cache_file_name(&pinned))));

        // Second call hits the cache and must NOT touch the network (works offline once pinned).
        let second = provision_dictionary_from_url(&host, &cache_dir, SOURCE_URL, &pinned).unwrap();
        assert_eq!(second, PAYLOAD.as_bytes());
        assert_eq!(host.fetches.get(), 1, "a cache hit must not fetch");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provision_from_url_rejects_an_unsafe_url_even_when_pinned_cache_exists() {
        let dir = temp_dir();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);
        let host = FetchHost::serving(FIXTURE);

        // Prime the cache with a verified hit so the cache path would otherwise return early.
        provision_dictionary_from_url(&host, &cache_dir, SOURCE_URL, &pinned).unwrap();
        assert_eq!(host.fetches.get(), 1);

        // Even with the pin cached, a forbidden URL must be rejected before the cache lookup.
        let err =
            provision_dictionary_from_url(&host, &cache_dir, "https://127.0.0.1/d.zst", &pinned)
                .unwrap_err();
        assert!(matches!(err, DictError::InvalidUrl(_)));
        assert_eq!(host.fetches.get(), 1, "cached rejection must not fetch");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provision_from_url_rejects_an_unsafe_url_before_fetching() {
        let dir = temp_dir();
        let host = FetchHost::serving(FIXTURE);
        let pinned = pin_of(FIXTURE);
        // A cleartext (non-https) URL is refused by the guard …
        let err = provision_dictionary_from_url(
            &host,
            &dir.join("cache"),
            "http://dict.example.com/d.zst",
            &pinned,
        )
        .unwrap_err();
        assert!(matches!(err, DictError::InvalidUrl(_)));
        // … as is a loopback host (an SSRF probe).
        let err = provision_dictionary_from_url(
            &host,
            &dir.join("cache"),
            "https://127.0.0.1/d.zst",
            &pinned,
        )
        .unwrap_err();
        assert!(matches!(err, DictError::InvalidUrl(_)));
        assert_eq!(host.fetches.get(), 0, "an unsafe URL must never be fetched");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provision_from_url_rejects_a_fetched_blob_whose_hash_is_not_pinned() {
        let dir = temp_dir();
        let host = FetchHost::serving(FIXTURE);
        // The fetched bytes are FIXTURE, but the pin is wrong → rejected after fetch, before
        // decompression, with nothing cached.
        let wrong = [0u8; 32];
        let err = provision_dictionary_from_url(&host, &dir.join("cache"), SOURCE_URL, &wrong)
            .unwrap_err();
        assert!(matches!(err, DictError::HashMismatch));
        assert_eq!(host.fetches.get(), 1);
        assert!(!host.exists(&dir.join("cache").join(cache_file_name(&wrong))));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provision_from_url_propagates_a_fetch_failure_as_an_io_error() {
        let dir = temp_dir();
        let host = FetchHost::failing();
        let err =
            provision_dictionary_from_url(&host, &dir.join("cache"), SOURCE_URL, &pin_of(FIXTURE))
                .unwrap_err();
        assert!(matches!(err, DictError::Io(IoError::Other(_))));
        assert_eq!(host.fetches.get(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dict_error_display_and_source() {
        use crate::net::UrlPolicyError;
        use std::error::Error;
        assert_eq!(
            DictError::HashMismatch.to_string(),
            "dictionary hash does not match the pinned value"
        );
        assert!(
            DictError::Decompress("bad frame".into())
                .to_string()
                .contains("bad frame")
        );
        assert_eq!(
            DictError::TooLarge { limit: 8 }.to_string(),
            "decompressed dictionary exceeds the 8-byte limit"
        );
        let io = DictError::Io(IoError::NotFound);
        assert_eq!(io.to_string(), "file not found");
        assert!(io.source().is_some()); // the Io variant chains its source
        assert!(DictError::HashMismatch.source().is_none());
        // The InvalidUrl variant forwards the guard's message and chains its source.
        let bad_url = DictError::InvalidUrl(UrlPolicyError::NotHttps);
        assert_eq!(bad_url.to_string(), "dictionary URL must use https");
        assert!(bad_url.source().is_some());
    }

    /// A path is a dictionary *cache* entry iff its name ends in `.dict` (see [`cache_file_name`]);
    /// the source blob is a `.zst`. The fault-injecting mock hosts below key their behavior off
    /// this so they disturb only the cache read, never the source read.
    fn is_cache_entry(path: &Path) -> bool {
        path.extension().is_some_and(|ext| ext == "dict")
    }

    /// The fault a [`CacheFaultHost`] injects when the *cache* entry is read.
    enum CacheFault {
        /// The entry is gone by read time ([`IoError::NotFound`]) — models a cold cache or a file
        /// removed between an `exists()` hint and the read (the TOCTOU race). Must become a miss.
        Vanished,
        /// A genuine read fault ([`IoError::Other`]) — must be **surfaced**, never downgraded to a
        /// miss (only `NotFound` self-heals).
        Unreadable,
        /// An over-[`MAX_DICT`] entry ([`IoError::TooLarge`]) — like `Unreadable`, a genuine fault
        /// that must be **surfaced**, never treated as a benign miss.
        Oversize,
    }

    /// A host that injects a [`CacheFault`] on the *cache* read while source reads/writes stay the
    /// real [`NativeHost`], so provisioning can still recover. Source-vs-cache is keyed off
    /// [`is_cache_entry`], so only the cache read is disturbed.
    ///
    /// `exists()` answers `true` for the cache entry: the fault models a file that is *present then
    /// gone/faulty by read time*, not a cold miss. That also makes these hosts discriminate a
    /// regression that re-introduces an `exists()` pre-check — such a mutant would take the read
    /// branch (and surface the injected fault) where the current pre-check-free code does not.
    struct CacheFaultHost {
        fs: NativeHost,
        fault: CacheFault,
    }

    impl Host for CacheFaultHost {
        fn read_to_string(&self, path: &Path, limit: usize) -> Result<String, IoError> {
            self.fs.read_to_string(path, limit)
        }
        fn write_atomic(&self, path: &Path, contents: &[u8]) -> Result<(), IoError> {
            self.fs.write_atomic(path, contents)
        }
        fn exists(&self, path: &Path) -> bool {
            is_cache_entry(path) || self.fs.exists(path)
        }
        fn read_bytes(&self, path: &Path, limit: usize) -> Result<Vec<u8>, IoError> {
            if is_cache_entry(path) {
                return Err(match self.fault {
                    CacheFault::Vanished => IoError::NotFound,
                    CacheFault::Unreadable => {
                        IoError::Other("simulated disk read error".to_string())
                    }
                    CacheFault::Oversize => IoError::TooLarge { limit },
                });
            }
            self.fs.read_bytes(path, limit)
        }
        fn create_dir_all(&self, dir: &Path) -> Result<(), IoError> {
            self.fs.create_dir_all(dir)
        }
    }

    #[test]
    fn cache_stores_the_verified_compressed_blob_not_the_decompressed_bytes() {
        let dir = temp_dir();
        let host = NativeHost;
        let source = dir.join("ipadic.zst");
        host.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);

        let out = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        assert_eq!(out, PAYLOAD.as_bytes());
        // The cache holds the COMPRESSED blob — the exact bytes `pinned_hash` verifies — so a hit
        // can re-check `blake3(file) == pin`. (A decompressed cache could not be pin-verified.)
        // Read the cache file through the host boundary (raw filesystem reads are disallowed here).
        let cached = host
            .read_bytes(&cache_dir.join(cache_file_name(&pinned)), MAX_DICT)
            .unwrap();
        assert_eq!(
            cached, FIXTURE,
            "the cache must store the compressed, pin-verifiable blob"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_corrupt_cache_hit_self_heals_by_reprovisioning() {
        let dir = temp_dir();
        let host = NativeHost;
        let source = dir.join("ipadic.zst");
        host.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);
        let cache_path = cache_dir.join(cache_file_name(&pinned));

        provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        // Corrupt the entry (bit-rot / truncation analog): bytes that do NOT hash to the pin.
        host.write_atomic(&cache_path, b"corrupted not-a-dictionary")
            .unwrap();

        // The next hit re-verifies `blake3 == pin`, finds the mismatch, and self-heals from source.
        let healed = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        assert_eq!(healed, PAYLOAD.as_bytes());
        // …and the cache is repaired back to the verifiable compressed blob.
        assert_eq!(host.read_bytes(&cache_path, MAX_DICT).unwrap(), FIXTURE);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_corrupt_cache_hit_with_no_recoverable_source_surfaces_the_error() {
        let dir = temp_dir();
        let host = NativeHost;
        let source = dir.join("ipadic.zst");
        host.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);
        let cache_path = cache_dir.join(cache_file_name(&pinned));

        provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        host.write_atomic(&cache_path, b"corrupted").unwrap();
        std::fs::remove_file(&source).unwrap();

        // Self-heal re-acquires; with the source gone the acquisition error is surfaced — the
        // corrupt bytes are NEVER served.
        let err = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap_err();
        assert!(matches!(err, DictError::Io(IoError::NotFound)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_vanished_cache_between_check_and_read_is_a_miss_not_a_fatal_error() {
        // TOCTOU: the entry passes an `exists()` hint but is gone by read time (`NotFound`).
        // Dropping the pre-check and mapping `NotFound` to a miss keeps provisioning succeeding.
        let dir = temp_dir();
        let host = CacheFaultHost {
            fs: NativeHost,
            fault: CacheFault::Vanished,
        };
        let source = dir.join("ipadic.zst");
        NativeHost.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);

        let out = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        assert_eq!(out, PAYLOAD.as_bytes());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_corrupt_cache_hit_that_is_still_valid_zstd_but_wrong_hash_self_heals() {
        // Isolates the `blake3 == pin` re-check from the zstd-decompress guard: the poison entry is
        // a DIFFERENT but perfectly decodable zstd blob, so the decompressor would happily serve it
        // — only the pin re-check can reject it. (Models bit-rot landing on a still-valid frame, or
        // a stale pre-M2m entry.) Without the re-check the wrong dictionary would be served silently.
        let dir = temp_dir();
        let host = NativeHost;
        let source = dir.join("ipadic.zst");
        host.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);
        let cache_path = cache_dir.join(cache_file_name(&pinned));

        provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        // The poison is valid zstd (it decompresses cleanly) but its hash is not the pin.
        assert_eq!(
            zstd_decompress(OTHER_FIXTURE, MAX_DICT).unwrap(),
            OTHER_PAYLOAD.as_bytes()
        );
        assert_ne!(pin_of(OTHER_FIXTURE), pinned);
        host.write_atomic(&cache_path, OTHER_FIXTURE).unwrap();

        // The pin re-check (not the decompressor) catches the mismatch and self-heals from source.
        let healed = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap();
        assert_eq!(healed, PAYLOAD.as_bytes());
        assert_eq!(host.read_bytes(&cache_path, MAX_DICT).unwrap(), FIXTURE);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_genuinely_faulty_cache_read_is_surfaced_not_silently_missed() {
        // Guard: only `NotFound` (and a content hash-mismatch) become a soft miss. A real I/O fault
        // (`Other`/`TooLarge`) must surface, so a flaky disk is never masked as a re-provision.
        let dir = temp_dir();
        let host = CacheFaultHost {
            fs: NativeHost,
            fault: CacheFault::Unreadable,
        };
        let source = dir.join("ipadic.zst");
        NativeHost.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);

        let err = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap_err();
        assert!(matches!(err, DictError::Io(IoError::Other(_))));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_oversize_cache_entry_is_surfaced_not_silently_re_provisioned() {
        // `TooLarge` on the cache read is a genuine fault, not a benign miss: it must surface, and
        // provisioning must NOT fall through to re-read the source (the returned error — rather than
        // an `Ok` from a healed re-provision — is itself proof there was no fall-through).
        let dir = temp_dir();
        let host = CacheFaultHost {
            fs: NativeHost,
            fault: CacheFault::Oversize,
        };
        let source = dir.join("ipadic.zst");
        NativeHost.write_atomic(&source, FIXTURE).unwrap();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);

        let err = provision_dictionary(&host, &cache_dir, &source, &pinned).unwrap_err();
        assert!(matches!(err, DictError::Io(IoError::TooLarge { .. })));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn from_url_corrupt_cache_hit_self_heals_by_refetching() {
        let dir = temp_dir();
        let cache_dir = dir.join("cache");
        let pinned = pin_of(FIXTURE);
        let cache_path = cache_dir.join(cache_file_name(&pinned));
        let host = FetchHost::serving(FIXTURE);

        provision_dictionary_from_url(&host, &cache_dir, SOURCE_URL, &pinned).unwrap();
        assert_eq!(host.fetches.get(), 1);
        // Corrupt the cache; the next hit must re-verify, miss, and re-fetch to self-heal.
        host.fs.write_atomic(&cache_path, b"corrupted").unwrap();
        let healed = provision_dictionary_from_url(&host, &cache_dir, SOURCE_URL, &pinned).unwrap();
        assert_eq!(healed, PAYLOAD.as_bytes());
        assert_eq!(
            host.fetches.get(),
            2,
            "a corrupt cache must trigger a healing re-fetch"
        );
        assert_eq!(host.read_bytes(&cache_path, MAX_DICT).unwrap(), FIXTURE);
        std::fs::remove_dir_all(&dir).ok();
    }
}
