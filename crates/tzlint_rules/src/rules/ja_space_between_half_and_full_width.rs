//! `ja-space-between-half-and-full-width` — enforce spacing between half-width ASCII
//! alphanumerics and full-width Japanese characters.
//!
//! Ported from `textlint-rule-ja-space-between-half-and-full-width` (off-preset / opt-in).
//! By default (`space: "never"`, `exceptPunctuation: true`) a half- or full-width space between
//! an ASCII alphanumeric and a full-width Japanese character is removed. With `space: "always"` a
//! single ASCII space is inserted when the two are directly adjacent. `exceptPunctuation` defaults
//! to `true`, which excludes the Japanese punctuation marks `、` and `。` from the full-width side;
//! set it to `false` to include them.

use serde_json::Value;
use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

use crate::util::{is_japanese_char, is_japanese_punctuation};

/// The rule id.
pub const ID: &str = "ja-space-between-half-and-full-width";

const MESSAGE_NEVER: &str = "原則として、全角文字と半角文字の間にスペースを入れません。";
const MESSAGE_ALWAYS: &str = "原則として、全角文字と半角文字の間にスペースを入れます。";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpaceMode {
    Never,
    Always,
}

/// Enforces (or forbids) spaces between ASCII alphanumerics and full-width Japanese characters.
pub struct JaSpaceBetweenHalfAndFullWidth {
    meta: RuleMeta,
    mode: SpaceMode,
    except_punctuation: bool,
}

impl JaSpaceBetweenHalfAndFullWidth {
    /// Construct with the defaults: `space: "never"`, `exceptPunctuation: true`.
    pub fn new() -> Self {
        Self {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT])
                .for_language(Lang::JA)
                .default_off(),
            mode: SpaceMode::Never,
            except_punctuation: true,
        }
    }

    /// Construct from config `options`, leniently: `space` is `"never"` (default) or `"always"`,
    /// and `exceptPunctuation` is a boolean (default `true`).
    pub fn from_options(options: &Value) -> Self {
        let mut rule = Self::new();
        if let Some(space) = options.get("space").and_then(Value::as_str) {
            rule.mode = match space {
                "always" => SpaceMode::Always,
                _ => SpaceMode::Never,
            };
        }
        if let Some(except) = options.get("exceptPunctuation").and_then(Value::as_bool) {
            rule.except_punctuation = except;
        }
        rule
    }

    /// Whether `c` counts as a full-width Japanese character for this rule.
    fn is_full_width(&self, c: char) -> bool {
        is_japanese_char(c) || (!self.except_punctuation && is_japanese_punctuation(c))
    }
}

impl Default for JaSpaceBetweenHalfAndFullWidth {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `c` is a half- or full-width space character.
fn is_spacing(c: char) -> bool {
    matches!(c, ' ' | '　')
}

impl Rule for JaSpaceBetweenHalfAndFullWidth {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let base = node.span().start;
        let text = node.text();

        match self.mode {
            SpaceMode::Never => self.check_remove_spaces(base, text, cx),
            SpaceMode::Always => self.check_insert_spaces(base, text, cx),
        }
    }
}

impl JaSpaceBetweenHalfAndFullWidth {
    fn check_remove_spaces<'ast>(&self, base: u32, text: &str, cx: &mut Context<'ast>) {
        let mut iter = text.char_indices().peekable();
        let mut prev: Option<(usize, char)> = None;

        while let Some((i, c)) = iter.next() {
            if !is_spacing(c) {
                prev = Some((i, c));
                continue;
            }

            let start = i;
            let mut end = i + c.len_utf8();
            let mut last = (i, c);
            while let Some(&(_, next_c)) = iter.peek() {
                if !is_spacing(next_c) {
                    break;
                }
                if let Some((k, consumed)) = iter.next() {
                    last = (k, consumed);
                    end = k + consumed.len_utf8();
                }
            }

            let next = iter.peek().copied();
            if let (Some((_, prev_c)), Some((_, next_c))) = (prev, next) {
                let crosses = (prev_c.is_ascii_alphanumeric() && self.is_full_width(next_c))
                    || (self.is_full_width(prev_c) && next_c.is_ascii_alphanumeric());
                if crosses {
                    let span = Span::new(
                        base.saturating_add(start as u32),
                        base.saturating_add(end as u32),
                    );
                    cx.report_with_fixes(span, MESSAGE_NEVER, [Fix::delete(span)]);
                }
            }
            prev = Some(last);
        }
    }

    fn check_insert_spaces<'ast>(&self, base: u32, text: &str, cx: &mut Context<'ast>) {
        let mut iter = text.char_indices().peekable();
        while let Some((i, c)) = iter.next() {
            let Some(&(_, next_c)) = iter.peek() else {
                break;
            };
            let crosses = (c.is_ascii_alphanumeric() && self.is_full_width(next_c))
                || (self.is_full_width(c) && next_c.is_ascii_alphanumeric());
            if crosses {
                let boundary = i.saturating_add(c.len_utf8());
                let span = Span::new(
                    base.saturating_add(boundary as u32),
                    base.saturating_add(boundary as u32),
                );
                cx.report_with_fixes(span, MESSAGE_ALWAYS, [Fix::replace(span, " ")]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;
    use serde_json::json;

    fn fixed(rule: &dyn Rule, source: &str) -> String {
        let diags = diagnose(rule, source);
        tzlint_core::apply_fixes(source, &diags).output
    }

    #[test]
    fn default_never_removes_spaces_around_half_and_full_width() {
        let rule = JaSpaceBetweenHalfAndFullWidth::new();
        let diags = diagnose(&rule, "JTF 標準です。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(
            &"JTF 標準です。\n"[diags[0].span.start as usize..diags[0].span.end as usize],
            " "
        );
        assert_eq!(diags[0].fixes[0].replacement, "");
        assert_eq!(fixed(&rule, "JTF 標準です。\n"), "JTF標準です。\n");
    }

    #[test]
    fn default_never_accepts_tight_and_punctuation_adjacent_text() {
        let rule = JaSpaceBetweenHalfAndFullWidth::new();
        assert!(diagnose(&rule, "JTF標準\n").is_empty());
        assert!(diagnose(&rule, "これは、OK。\n").is_empty());
        assert!(diagnose(&rule, "最新のversionは1.2.3です。\n").is_empty());
        assert!(diagnose(&rule, "This is a pen.\n").is_empty());
    }

    #[test]
    fn never_removes_full_width_spaces_and_multiple_spaces() {
        let rule = JaSpaceBetweenHalfAndFullWidth::new();
        assert_eq!(fixed(&rule, "これは　Unicode\n"), "これはUnicode\n");
        assert_eq!(fixed(&rule, "これは  Unicode\n"), "これはUnicode\n");
    }

    #[test]
    fn always_inserts_spaces_on_both_sides() {
        let rule = JaSpaceBetweenHalfAndFullWidth::from_options(&json!({ "space": "always" }));
        let src = "最新のversionは1.2.3です。\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 4, "{diags:?}");
        assert!(diags.iter().all(|d| d.fixes[0].replacement == " "));
        assert_eq!(fixed(&rule, src), "最新の version は 1.2.3 です。\n");
        assert_eq!(fixed(&rule, "JTF標準\n"), "JTF 標準\n");
    }

    #[test]
    fn always_accepts_existing_spacing_and_english_text() {
        let rule = JaSpaceBetweenHalfAndFullWidth::from_options(&json!({ "space": "always" }));
        assert!(diagnose(&rule, "JTF 標準\n").is_empty());
        assert!(diagnose(&rule, "This is a pen.\n").is_empty());
        assert!(diagnose(&rule, "これは、OK。\n").is_empty());
    }

    #[test]
    fn except_punctuation_false_includes_japanese_punctuation() {
        let never = JaSpaceBetweenHalfAndFullWidth::from_options(&json!({
            "space": "never",
            "exceptPunctuation": false
        }));
        let src = "aaa 、 BBB。\n";
        let diags = diagnose(&never, src);
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(fixed(&never, src), "aaa、BBB。\n");

        let always = JaSpaceBetweenHalfAndFullWidth::from_options(&json!({
            "space": "always",
            "exceptPunctuation": false
        }));
        assert_eq!(fixed(&always, "aaa、bbb\n"), "aaa 、 bbb\n");
    }

    #[test]
    fn code_blocks_and_inline_code_are_ignored() {
        let rule = JaSpaceBetweenHalfAndFullWidth::from_options(&json!({ "space": "always" }));
        let src = "```txt\nこれは Unicode\n```\n\n`これは Unicode`\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn link_destination_is_not_scanned_and_urls_stay_intact() {
        let rule = JaSpaceBetweenHalfAndFullWidth::new();
        let src = "[Unicode](https://example.com/a?x=1)のサイト。\n";
        assert!(diagnose(&rule, src).is_empty());
        assert_eq!(fixed(&rule, src), src);
    }

    #[test]
    fn spans_are_absolute_byte_offsets_over_multibyte_text() {
        let rule = JaSpaceBetweenHalfAndFullWidth::new();
        let src = "日本語 A\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        // "日本語" is 9 bytes, the space is byte 9..10.
        assert_eq!((diags[0].span.start, diags[0].span.end), (9, 10));
    }
}
