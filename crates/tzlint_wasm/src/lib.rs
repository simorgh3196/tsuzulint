//! WebAssembly bindings for TsuzuLint.
//!
//! The default artifact bundles the morphology backend (the language-neutral Japanese morphology
//! engine, enabled via this crate's default feature that forwards to the `tzlint` facade's
//! `morphology` feature), so morphology rules
//! (e.g. `no-doubled-joshi`) fire with the same analysis as the native CLI once a dictionary is
//! registered. The embedder loads a hash-pinned, compressed dictionary from JS via
//! `registerDictionary`; until one is registered, morphology-dependent rules stay inert.
//!
//! `--no-default-features` still produces a tokenizer-free build for embedders whose languages
//! need no morphological analysis (`register_dictionary` is omitted from that build).
//!
//! The pure-Rust [`tzlint::Linter`] core lives in the `tzlint` facade crate and is unit-tested on
//! native there; this crate is only the `#[wasm_bindgen]` JS wrapper, compiled for `wasm32`. The
//! dictionary fetch and its caching (IndexedDB/OPFS) live on the JS side — wasm only verifies the
//! pin and decompresses the bytes it is handed (reusing the same container/pin pipeline as the CLI).

pub use tzlint::Linter;

/// The built-in default morphology dictionary download URL for `lang`, if one exists.
///
/// Browser/Node embedders use this with
/// [`default_dictionary_pin`] to fetch and cache the dictionary, then pass the verified bytes to
/// `registerDictionary(lang, compressedBytes, pinHex)`.
pub fn default_dictionary_url(lang: &str) -> Option<String> {
    tzlint::default_dictionary(lang).map(|dict| dict.url.to_string())
}

/// The BLAKE3 pin (64 lowercase hex characters) for the built-in default dictionary of `lang`, if
/// one exists.
pub fn default_dictionary_pin(lang: &str) -> Option<String> {
    tzlint::default_dictionary(lang).map(|dict| dict.pin_hex.to_string())
}

#[cfg(target_arch = "wasm32")]
mod bindings {
    use wasm_bindgen::prelude::*;

    use super::Linter;

    /// The JS-facing linter handle.
    #[wasm_bindgen]
    pub struct TsuzuLint {
        inner: Linter,
    }

    #[wasm_bindgen]
    impl TsuzuLint {
        /// Construct a linter from a JSON config string (empty ⇒ the default config).
        #[wasm_bindgen(constructor)]
        pub fn new(config_json: &str) -> Result<TsuzuLint, JsError> {
            console_error_panic_hook::set_once();
            let inner =
                Linter::from_config_json(config_json).map_err(|e| JsError::new(&e.to_string()))?;
            Ok(TsuzuLint { inner })
        }

        /// Lint a Markdown document; returns a JSON array of diagnostics
        /// (`[{ ruleId, severity, message, start, end }]`).
        pub fn lint(&self, text: &str) -> Result<String, JsError> {
            self.inner
                .lint_to_json(text)
                .map_err(|e| JsError::new(&e.to_string()))
        }

        /// Register a hash-pinned, compressed Japanese dictionary so morphology rules fire (the
        /// default build; absent under `--no-default-features`). `compressed` is the `.dict.zst`
        /// bytes; `pin_hex` is the 64-char BLAKE3 pin over them.
        #[cfg(feature = "morphology")]
        #[wasm_bindgen(js_name = registerDictionary)]
        pub fn register_dictionary(
            &mut self,
            lang: &str,
            compressed: &[u8],
            pin_hex: &str,
        ) -> Result<(), JsError> {
            self.inner
                .register_dictionary(lang, compressed, pin_hex)
                .map_err(|e| JsError::new(&e.to_string()))
        }
    }

    /// The built-in default dictionary download URL for `lang`, if one exists.
    #[wasm_bindgen(js_name = defaultDictionaryUrl)]
    pub fn default_dictionary_url(lang: &str) -> Option<String> {
        super::default_dictionary_url(lang)
    }

    /// The BLAKE3 pin for the built-in default dictionary of `lang`, if one exists.
    #[wasm_bindgen(js_name = defaultDictionaryPin)]
    pub fn default_dictionary_pin(lang: &str) -> Option<String> {
        super::default_dictionary_pin(lang)
    }

    #[cfg(test)]
    mod tests {
        use wasm_bindgen_test::wasm_bindgen_test;

        use super::{TsuzuLint, default_dictionary_pin, default_dictionary_url};

        #[wasm_bindgen_test]
        fn new_then_lint_returns_diagnostics_json() {
            let linter = TsuzuLint::new(r#"{ "language": "ja" }"#).ok().unwrap();
            let json = linter.lint("# 見出し\n\nﾊﾛｰ\n").ok().unwrap();
            assert!(json.contains("no-hankaku-kana"), "{json}");
            assert!(json.contains("\"start\""), "{json}");
        }

        #[wasm_bindgen_test]
        fn a_disabled_rule_does_not_fire() {
            let linter =
                TsuzuLint::new(r#"{ "language": "ja", "rules": { "no-hankaku-kana": false } }"#)
                    .ok()
                    .unwrap();
            assert_eq!(linter.lint("# 見出し\n\nﾊﾛｰ\n").ok().unwrap(), "[]");
        }

        #[wasm_bindgen_test]
        fn an_invalid_config_surfaces_an_error() {
            assert!(TsuzuLint::new("{ not json").is_err());
        }

        #[wasm_bindgen_test]
        fn default_dictionary_metadata_is_exported_for_ja_only() {
            assert_eq!(
                default_dictionary_url("ja"),
                Some(tzlint::DEFAULT_JA_DICT.url.to_string())
            );
            assert_eq!(
                default_dictionary_pin("ja"),
                Some(tzlint::DEFAULT_JA_DICT.pin_hex.to_string())
            );
            assert_eq!(default_dictionary_url("xx"), None);
            assert_eq!(default_dictionary_pin("xx"), None);
        }

        #[cfg(feature = "morphology")]
        #[wasm_bindgen_test]
        fn register_dictionary_surfaces_errors_without_panicking() {
            let mut linter = TsuzuLint::new("").ok().unwrap();
            assert!(
                linter
                    .register_dictionary("ko", b"x", &"0".repeat(64))
                    .is_err()
            );
            assert!(linter.register_dictionary("ja", b"x", "abc").is_err());
            assert!(
                linter
                    .register_dictionary("ja", b"not a real dictionary", &"0".repeat(64))
                    .is_err()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{default_dictionary_pin, default_dictionary_url};

    #[test]
    fn default_dictionary_metadata_for_ja_and_unknown_languages() {
        assert_eq!(
            default_dictionary_url("ja"),
            Some(tzlint::DEFAULT_JA_DICT.url.to_string())
        );
        assert_eq!(
            default_dictionary_pin("ja"),
            Some(tzlint::DEFAULT_JA_DICT.pin_hex.to_string())
        );
        assert_eq!(
            default_dictionary_url("ja-JP"),
            Some(tzlint::DEFAULT_JA_DICT.url.to_string())
        );
        assert_eq!(default_dictionary_url("xx"), None);
        assert_eq!(default_dictionary_pin("xx"), None);
    }
}
