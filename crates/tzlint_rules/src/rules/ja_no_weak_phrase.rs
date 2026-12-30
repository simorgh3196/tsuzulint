//! `ja-no-weak-phrase` — flag weak or uncertain expressions (弱い表現) that undermine technical
//! writing confidence. Ported from `textlint-ja/textlint-rule-ja-no-weak-phrase`.
//!
//! A **surface** rule (Japanese). Upstream uses morpheme-token matching; this port implements the
//! same intent via exact substring search on the text of each inline node. The dictionary covers
//! the full upstream set of 5 patterns:
//!
//! 1. `かも。` — hedge + sentence terminator (副助詞「かも」直後に句点)
//! 2. `かもしれ` — 「かもしれない / かもしれません」family
//! 3. `思う` — 思う base form (e.g. 「〜と思う」)
//! 4. `思います` — polite form (「〜と思います」)
//! 5. `可能性を示唆している` — "suggests a possibility" (double-hedging)
//!
//! Surface search is conservative: every flagged substring is a genuine weak expression in
//! Japanese technical writing. Report-only (no autofix).

use std::sync::OnceLock;

use aho_corasick::{AhoCorasick, MatchKind};
use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "ja-no-weak-phrase";

/// A single dictionary entry: the substring to match and the Japanese diagnostic message.
struct Entry {
    /// The surface substring (UTF-8) to search for.
    phrase: &'static str,
    /// Japanese diagnostic message.
    message: &'static str,
}

/// The upstream dictionary, ported faithfully. 5 entries total.
static DICT: &[Entry] = &[
    // Entry 1: かも + 句点 (sentence-final hedge)
    Entry {
        phrase: "かも。",
        message: "弱い表現「かも」が使われています。断言できる表現に書き換えてください。",
    },
    // Entry 2: かもしれ (かもしれない / かもしれません)
    Entry {
        phrase: "かもしれ",
        message: "弱い表現「かもしれ」が使われています。断言できる表現に書き換えてください。",
    },
    // Entry 3: 思う (base form) — 「〜と思う」
    Entry {
        phrase: "思う",
        message: "弱い表現「思う」が使われています。断言できる表現に書き換えてください。",
    },
    // Entry 4: 思います (polite form)
    Entry {
        phrase: "思います",
        message: "弱い表現「思います」が使われています。断言できる表現に書き換えてください。",
    },
    // Entry 5: 可能性を示唆している — double-hedging expression
    Entry {
        phrase: "可能性を示唆している",
        message: "弱い表現「可能性を示唆している」が使われています。\
「可能性がある」または「…を示唆している」を利用してください。\
弱い表現を二つ重ねることはしないでください。",
    },
];

/// Static Aho-Corasick automaton over [`DICT`] in leftmost-longest mode, built once on first
/// use. Leftmost-longest reproduces the previous "longest match at the earliest position wins"
/// deduplication deterministically: matches never overlap and a shorter phrase sharing a start
/// with a longer one is suppressed. Pattern ids are the indices into [`DICT`].
fn automaton() -> Option<&'static AhoCorasick> {
    static AC: OnceLock<Option<AhoCorasick>> = OnceLock::new();
    AC.get_or_init(|| {
        AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(DICT.iter().map(|entry| entry.phrase))
            .ok()
    })
    .as_ref()
}

/// Flags weak/uncertain expressions in Japanese technical writing.
pub struct JaNoWeakPhrase {
    meta: RuleMeta,
}

impl JaNoWeakPhrase {
    /// Construct the rule (no options).
    pub fn new() -> Self {
        JaNoWeakPhrase {
            meta: RuleMeta::new(
                ID,
                Severity::Warning,
                vec![NodeKind::PARAGRAPH, NodeKind::HEADING, NodeKind::TABLE_CELL],
            )
            .for_language(Lang::JA),
        }
    }
}

impl Default for JaNoWeakPhrase {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for JaNoWeakPhrase {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let base = node.span().start;
        let text = node.text();
        let Some(ac) = automaton() else {
            return;
        };

        // One pass over the block in leftmost-longest, non-overlapping order: no heap allocation
        // per block, and a longer phrase wins at a shared start (so no double-reporting).
        for found in ac.find_iter(text) {
            let Some(entry) = DICT.get(found.pattern().as_usize()) else {
                continue;
            };
            let abs_start = base.saturating_add(found.start() as u32);
            let abs_end = base.saturating_add(found.end() as u32);
            cx.report(Span::new(abs_start, abs_end), entry.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn flags_kamoshiremasen() {
        // 「かもしれ」covers both ない and ません forms.
        let diags = diagnose(&JaNoWeakPhrase::new(), "問題があるかもしれません。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(
            diags[0].message.contains("かもしれ"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn flags_kamo_with_kuten() {
        let diags = diagnose(&JaNoWeakPhrase::new(), "正しいかも。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(diags[0].message.contains("かも"), "{}", diags[0].message);
    }

    #[test]
    fn flags_omou_base() {
        let diags = diagnose(&JaNoWeakPhrase::new(), "良いと思う。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(diags[0].message.contains("思う"), "{}", diags[0].message);
    }

    #[test]
    fn flags_omoimasu_not_double_reported() {
        // 「思います」does NOT contain 「思う」as a substring (思う = 思 + う, 思います = 思 + い + ま + す),
        // so only the 「思います」entry matches here — exactly one diagnostic. (The longer-match
        // dedup is not what limits the count in this case.)
        let diags = diagnose(&JaNoWeakPhrase::new(), "良いと思います。\n");
        // Expect exactly one diagnostic (for 思います).
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(
            diags[0].message.contains("思います"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn flags_kanou_shisa() {
        let diags = diagnose(&JaNoWeakPhrase::new(), "バグがある可能性を示唆している。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(
            diags[0].message.contains("可能性を示唆している"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn multiple_weak_phrases_in_one_node() {
        // 「思う」and「かもしれ」both present → two diagnostics.
        let diags = diagnose(&JaNoWeakPhrase::new(), "良いと思うがかもしれない。\n");
        assert_eq!(diags.len(), 2, "{diags:?}");
    }

    #[test]
    fn clean_text_is_not_flagged() {
        assert!(diagnose(&JaNoWeakPhrase::new(), "この手法は有効です。\n").is_empty());
    }

    #[test]
    fn prefix_sharing_and_adjacent_phrases_match_without_overlap() {
        // Adjacent phrases from the same dictionary all fire once each, with no overlap or
        // double-reporting even though かも。/かもしれ share a prefix and 思う/思います overlap in
        // their initial kanji.
        let src = "正しいかも。かもしれないと思う。可能性を示唆している。\n";
        let diags = diagnose(&JaNoWeakPhrase::new(), src);
        assert_eq!(diags.len(), 4, "{diags:?}");
        let matched: Vec<&str> = diags
            .iter()
            .map(|d| {
                src.get(d.span.start as usize..d.span.end as usize)
                    .unwrap_or("<bad span>")
            })
            .collect();
        assert_eq!(
            matched,
            vec!["かも。", "かもしれ", "思う", "可能性を示唆している"]
        );
        for pair in diags.windows(2) {
            let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            assert!(a.span.end <= b.span.start, "spans overlap: {a:?} {b:?}");
        }

        // Repeated occurrences of the same phrase are all reported, non-overlapping.
        let repeated = diagnose(&JaNoWeakPhrase::new(), "思う、思う、思います。\n");
        assert_eq!(repeated.len(), 3, "{repeated:?}");
        assert!(
            repeated
                .last()
                .is_some_and(|d| d.message.contains("思います")),
            "{repeated:?}"
        );
    }
}
