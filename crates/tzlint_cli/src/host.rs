//! The CLI's network-capable [`Host`]: the real filesystem plus an HTTPS dictionary fetch.
//!
//! [`tzlint_core`]'s own [`NativeHost`] is deliberately network-free so the core carries no
//! networking dependency and keeps building for `wasm32`. The native `tzlint` binary, by contrast,
//! must be able to *acquire* a morphology dictionary, so it runs on [`CliHost`]: every filesystem
//! method delegates to [`NativeHost`], and [`fetch`](Host::fetch) is implemented here with `ureq`
//! (rustls TLS). Keeping the HTTP client in the binary — not the library — is what lets the core
//! stay wasm-clean.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tzlint_core::io::{DirEntry, Host, IoError, NativeHost};

/// Maximum number of redirect hops `CliHost::fetch` will follow before erroring out.
const MAX_REDIRECTS: usize = 5;
use ureq::config::Config as UreqConfig;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// Resolver wrapper that rejects any hostname resolving to a blocked internal address, closing
/// the DNS-rebinding gap left by the pure-URL guard.
#[derive(Debug, Default)]
struct SafeResolver;

impl Resolver for SafeResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &UreqConfig,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addrs = DefaultResolver::default().resolve(uri, config, timeout)?;
        for addr in addrs.iter() {
            if tzlint_core::net::is_blocked_ip(addr.ip()) {
                return Err(ureq::Error::Other(Box::new(std::io::Error::other(
                    format!("resolved address {addr} is blocked by the SSRF policy"),
                ))));
            }
        }
        Ok(addrs)
    }
}

/// A [`Host`] for the native CLI: [`NativeHost`]'s filesystem access plus a real HTTPS
/// [`fetch`](Host::fetch) over `ureq` + rustls.
#[derive(Debug, Default, Clone, Copy)]
pub struct CliHost {
    fs: NativeHost,
}

impl CliHost {
    /// Create a CLI host (stateless; the underlying [`NativeHost`] is a unit type).
    pub fn new() -> Self {
        CliHost { fs: NativeHost }
    }
}

/// Resolve the user-level shared dictionary cache directory from the environment.
///
/// Priority: explicit `TZLINT_DICT_CACHE_DIR` (when non-empty) → `XDG_CACHE_HOME/tzlint/dict` →
/// `HOME/.cache/tzlint/dict` (Unix) or `LOCALAPPDATA%/tzlint/dict` (Windows) → `None` (caller
/// falls back to `<cwd>/.tzlint/dict`).
fn default_dict_cache_dir_from_env() -> Option<PathBuf> {
    let non_empty = |value: Option<std::ffi::OsString>| {
        value
            .filter(|v| !v.as_os_str().is_empty())
            .map(PathBuf::from)
    };
    cache_dir_from_paths(
        non_empty(std::env::var_os("TZLINT_DICT_CACHE_DIR")).as_deref(),
        non_empty(std::env::var_os("XDG_CACHE_HOME")).as_deref(),
        non_empty(std::env::var_os("HOME")).as_deref(),
        non_empty(std::env::var_os("LOCALAPPDATA")).as_deref(),
    )
}

/// Pure path-priority resolver split from the environment lookup so its precedence is unit-testable
/// without mutating process-global environment variables.
#[cfg_attr(not(test), allow(dead_code))]
fn cache_dir_from_paths(
    explicit: Option<&Path>,
    xdg_cache_home: Option<&Path>,
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir.to_path_buf());
    }
    if let Some(xdg) = xdg_cache_home {
        return Some(xdg.join("tzlint").join("dict"));
    }
    #[cfg(windows)]
    if let Some(local) = local_app_data {
        return Some(local.join("tzlint").join("dict"));
    }
    #[cfg(unix)]
    if let Some(home) = home {
        return Some(home.join(".cache").join("tzlint").join("dict"));
    }
    let _ = (home, local_app_data);
    None
}

impl Host for CliHost {
    fn read_to_string(&self, path: &Path, limit: usize) -> Result<String, IoError> {
        self.fs.read_to_string(path, limit)
    }

    fn write_atomic(&self, path: &Path, contents: &[u8]) -> Result<(), IoError> {
        self.fs.write_atomic(path, contents)
    }

    fn exists(&self, path: &Path) -> bool {
        self.fs.exists(path)
    }

    fn list_dir(&self, dir: &Path) -> Result<Vec<DirEntry>, IoError> {
        self.fs.list_dir(dir)
    }

    fn read_bytes(&self, path: &Path, limit: usize) -> Result<Vec<u8>, IoError> {
        self.fs.read_bytes(path, limit)
    }

    fn create_dir_all(&self, dir: &Path) -> Result<(), IoError> {
        self.fs.create_dir_all(dir)
    }

    fn supports_default_dict_fetch(&self) -> bool {
        true
    }

    fn default_dict_cache_dir(&self) -> Option<PathBuf> {
        default_dict_cache_dir_from_env()
    }

    /// Fetch `url` over HTTPS, capping the response at `limit` bytes.
    ///
    /// `url` is expected to have already passed `tzlint_core::net::validate_dictionary_url`. The
    /// client adds defense in depth on top of that guard:
    /// - **`https_only`** — the client itself refuses any non-`https` request.
    /// - **`max_redirects(0)`** — ureq never follows redirects itself; `fetch_with_redirects`
    ///   handles each `301`/`302`/`303`/`307`/`308` manually up to [`MAX_REDIRECTS`] hops, resolving
    ///   relative `Location` values against the current URL, re-running the SSRF URL guard on every
    ///   target, and re-dialing through [`SafeResolver`] so DNS rebinding is checked on every hop.
    /// - **per-phase timeouts** — DNS resolve, TCP+TLS connect, response-header receipt, and body
    ///   receipt are each bounded, so a server that stalls at *any* phase (including one that
    ///   accepts the connection but never sends headers) cannot hang provisioning.
    ///
    /// The body is read through a streaming handle with the same one-past-`limit` cap the rest of
    /// the [`Host`] boundary uses, so an over-size response is reported as [`IoError::TooLarge`]
    /// rather than exhausting memory. A fresh agent per call is fine: provisioning is a rare,
    /// one-shot setup step, not a hot path.
    ///
    /// Resolved addresses are re-validated by [`SafeResolver`] to defend against DNS rebinding
    /// (a hostname that resolves to an internal IP). The pinned-hash check in
    /// `tzlint_core::dict` remains a backstop — a fetch of the wrong endpoint cannot match the pin.
    fn fetch(&self, url: &str, limit: usize) -> Result<Vec<u8>, IoError> {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(30)))
            .timeout_connect(Some(Duration::from_secs(30)))
            // `timeout_recv_body` only bounds the *body* phase; header receipt needs its own bound
            // (`timeout_recv_response`) or `call()` could wait forever for a connected-but-silent peer.
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(300)))
            .build();
        let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), SafeResolver);
        fetch_with_redirects(url, |target| {
            let mut response = agent
                .get(target)
                .call()
                .map_err(|e| IoError::Other(format!("dictionary fetch failed: {e}")))?;
            let status = response.status().as_u16();
            match status {
                301 | 302 | 303 | 307 | 308 => {
                    let location = response
                        .headers()
                        .get(ureq::http::header::LOCATION)
                        .ok_or_else(|| {
                            IoError::Other(format!(
                                "dictionary fetch redirect {status} is missing a Location header"
                            ))
                        })?
                        .to_str()
                        .map_err(|_| {
                            IoError::Other(
                                "dictionary fetch redirect Location is not valid ASCII".to_string(),
                            )
                        })?
                        .to_string();
                    Ok(FetchStep::Redirect(location))
                }
                200..=299 => Ok(FetchStep::Done(read_to_limit(
                    response.body_mut().as_reader(),
                    limit,
                )?)),
                _ => Err(IoError::Other(format!(
                    "dictionary fetch failed with HTTP status {status}"
                ))),
            }
        })
    }
}

/// One step of the manual redirect loop: either a completed body or a redirect `Location` value.
enum FetchStep {
    Done(Vec<u8>),
    Redirect(String),
}

/// Resolve a redirect `Location` against `current_url` and re-validate the resulting target with
/// the SSRF URL guard. Relative references are resolved via `url::Url::join`; a scheme downgrade
/// (`https` → `http`) or any target the guard blocks is rejected.
fn resolve_redirect_target(current_url: &str, location: &str) -> Result<String, IoError> {
    let base = tzlint_core::net::validate_dictionary_url(current_url)
        .map_err(|e| IoError::Other(format!("dictionary URL rejected: {e}")))?;
    let joined = base
        .join(location)
        .map_err(|e| IoError::Other(format!("invalid redirect Location `{location}`: {e}")))?;
    let validated = tzlint_core::net::validate_dictionary_url(joined.as_str())
        .map_err(|e| IoError::Other(format!("redirect target rejected: {e}")))?;
    Ok(validated.as_str().to_string())
}

/// Run `step` over `initial_url`, following at most [`MAX_REDIRECTS`] redirects. Each next target
/// is resolved and SSRF-validated before `step` is invoked for it. Split from the ureq client so
/// the hop limit and redirect-chain logic are unit-testable offline.
fn fetch_with_redirects<F>(initial_url: &str, mut step: F) -> Result<Vec<u8>, IoError>
where
    F: FnMut(&str) -> Result<FetchStep, IoError>,
{
    let mut current = tzlint_core::net::validate_dictionary_url(initial_url)
        .map_err(|e| IoError::Other(format!("dictionary URL rejected: {e}")))?
        .as_str()
        .to_string();
    for hop in 0..=MAX_REDIRECTS {
        match step(&current)? {
            FetchStep::Done(bytes) => return Ok(bytes),
            FetchStep::Redirect(location) => {
                if hop == MAX_REDIRECTS {
                    return Err(IoError::Other(format!(
                        "dictionary fetch exceeded the maximum of {MAX_REDIRECTS} redirects"
                    )));
                }
                current = resolve_redirect_target(&current, &location)?;
            }
        }
    }
    Err(IoError::Other(format!(
        "dictionary fetch exceeded the maximum of {MAX_REDIRECTS} redirects"
    )))
}

/// Read `reader` fully into a `Vec`, rejecting more than `limit` bytes.
///
/// Uses the same one-past-`limit` cap as the rest of the [`Host`] boundary (`Host::read_bytes`):
/// reading `limit + 1` lets "exactly at the limit" be distinguished from "over it", which is
/// reported as [`IoError::TooLarge`] rather than buffering an unbounded response. Factored out of
/// [`CliHost::fetch`] so the cap logic is testable with an in-memory reader (the `ureq` transport
/// itself cannot be exercised offline).
fn read_to_limit(reader: impl Read, limit: usize) -> Result<Vec<u8>, IoError> {
    let mut bytes = Vec::new();
    reader
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| IoError::Other(format!("reading dictionary response failed: {e}")))?;
    if bytes.len() > limit {
        return Err(IoError::TooLarge { limit });
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tzlint_core::io::MAX_DICT;

    #[test]
    fn delegates_filesystem_operations_to_the_native_host() {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};

        let r1 = RandomState::new().build_hasher().finish();
        let r2 = RandomState::new().build_hasher().finish();

        // `CliHost` must be a drop-in for `NativeHost` on every filesystem method (the CLI runs
        // entirely on it), so a write/read round-trip through `CliHost` behaves identically.
        let dir = std::env::temp_dir().join(format!(
            "tzlint-clihost-{}-{:016x}-{:016x}",
            std::process::id(),
            r1,
            r2
        ));
        let host = CliHost::new();
        host.create_dir_all(&dir).unwrap();
        let path = dir.join("d.bin");
        let blob: &[u8] = &[0xFF, 0x00, 0xFE, b'x'];
        host.write_atomic(&path, blob).unwrap();
        assert!(host.exists(&path));
        assert_eq!(host.read_bytes(&path, MAX_DICT).unwrap(), blob);
        assert!(
            host.list_dir(&dir)
                .unwrap()
                .iter()
                .any(|e| e.name == "d.bin")
        );
        // A UTF-8 file also round-trips through the string read (exercises that delegation too).
        let text_path = dir.join("note.md");
        host.write_atomic(&text_path, "見出し\n".as_bytes())
            .unwrap();
        assert_eq!(
            host.read_to_string(&text_path, MAX_DICT).unwrap(),
            "見出し\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_to_limit_caps_at_one_past_the_limit() {
        use std::io::Cursor;
        // Under the limit: returned verbatim.
        assert_eq!(
            read_to_limit(Cursor::new(b"abc".to_vec()), 10).unwrap(),
            b"abc"
        );
        // Exactly at the limit: accepted (the off-by-one boundary, mirroring `read_bytes`).
        assert_eq!(
            read_to_limit(Cursor::new(b"0123456789".to_vec()), 10).unwrap(),
            b"0123456789"
        );
        // One over the limit: rejected as TooLarge rather than buffered.
        assert!(matches!(
            read_to_limit(Cursor::new(b"0123456789".to_vec()), 9),
            Err(IoError::TooLarge { limit: 9 })
        ));
    }

    #[test]
    fn safe_resolver_rejects_internal_addresses() {
        let resolver = SafeResolver;
        let config = ureq::Agent::config_builder().build();
        for url in [
            "https://127.0.0.1/x",
            "https://169.254.169.254/x",
            "https://[::1]/x",
        ] {
            let uri: Uri = url.parse().unwrap();
            let result = resolver.resolve(&uri, &config, NextTimeout::default());
            assert!(result.is_err(), "{url} should be rejected");
        }
        let uri: Uri = "https://8.8.8.8/x".parse().unwrap();
        assert!(
            resolver
                .resolve(&uri, &config, NextTimeout::default())
                .is_ok()
        );
    }

    #[test]
    fn fetch_refuses_a_non_https_url_without_touching_the_network() {
        // The URL guard rejects a cleartext URL up front (no connection attempt), so this is
        // deterministic and offline. It surfaces as an `Other` I/O error, never a panic.
        let host = CliHost::new();
        let err = host
            .fetch("http://dict.example.com/d.zst", MAX_DICT)
            .unwrap_err();
        assert!(matches!(err, IoError::Other(_)), "got {err:?}");
    }

    #[test]
    fn cli_host_supports_default_dict_fetch() {
        assert!(CliHost::new().supports_default_dict_fetch());
    }

    #[test]
    fn cache_dir_priority_prefers_explicit_then_xdg_then_home() {
        let explicit = Path::new("/explicit");
        let xdg = Path::new("/xdg");
        let home = Path::new("/home/user");
        let local = Path::new("C:/Users/user/AppData/Local");
        assert_eq!(
            cache_dir_from_paths(Some(explicit), Some(xdg), Some(home), Some(local)),
            Some(PathBuf::from("/explicit"))
        );
        assert_eq!(
            cache_dir_from_paths(None, Some(xdg), Some(home), Some(local)),
            Some(PathBuf::from("/xdg/tzlint/dict"))
        );
        #[cfg(unix)]
        assert_eq!(
            cache_dir_from_paths(None, None, Some(home), Some(local)),
            Some(PathBuf::from("/home/user/.cache/tzlint/dict"))
        );
        #[cfg(windows)]
        assert_eq!(
            cache_dir_from_paths(None, None, Some(home), Some(local)),
            Some(PathBuf::from("C:/Users/user/AppData/Local/tzlint/dict"))
        );
        assert_eq!(cache_dir_from_paths(None, None, None, None), None);
    }

    #[test]
    fn redirect_target_resolves_relative_locations() {
        let target = resolve_redirect_target(
            "https://github.com/simorgh3196/tsuzulint/releases/download/v1/ipadic.dict.zst",
            "/simorgh3196/tsuzulint/releases/download/v2/ipadic.dict.zst",
        )
        .unwrap();
        assert_eq!(
            target,
            "https://github.com/simorgh3196/tsuzulint/releases/download/v2/ipadic.dict.zst"
        );
        let sibling =
            resolve_redirect_target("https://github.com/a/b/c/file.zst", "other.zst").unwrap();
        assert_eq!(sibling, "https://github.com/a/b/c/other.zst");
    }

    #[test]
    fn redirect_target_rejects_scheme_downgrade() {
        let err = resolve_redirect_target(
            "https://github.com/simorgh3196/tsuzulint/ipadic.dict.zst",
            "http://github.com/simorgh3196/tsuzulint/ipadic.dict.zst",
        )
        .unwrap_err();
        assert!(
            matches!(err, IoError::Other(ref m) if m.contains("https")),
            "{err:?}"
        );
    }

    #[test]
    fn redirect_target_rejects_private_and_local_targets() {
        for location in [
            "https://127.0.0.1/ipadic.dict.zst",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.5/dict.zst",
            "https://localhost/dict.zst",
            "https://[::1]/dict.zst",
        ] {
            let err = resolve_redirect_target(
                "https://github.com/simorgh3196/tsuzulint/ipadic.dict.zst",
                location,
            )
            .unwrap_err();
            assert!(matches!(err, IoError::Other(_)), "{location}: {err:?}");
        }
    }

    #[test]
    fn redirect_chain_follows_up_to_five_hops_then_errors() {
        let mut calls = 0usize;
        let result = fetch_with_redirects("https://github.com/start", |_target| {
            calls += 1;
            if calls <= MAX_REDIRECTS {
                Ok(FetchStep::Redirect("/next".to_string()))
            } else {
                Ok(FetchStep::Done(b"body".to_vec()))
            }
        });
        assert_eq!(result.unwrap(), b"body");
        assert_eq!(calls, MAX_REDIRECTS + 1);

        let mut calls = 0usize;
        let result = fetch_with_redirects("https://github.com/start", |_target| {
            calls += 1;
            Ok(FetchStep::Redirect("/loop".to_string()))
        });
        let err = result.unwrap_err();
        assert!(
            matches!(err, IoError::Other(ref m) if m.contains("maximum of 5 redirects")),
            "{err:?}"
        );
        assert_eq!(calls, MAX_REDIRECTS + 1);
    }
}
