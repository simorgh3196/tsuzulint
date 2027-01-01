//! `tzlint_rules` — built-in native rules.
//!
//! Each rule implements the [`Rule`](tzlint_pdk::Rule) trait (from `tzlint_pdk`) and declares
//! the [`NodeKind`](tzlint_ast::NodeKind)s it visits, which the single-traversal scheduler in
//! `tzlint_core` dispatches. Per-node rules act in `check`; document-level rules (e.g.
//! [`NoMixedZenkakuHankakuAlphabet`] and [`JaNoMixedPeriod`]) register `ROOT` and walk the
//! subtree from `check`.
//!
//! [`RULE_IDS`] is the id list (single source of truth). [`build_rule`] constructs one rule by
//! id, applying config `options` (via the rule's `from_options`, where it has one) and an
//! optional severity override; [`builtin_rules`] is the default-constructed full set (every id,
//! default options, no override). The morphology-dependent [`NoDoubledJoshi`] declares
//! `with_morphology` and runs only when a Japanese morphology table is available.

mod md_util;
pub mod rules;
mod util;

#[cfg(test)]
mod test_support;

use serde_json::Value;

pub use rules::prh::Prh;
pub use rules::prh::Prh as JaPrh;
use rules::{
    arabic_kanji_numbers, blanks_around_fences, blanks_around_lists, blanks_around_tables,
    code_block_style, code_fence_style, commands_show_output, descriptive_link_text,
    emphasis_style, fenced_code_language, first_heading_h1, first_line_h1, heading_increment,
    heading_start_left, heading_style, headings_space, hr_style, ja_no_abusage, ja_no_mixed_period,
    ja_no_redundant_expression, ja_no_space_around_parentheses, ja_no_space_between_full_width,
    ja_no_successive_word, ja_no_weak_phrase, ja_space_after_exclamation, ja_space_after_question,
    ja_space_around_code, ja_space_around_link, ja_space_between_half_and_full_width,
    ja_unnatural_alphabet, line_length, link_fragments, link_image_reference_definitions,
    link_image_style, list_indent, list_marker_space, max_comma, max_kanji_continuous_len, max_ten,
    no_alt_text, no_bare_urls, no_blanks_blockquote, no_double_negative_ja, no_doubled_conjunction,
    no_doubled_conjunctive_particle_ga, no_doubled_joshi, no_dropping_the_ra, no_duplicate_heading,
    no_emphasis_as_heading, no_empty_links, no_exclamation_question_mark, no_hankaku_kana,
    no_hard_tabs, no_inline_html, no_invalid_control_character, no_missing_space_at_heading,
    no_missing_space_closed_heading, no_mix_dearu_desumasu, no_mixed_zenkaku_hankaku_alphabet,
    no_multiple_blanks, no_multiple_space_at_heading, no_multiple_space_blockquote,
    no_multiple_space_closed_heading, no_nfd, no_reversed_links, no_space_in_code,
    no_space_in_emphasis, no_space_in_links, no_todo, no_trailing_punctuation, no_trailing_spaces,
    no_unmatched_pair, no_zero_width_spaces, ol_prefix, prh, proper_names, reference_links_images,
    required_headings, sentence_length, single_h1, single_trailing_newline, strong_style,
    table_column_count, table_column_style, table_pipe_style, ul_indent, ul_start_left, ul_style,
};
pub use rules::{
    arabic_kanji_numbers::ArabicKanjiNumbers, blanks_around_fences::BlanksAroundFences,
    blanks_around_lists::BlanksAroundLists, blanks_around_tables::BlanksAroundTables,
    code_block_style::CodeBlockStyle, code_fence_style::CodeFenceStyle,
    commands_show_output::CommandsShowOutput, descriptive_link_text::DescriptiveLinkText,
    emphasis_style::EmphasisStyle, fenced_code_language::FencedCodeLanguage,
    first_heading_h1::FirstHeadingH1, first_line_h1::FirstLineH1,
    heading_increment::HeadingIncrement, heading_start_left::HeadingStartLeft,
    heading_style::HeadingStyle, headings_space::HeadingsSpace, hr_style::HrStyle,
    ja_no_abusage::JaNoAbusage, ja_no_mixed_period::JaNoMixedPeriod,
    ja_no_redundant_expression::JaNoRedundantExpression,
    ja_no_space_around_parentheses::JaNoSpaceAroundParentheses,
    ja_no_space_between_full_width::JaNoSpaceBetweenFullWidth,
    ja_no_successive_word::JaNoSuccessiveWord, ja_no_weak_phrase::JaNoWeakPhrase,
    ja_space_after_exclamation::JaSpaceAfterExclamation,
    ja_space_after_question::JaSpaceAfterQuestion, ja_space_around_code::JaSpaceAroundCode,
    ja_space_around_link::JaSpaceAroundLink,
    ja_space_between_half_and_full_width::JaSpaceBetweenHalfAndFullWidth,
    ja_unnatural_alphabet::JaUnnaturalAlphabet, line_length::LineLength,
    link_fragments::LinkFragments, link_image_reference_definitions::LinkImageReferenceDefinitions,
    link_image_style::LinkImageStyle, list_indent::ListIndent, list_marker_space::ListMarkerSpace,
    max_comma::MaxComma, max_kanji_continuous_len::MaxKanjiContinuousLen, max_ten::MaxTen,
    no_alt_text::NoAltText, no_bare_urls::NoBareUrls, no_blanks_blockquote::NoBlanksBlockquote,
    no_double_negative_ja::NoDoubleNegativeJa, no_doubled_conjunction::NoDoubledConjunction,
    no_doubled_conjunctive_particle_ga::NoDoubledConjunctiveParticleGa,
    no_doubled_joshi::NoDoubledJoshi, no_dropping_the_ra::NoDroppingTheRa,
    no_duplicate_heading::NoDuplicateHeading, no_emphasis_as_heading::NoEmphasisAsHeading,
    no_empty_links::NoEmptyLinks, no_exclamation_question_mark::NoExclamationQuestionMark,
    no_hankaku_kana::NoHankakuKana, no_hard_tabs::NoHardTabs, no_inline_html::NoInlineHtml,
    no_invalid_control_character::NoInvalidControlCharacter,
    no_missing_space_at_heading::NoMissingSpaceAtHeading,
    no_missing_space_closed_heading::NoMissingSpaceClosedHeading,
    no_mix_dearu_desumasu::NoMixDearuDesumasu,
    no_mixed_zenkaku_hankaku_alphabet::NoMixedZenkakuHankakuAlphabet,
    no_multiple_blanks::NoMultipleBlanks, no_multiple_space_at_heading::NoMultipleSpaceAtHeading,
    no_multiple_space_blockquote::NoMultipleSpaceBlockquote,
    no_multiple_space_closed_heading::NoMultipleSpaceClosedHeading, no_nfd::NoNfd,
    no_reversed_links::NoReversedLinks, no_space_in_code::NoSpaceInCode,
    no_space_in_emphasis::NoSpaceInEmphasis, no_space_in_links::NoSpaceInLinks, no_todo::NoTodo,
    no_trailing_punctuation::NoTrailingPunctuation, no_trailing_spaces::NoTrailingSpaces,
    no_unmatched_pair::NoUnmatchedPair, no_zero_width_spaces::NoZeroWidthSpaces,
    ol_prefix::OlPrefix, proper_names::ProperNames, reference_links_images::ReferenceLinksImages,
    required_headings::RequiredHeadings, sentence_length::SentenceLength, single_h1::SingleH1,
    single_trailing_newline::SingleTrailingNewline, strong_style::StrongStyle,
    table_column_count::TableColumnCount, table_column_style::TableColumnStyle,
    table_pipe_style::TablePipeStyle, ul_indent::UlIndent, ul_start_left::UlStartLeft,
    ul_style::UlStyle,
};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The locale for diagnostic messages emitted by language-neutral rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MessageLocale {
    /// Japanese diagnostics (the backwards-compatible default).
    #[default]
    Ja,
    /// English diagnostics.
    En,
}

/// The ids of every built-in rule, in [`builtin_rules`] order. Single source of truth — preset
/// keys in `tzlint_core` must match these verbatim.
pub const RULE_IDS: &[&str] = &[
    sentence_length::ID,
    max_ten::ID,
    max_kanji_continuous_len::ID,
    no_hankaku_kana::ID,
    no_mix_dearu_desumasu::ID,
    no_mixed_zenkaku_hankaku_alphabet::ID,
    no_nfd::ID,
    no_zero_width_spaces::ID,
    no_exclamation_question_mark::ID,
    ja_no_mixed_period::ID,
    no_todo::ID,
    no_doubled_joshi::ID,
    no_doubled_conjunctive_particle_ga::ID,
    ja_no_redundant_expression::ID,
    no_dropping_the_ra::ID,
    no_double_negative_ja::ID,
    prh::ID,
    max_comma::ID,
    no_invalid_control_character::ID,
    no_unmatched_pair::ID,
    ja_unnatural_alphabet::ID,
    arabic_kanji_numbers::ID,
    no_doubled_conjunction::ID,
    ja_no_successive_word::ID,
    ja_no_weak_phrase::ID,
    ja_no_abusage::ID,
    ja_no_space_around_parentheses::ID,
    ja_no_space_between_full_width::ID,
    ja_space_after_exclamation::ID,
    ja_space_after_question::ID,
    ja_space_around_code::ID,
    ja_space_around_link::ID,
    ja_space_between_half_and_full_width::ID,
    heading_increment::ID,
    no_trailing_spaces::ID,
    no_hard_tabs::ID,
    no_multiple_blanks::ID,
    no_missing_space_at_heading::ID,
    no_multiple_space_at_heading::ID,
    single_h1::ID,
    fenced_code_language::ID,
    first_line_h1::ID,
    no_alt_text::ID,
    single_trailing_newline::ID,
    table_column_count::ID,
    first_heading_h1::ID,
    heading_style::ID,
    no_missing_space_closed_heading::ID,
    no_multiple_space_closed_heading::ID,
    headings_space::ID,
    heading_start_left::ID,
    no_duplicate_heading::ID,
    no_trailing_punctuation::ID,
    no_emphasis_as_heading::ID,
    required_headings::ID,
    no_multiple_space_blockquote::ID,
    no_blanks_blockquote::ID,
    line_length::ID,
    commands_show_output::ID,
    blanks_around_fences::ID,
    no_space_in_code::ID,
    code_block_style::ID,
    code_fence_style::ID,
    ul_style::ID,
    list_indent::ID,
    ul_indent::ID,
    ol_prefix::ID,
    list_marker_space::ID,
    blanks_around_lists::ID,
    no_reversed_links::ID,
    no_bare_urls::ID,
    no_space_in_emphasis::ID,
    no_space_in_links::ID,
    no_empty_links::ID,
    proper_names::ID,
    emphasis_style::ID,
    strong_style::ID,
    link_fragments::ID,
    reference_links_images::ID,
    link_image_reference_definitions::ID,
    link_image_style::ID,
    no_inline_html::ID,
    hr_style::ID,
    table_pipe_style::ID,
    blanks_around_tables::ID,
    descriptive_link_text::ID,
    table_column_style::ID,
    ul_start_left::ID,
];

/// Rules that are disabled by default and require explicit enabling in config.
///
/// Mirrors markdownlint's default configuration for migration compatibility: the **deprecated**
/// markdownlint rules are off by default (`first-heading-h1`/MD002 and `ul-start-left`/MD006,
/// which markdownlint struck through and kept only for backward-compatibility). Every other
/// markdownlint rule is on by default, matching `markdownlint`'s `default: true`. The opt-in
/// Japanese spacing rules are also off by default so enabling them never changes existing
/// documents' diagnostics unexpectedly.
pub const DEFAULT_OFF_RULE_IDS: &[&str] = &[
    first_heading_h1::ID,
    ul_start_left::ID,
    ja_no_space_around_parentheses::ID,
    ja_no_space_between_full_width::ID,
    ja_space_after_exclamation::ID,
    ja_space_after_question::ID,
    ja_space_around_code::ID,
    ja_space_around_link::ID,
    ja_space_between_half_and_full_width::ID,
];

/// Whether a rule is disabled by default unless explicitly configured in user config.
pub fn is_default_off(id: &str) -> bool {
    let canonical = resolve_rule_id(id);
    DEFAULT_OFF_RULE_IDS.contains(&canonical)
}

/// Resolve a rule id or alias (e.g. `"MD001"` or `"md001"`) to its primary [`kebab-case`] rule id.
pub fn resolve_rule_id(id: &str) -> &str {
    let lower = id.to_ascii_lowercase();
    match lower.as_str() {
        "md001" | "heading-increment" | "header-increment" => heading_increment::ID,
        "md004" | "ul-style" => ul_style::ID,
        "md005" | "list-indent" => list_indent::ID,
        "md007" | "ul-indent" => ul_indent::ID,
        "md009" | "no-trailing-spaces" => no_trailing_spaces::ID,
        "md010" | "no-hard-tabs" => no_hard_tabs::ID,
        "md012" | "no-multiple-blanks" => no_multiple_blanks::ID,
        "md013" | "line-length" => line_length::ID,
        "md014" | "commands-show-output" => commands_show_output::ID,
        "md018" | "no-missing-space-at-heading" | "no-missing-space-at-header" => {
            no_missing_space_at_heading::ID
        }
        "md019" | "no-multiple-space-at-heading" | "no-multiple-space-at-header" => {
            no_multiple_space_at_heading::ID
        }
        "md002" | "first-heading-h1" | "first-heading-h1-deprecated" => first_heading_h1::ID,
        "md003" | "heading-style" | "header-style" => heading_style::ID,
        "md020" | "no-missing-space-closed-heading" | "no-missing-space-closed-atx" => {
            no_missing_space_closed_heading::ID
        }
        "md021" | "no-multiple-space-closed-heading" | "no-multiple-space-closed-atx" => {
            no_multiple_space_closed_heading::ID
        }
        "md022" | "headings-space" | "headers-space" | "blanks-around-headings" => {
            headings_space::ID
        }
        "md023" | "heading-start-left" | "header-start-left" => heading_start_left::ID,
        "md024" | "no-duplicate-heading" | "no-duplicate-header" => no_duplicate_heading::ID,
        "md025" | "single-h1" | "single-title" => single_h1::ID,
        "md026" | "no-trailing-punctuation" => no_trailing_punctuation::ID,
        "md027" | "no-multiple-space-blockquote" => no_multiple_space_blockquote::ID,
        "md028" | "no-blanks-blockquote" => no_blanks_blockquote::ID,
        "md029" | "ol-prefix" => ol_prefix::ID,
        "md030" | "list-marker-space" => list_marker_space::ID,
        "md031" | "blanks-around-fences" => blanks_around_fences::ID,
        "md032" | "blanks-around-lists" => blanks_around_lists::ID,
        "md033" | "no-inline-html" => no_inline_html::ID,
        "md034" | "no-bare-urls" => no_bare_urls::ID,
        "md035" | "hr-style" => hr_style::ID,
        "md036" | "no-emphasis-as-heading" | "no-emphasis-as-header" => no_emphasis_as_heading::ID,
        "md037" | "no-space-in-emphasis" => no_space_in_emphasis::ID,
        "md038" | "no-space-in-code" => no_space_in_code::ID,
        "md039" | "no-space-in-links" => no_space_in_links::ID,
        "md040" | "fenced-code-language" => fenced_code_language::ID,
        "md041" | "first-line-h1" | "first-line-heading" => first_line_h1::ID,
        "md042" | "no-empty-links" => no_empty_links::ID,
        "md043" | "required-headings" | "required-headers" => required_headings::ID,
        "md044" | "proper-names" => proper_names::ID,
        "md045" | "no-alt-text" => no_alt_text::ID,
        "md049" | "emphasis-style" => emphasis_style::ID,
        "md050" | "strong-style" => strong_style::ID,
        "md051" | "link-fragments" => link_fragments::ID,
        "md052" | "reference-links-images" => reference_links_images::ID,
        "md053" | "link-image-reference-definitions" => link_image_reference_definitions::ID,
        "md054" | "link-image-style" => link_image_style::ID,
        "md055" | "table-pipe-style" => table_pipe_style::ID,
        "md006" | "ul-start-left" => ul_start_left::ID,
        "md011" | "no-reversed-links" => no_reversed_links::ID,
        "md046" | "code-block-style" => code_block_style::ID,
        "md048" | "code-fence-style" => code_fence_style::ID,
        "md047" | "single-trailing-newline" => single_trailing_newline::ID,
        "md056" | "table-column-count" => table_column_count::ID,
        "md058" | "blanks-around-tables" => blanks_around_tables::ID,
        "md059" | "descriptive-link-text" => descriptive_link_text::ID,
        "md060" | "table-column-style" => table_column_style::ID,
        "ja-space-between-half-and-full-width" => ja_space_between_half_and_full_width::ID,
        "ja-space-around-code" => ja_space_around_code::ID,
        "ja-space-around-link" => ja_space_around_link::ID,
        "ja-space-after-exclamation" => ja_space_after_exclamation::ID,
        "ja-space-after-question" => ja_space_after_question::ID,
        "ja-no-space-between-full-width" => ja_no_space_between_full_width::ID,
        "ja-no-space-around-parentheses" => ja_no_space_around_parentheses::ID,
        "prh" | "ja-prh" => prh::ID,
        _ => id,
    }
}

/// Construct a single built-in rule by `id`, applying config `options` (through the rule's
/// `from_options`, where it has one — rules without options ignore it) and an optional
/// `severity` override. Returns `None` for an unknown id.
///
/// This is the one place a config rule entry becomes a rule instance; every id in [`RULE_IDS`]
/// must be handled here (a test enforces it).
pub fn build_rule(id: &str, options: &Value, severity: Option<Severity>) -> Option<Box<dyn Rule>> {
    build_rule_with_locale(id, options, severity, MessageLocale::Ja)
}

/// Construct a single built-in rule by `id` like [`build_rule`], using `locale` for the
/// diagnostics of language-neutral rules that support message localization. Rules without
/// localized messages ignore `locale`.
pub fn build_rule_with_locale(
    id: &str,
    options: &Value,
    severity: Option<Severity>,
    locale: MessageLocale,
) -> Option<Box<dyn Rule>> {
    let canonical_id = resolve_rule_id(id);
    let rule: Box<dyn Rule> = match canonical_id {
        sentence_length::ID => Box::new(SentenceLength::from_options(options)),
        max_ten::ID => Box::new(MaxTen::from_options(options)),
        max_kanji_continuous_len::ID => Box::new(MaxKanjiContinuousLen::from_options(options)),
        no_hankaku_kana::ID => Box::new(NoHankakuKana::new()),
        no_mix_dearu_desumasu::ID => Box::new(NoMixDearuDesumasu::from_options(options)),
        no_mixed_zenkaku_hankaku_alphabet::ID => {
            Box::new(NoMixedZenkakuHankakuAlphabet::with_locale(locale))
        }
        no_nfd::ID => Box::new(NoNfd::new()),
        no_zero_width_spaces::ID => Box::new(NoZeroWidthSpaces::new()),
        no_exclamation_question_mark::ID => Box::new(
            NoExclamationQuestionMark::from_options_with_locale(options, locale),
        ),
        ja_no_mixed_period::ID => Box::new(JaNoMixedPeriod::new()),
        no_todo::ID => Box::new(NoTodo::from_options(options)),
        no_doubled_joshi::ID => Box::new(NoDoubledJoshi::from_options(options)),
        no_doubled_conjunctive_particle_ga::ID => Box::new(NoDoubledConjunctiveParticleGa::new()),
        ja_no_redundant_expression::ID => Box::new(JaNoRedundantExpression::new()),
        no_dropping_the_ra::ID => Box::new(NoDroppingTheRa::new()),
        no_double_negative_ja::ID => Box::new(NoDoubleNegativeJa::new()),
        prh::ID => Box::new(Prh::from_options_with_locale(options, locale)),
        max_comma::ID => Box::new(MaxComma::from_options(options)),
        no_invalid_control_character::ID => {
            Box::new(NoInvalidControlCharacter::with_locale(locale))
        }
        no_unmatched_pair::ID => Box::new(NoUnmatchedPair::from_options(options)),
        ja_unnatural_alphabet::ID => Box::new(JaUnnaturalAlphabet::new()),
        arabic_kanji_numbers::ID => Box::new(ArabicKanjiNumbers::new()),
        no_doubled_conjunction::ID => Box::new(NoDoubledConjunction::new()),
        ja_no_successive_word::ID => Box::new(JaNoSuccessiveWord::from_options(options)),
        ja_no_weak_phrase::ID => Box::new(JaNoWeakPhrase::new()),
        ja_no_abusage::ID => Box::new(JaNoAbusage::new()),
        ja_no_space_around_parentheses::ID => Box::new(JaNoSpaceAroundParentheses::new()),
        ja_no_space_between_full_width::ID => Box::new(JaNoSpaceBetweenFullWidth::new()),
        ja_space_after_exclamation::ID => Box::new(JaSpaceAfterExclamation::new()),
        ja_space_after_question::ID => Box::new(JaSpaceAfterQuestion::new()),
        ja_space_around_code::ID => Box::new(JaSpaceAroundCode::from_options(options)),
        ja_space_around_link::ID => Box::new(JaSpaceAroundLink::from_options(options)),
        ja_space_between_half_and_full_width::ID => {
            Box::new(JaSpaceBetweenHalfAndFullWidth::from_options(options))
        }
        heading_increment::ID => Box::new(HeadingIncrement::new()),
        no_trailing_spaces::ID => Box::new(NoTrailingSpaces::new()),
        no_hard_tabs::ID => Box::new(NoHardTabs::new()),
        no_multiple_blanks::ID => Box::new(NoMultipleBlanks::new()),
        no_missing_space_at_heading::ID => Box::new(NoMissingSpaceAtHeading::new()),
        no_multiple_space_at_heading::ID => Box::new(NoMultipleSpaceAtHeading::new()),
        single_h1::ID => Box::new(SingleH1::new()),
        fenced_code_language::ID => Box::new(FencedCodeLanguage::new()),
        first_line_h1::ID => Box::new(FirstLineH1::new()),
        no_alt_text::ID => Box::new(NoAltText::new()),
        single_trailing_newline::ID => Box::new(SingleTrailingNewline::new()),
        table_column_count::ID => Box::new(TableColumnCount::new()),
        first_heading_h1::ID => Box::new(FirstHeadingH1::new()),
        heading_style::ID => Box::new(HeadingStyle::from_options(options)),
        no_missing_space_closed_heading::ID => Box::new(NoMissingSpaceClosedHeading::new()),
        no_multiple_space_closed_heading::ID => Box::new(NoMultipleSpaceClosedHeading::new()),
        headings_space::ID => Box::new(HeadingsSpace::from_options(options)),
        heading_start_left::ID => Box::new(HeadingStartLeft::new()),
        no_duplicate_heading::ID => Box::new(NoDuplicateHeading::from_options(options)),
        no_trailing_punctuation::ID => Box::new(NoTrailingPunctuation::from_options(options)),
        no_emphasis_as_heading::ID => Box::new(NoEmphasisAsHeading::from_options(options)),
        required_headings::ID => Box::new(RequiredHeadings::from_options(options)),
        no_multiple_space_blockquote::ID => {
            Box::new(NoMultipleSpaceBlockquote::from_options(options))
        }
        no_blanks_blockquote::ID => Box::new(NoBlanksBlockquote::new()),
        line_length::ID => Box::new(LineLength::from_options(options)),
        commands_show_output::ID => Box::new(CommandsShowOutput::new()),
        blanks_around_fences::ID => Box::new(BlanksAroundFences::from_options(options)),
        no_space_in_code::ID => Box::new(NoSpaceInCode::new()),
        code_block_style::ID => Box::new(CodeBlockStyle::from_options(options)),
        code_fence_style::ID => Box::new(CodeFenceStyle::from_options(options)),
        ul_style::ID => Box::new(UlStyle::from_options(options)),
        list_indent::ID => Box::new(ListIndent::new()),
        ul_indent::ID => Box::new(UlIndent::from_options(options)),
        ol_prefix::ID => Box::new(OlPrefix::from_options(options)),
        list_marker_space::ID => Box::new(ListMarkerSpace::from_options(options)),
        blanks_around_lists::ID => Box::new(BlanksAroundLists::new()),
        no_reversed_links::ID => Box::new(NoReversedLinks::new()),
        no_bare_urls::ID => Box::new(NoBareUrls::new()),
        no_space_in_emphasis::ID => Box::new(NoSpaceInEmphasis::new()),
        no_space_in_links::ID => Box::new(NoSpaceInLinks::new()),
        no_empty_links::ID => Box::new(NoEmptyLinks::new()),
        proper_names::ID => Box::new(ProperNames::from_options(options)),
        emphasis_style::ID => Box::new(EmphasisStyle::from_options(options)),
        strong_style::ID => Box::new(StrongStyle::from_options(options)),
        link_fragments::ID => Box::new(LinkFragments::from_options(options)),
        reference_links_images::ID => Box::new(ReferenceLinksImages::from_options(options)),
        link_image_reference_definitions::ID => {
            Box::new(LinkImageReferenceDefinitions::from_options(options))
        }
        link_image_style::ID => Box::new(LinkImageStyle::from_options(options)),
        no_inline_html::ID => Box::new(NoInlineHtml::from_options(options)),
        hr_style::ID => Box::new(HrStyle::from_options(options)),
        table_pipe_style::ID => Box::new(TablePipeStyle::from_options(options)),
        blanks_around_tables::ID => Box::new(BlanksAroundTables::new()),
        descriptive_link_text::ID => Box::new(DescriptiveLinkText::from_options(options)),
        table_column_style::ID => Box::new(TableColumnStyle::from_options(options)),
        ul_start_left::ID => Box::new(UlStartLeft::new()),
        _ => return None,
    };
    Some(match severity {
        Some(severity) => Box::new(SeverityOverride::new(rule, severity)),
        None => rule,
    })
}

/// Every built-in rule, default-constructed (default options, no severity override) — in
/// [`RULE_IDS`] order. The registry the engine is wired through when no config narrows it.
pub fn builtin_rules() -> Vec<Box<dyn Rule>> {
    RULE_IDS
        .iter()
        .filter_map(|id| build_rule(id, &Value::Null, None))
        .collect()
}

/// Wraps a rule so it reports at a config-overridden severity.
///
/// The engine reads a rule's effective severity from [`RuleMeta::default_severity`] (it builds
/// the rule's [`Context`] from it) and never consults `&self` for severity, so a wrapper that
/// returns a cloned meta with the severity replaced — and otherwise delegates `check`/`finish`
/// to the inner rule — is sufficient. No engine or `Rule`-trait change is needed.
struct SeverityOverride {
    inner: Box<dyn Rule>,
    meta: RuleMeta,
}

impl SeverityOverride {
    fn new(inner: Box<dyn Rule>, severity: Severity) -> Self {
        let mut meta = inner.meta().clone();
        meta.default_severity = severity;
        SeverityOverride { inner, meta }
    }
}

impl Rule for SeverityOverride {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }
    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        self.inner.check(node, cx);
    }
    fn finish<'ast>(&self, cx: &mut Context<'ast>) {
        self.inner.finish(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_and_rule_ids_agree() {
        let rules = builtin_rules();
        assert_eq!(rules.len(), RULE_IDS.len());
        for (rule, id) in rules.iter().zip(RULE_IDS) {
            assert_eq!(rule.meta().id.as_str(), *id);
        }
    }

    #[test]
    fn builtin_morphology_rules_pin_a_language() {
        // Tripwire: a rule that needs morphology must pin a language, or
        // `RegionRules::required_langs` would silently drop it from the cache fingerprint. Vacuous
        // until a morphology built-in lands (M2l's `no-doubled-joshi`), then a real guard.
        for rule in builtin_rules() {
            let meta = rule.meta();
            assert_eq!(
                meta.needs_morphology(),
                meta.required_lang().is_some(),
                "rule {} violates the morphology ⇒ pinned-language invariant",
                meta.id.as_str(),
            );
        }
    }

    #[test]
    fn rule_language_applicability_is_tagged() {
        use tzlint_ast::morphology::Lang;

        // The R5 classification. JA-only rules run only on Japanese documents and never on
        // untagged (unset-language) text; every other rule is language-neutral and runs on any
        // document, including untagged text.
        const JA_ONLY: &[&str] = &[
            "sentence-length",
            "max-ten",
            "no-hankaku-kana",
            "ja-no-mixed-period",
            "no-doubled-joshi",                     // JA via its morphology pin
            "no-mix-dearu-desumasu",                // JA via its morphology pin
            "no-doubled-conjunctive-particle-ga",   // JA via its morphology pin
            "ja-no-redundant-expression",           // JA via its morphology pin
            "no-dropping-the-ra",                   // JA via its morphology pin
            "no-double-negative-ja",                // JA via its morphology pin
            "max-kanji-continuous-len",             // JA-only (kanji runs are normal in Chinese)
            "max-comma",                            // JA-only (surface, sibling of max-ten)
            "no-unmatched-pair",                    // JA-only (surface bracket matching)
            "ja-unnatural-alphabet",                // JA-only (surface)
            "arabic-kanji-numbers",                 // JA-only (surface, JTF 2.2.2)
            "no-doubled-conjunction",               // JA via its morphology pin
            "ja-no-successive-word",                // JA via its morphology pin
            "ja-no-weak-phrase",                    // JA-only (surface weak-phrase dictionary)
            "ja-no-abusage",                        // JA-only (surface misuse dictionary)
            "ja-space-between-half-and-full-width", // JA-only (opt-in spacing)
            "ja-space-around-code",                 // JA-only (opt-in spacing)
            "ja-space-around-link",                 // JA-only (opt-in spacing)
            "ja-space-after-exclamation",           // JA-only (opt-in spacing)
            "ja-space-after-question",              // JA-only (opt-in spacing)
            "ja-no-space-between-full-width",       // JA-only (opt-in spacing)
            "ja-no-space-around-parentheses",       // JA-only (opt-in spacing)
        ];

        assert!(!JA_ONLY.contains(&"prh"), "prh must be language-neutral");
        for id in RULE_IDS {
            let meta_holder = build_rule(id, &Value::Null, None).expect("every id builds");
            let meta = meta_holder.meta();
            if JA_ONLY.contains(id) {
                assert!(meta.applies_to(Some(Lang::JA)), "{id} should apply to JA");
                assert!(
                    !meta.applies_to(Some(Lang::KO)),
                    "{id} (JA-only) should not apply to KO"
                );
                assert!(
                    !meta.applies_to(None),
                    "{id} (JA-only) should not fire on untagged text"
                );
            } else {
                assert!(
                    meta.applies_to(None),
                    "{id} (neutral) should run on untagged text"
                );
                assert!(
                    meta.applies_to(Some(Lang::JA)),
                    "{id} (neutral) should run on JA"
                );
                assert!(
                    meta.applies_to(Some(Lang::KO)),
                    "{id} (neutral) should run on KO"
                );
            }
        }
    }

    #[test]
    fn rules_construct_via_default() {
        // `Default` delegates to `new()`; exercise each so the delegation is covered.
        assert_eq!(
            SentenceLength::default().meta().id.as_str(),
            "sentence-length"
        );
        assert_eq!(MaxTen::default().meta().id.as_str(), "max-ten");
        assert_eq!(
            MaxKanjiContinuousLen::default().meta().id.as_str(),
            "max-kanji-continuous-len"
        );
        assert_eq!(
            NoHankakuKana::default().meta().id.as_str(),
            "no-hankaku-kana"
        );
        assert_eq!(
            NoMixedZenkakuHankakuAlphabet::default().meta().id.as_str(),
            "no-mixed-zenkaku-hankaku-alphabet"
        );
        assert_eq!(NoNfd::default().meta().id.as_str(), "no-nfd");
        assert_eq!(
            NoZeroWidthSpaces::default().meta().id.as_str(),
            "no-zero-width-spaces"
        );
        assert_eq!(
            NoExclamationQuestionMark::default().meta().id.as_str(),
            "no-exclamation-question-mark"
        );
        assert_eq!(
            JaNoMixedPeriod::default().meta().id.as_str(),
            "ja-no-mixed-period"
        );
        assert_eq!(NoTodo::default().meta().id.as_str(), "no-todo");
        assert_eq!(
            NoDoubledJoshi::default().meta().id.as_str(),
            "no-doubled-joshi"
        );
        assert_eq!(
            NoMixDearuDesumasu::default().meta().id.as_str(),
            "no-mix-dearu-desumasu"
        );
        assert_eq!(
            NoDoubledConjunctiveParticleGa::default().meta().id.as_str(),
            "no-doubled-conjunctive-particle-ga"
        );
        assert_eq!(
            JaNoRedundantExpression::default().meta().id.as_str(),
            "ja-no-redundant-expression"
        );
        assert_eq!(
            NoDroppingTheRa::default().meta().id.as_str(),
            "no-dropping-the-ra"
        );
        assert_eq!(
            NoDoubleNegativeJa::default().meta().id.as_str(),
            "no-double-negative-ja"
        );
        assert_eq!(Prh::default().meta().id.as_str(), "prh");
        assert_eq!(MaxComma::default().meta().id.as_str(), "max-comma");
        assert_eq!(
            NoInvalidControlCharacter::default().meta().id.as_str(),
            "no-invalid-control-character"
        );
        assert_eq!(
            NoUnmatchedPair::default().meta().id.as_str(),
            "no-unmatched-pair"
        );
        assert_eq!(
            JaUnnaturalAlphabet::default().meta().id.as_str(),
            "ja-unnatural-alphabet"
        );
        assert_eq!(
            ArabicKanjiNumbers::default().meta().id.as_str(),
            "arabic-kanji-numbers"
        );
        assert_eq!(
            NoDoubledConjunction::default().meta().id.as_str(),
            "no-doubled-conjunction"
        );
        assert_eq!(
            JaNoSuccessiveWord::default().meta().id.as_str(),
            "ja-no-successive-word"
        );
        assert_eq!(
            JaNoWeakPhrase::default().meta().id.as_str(),
            "ja-no-weak-phrase"
        );
        assert_eq!(JaNoAbusage::default().meta().id.as_str(), "ja-no-abusage");
        assert_eq!(
            HeadingIncrement::default().meta().id.as_str(),
            "heading-increment"
        );
        assert_eq!(
            NoTrailingSpaces::default().meta().id.as_str(),
            "no-trailing-spaces"
        );
        assert_eq!(NoHardTabs::default().meta().id.as_str(), "no-hard-tabs");
        assert_eq!(
            NoMultipleBlanks::default().meta().id.as_str(),
            "no-multiple-blanks"
        );
        assert_eq!(
            NoMissingSpaceAtHeading::default().meta().id.as_str(),
            "no-missing-space-at-heading"
        );
        assert_eq!(
            NoMultipleSpaceAtHeading::default().meta().id.as_str(),
            "no-multiple-space-at-heading"
        );
        assert_eq!(SingleH1::default().meta().id.as_str(), "single-h1");
        assert_eq!(
            FencedCodeLanguage::default().meta().id.as_str(),
            "fenced-code-language"
        );
        assert_eq!(FirstLineH1::default().meta().id.as_str(), "first-line-h1");
        assert_eq!(NoAltText::default().meta().id.as_str(), "no-alt-text");
        assert_eq!(
            SingleTrailingNewline::default().meta().id.as_str(),
            "single-trailing-newline"
        );
        assert_eq!(
            TableColumnCount::default().meta().id.as_str(),
            "table-column-count"
        );
        assert_eq!(
            FirstHeadingH1::default().meta().id.as_str(),
            "first-heading-h1"
        );
        assert_eq!(HeadingStyle::default().meta().id.as_str(), "heading-style");
        assert_eq!(
            NoMissingSpaceClosedHeading::default().meta().id.as_str(),
            "no-missing-space-closed-heading"
        );
        assert_eq!(
            NoMultipleSpaceClosedHeading::default().meta().id.as_str(),
            "no-multiple-space-closed-heading"
        );
        assert_eq!(
            HeadingsSpace::default().meta().id.as_str(),
            "headings-space"
        );
        assert_eq!(
            HeadingStartLeft::default().meta().id.as_str(),
            "heading-start-left"
        );
        assert_eq!(
            NoDuplicateHeading::default().meta().id.as_str(),
            "no-duplicate-heading"
        );
        assert_eq!(
            NoTrailingPunctuation::default().meta().id.as_str(),
            "no-trailing-punctuation"
        );
        assert_eq!(
            NoEmphasisAsHeading::default().meta().id.as_str(),
            "no-emphasis-as-heading"
        );
        assert_eq!(
            RequiredHeadings::default().meta().id.as_str(),
            "required-headings"
        );
        assert_eq!(
            JaSpaceBetweenHalfAndFullWidth::default().meta().id.as_str(),
            "ja-space-between-half-and-full-width"
        );
        assert_eq!(
            JaSpaceAroundCode::default().meta().id.as_str(),
            "ja-space-around-code"
        );
        assert_eq!(
            JaSpaceAroundLink::default().meta().id.as_str(),
            "ja-space-around-link"
        );
        assert_eq!(
            JaSpaceAfterExclamation::default().meta().id.as_str(),
            "ja-space-after-exclamation"
        );
        assert_eq!(
            JaSpaceAfterQuestion::default().meta().id.as_str(),
            "ja-space-after-question"
        );
        assert_eq!(
            JaNoSpaceBetweenFullWidth::default().meta().id.as_str(),
            "ja-no-space-between-full-width"
        );
        assert_eq!(
            JaNoSpaceAroundParentheses::default().meta().id.as_str(),
            "ja-no-space-around-parentheses"
        );
    }

    #[test]
    fn build_rule_routes_ja_spacing_options() {
        use crate::test_support::diagnose;

        let always = build_rule(
            "ja-space-between-half-and-full-width",
            &serde_json::json!({ "space": "always" }),
            None,
        )
        .unwrap();
        assert_eq!(diagnose(always.as_ref(), "JTF標準\n").len(), 1);

        let code = build_rule(
            "ja-space-around-code",
            &serde_json::json!({ "before": true, "after": true }),
            None,
        )
        .unwrap();
        assert_eq!(diagnose(code.as_ref(), "これは`code`おかしい\n").len(), 2);

        let link = build_rule(
            "ja-space-around-link",
            &serde_json::json!({ "before": true, "after": true }),
            None,
        )
        .unwrap();
        assert_eq!(diagnose(link.as_ref(), "これは[x](u)おかしい\n").len(), 2);
    }

    #[test]
    fn ja_spacing_rules_are_default_off() {
        for id in [
            "ja-space-between-half-and-full-width",
            "ja-space-around-code",
            "ja-space-around-link",
            "ja-space-after-exclamation",
            "ja-space-after-question",
            "ja-no-space-between-full-width",
            "ja-no-space-around-parentheses",
        ] {
            assert!(is_default_off(id), "{id} must be opt-in (default off)");
            assert!(build_rule(id, &Value::Null, None).is_some());
        }
    }

    #[test]
    fn resolve_rule_id_maps_aliases() {
        assert_eq!(resolve_rule_id("MD001"), "heading-increment");
        assert_eq!(resolve_rule_id("md001"), "heading-increment");
        assert_eq!(resolve_rule_id("MD002"), "first-heading-h1");
        assert_eq!(resolve_rule_id("MD003"), "heading-style");
        assert_eq!(resolve_rule_id("MD009"), "no-trailing-spaces");
        assert_eq!(resolve_rule_id("MD010"), "no-hard-tabs");
        assert_eq!(resolve_rule_id("MD012"), "no-multiple-blanks");
        assert_eq!(resolve_rule_id("MD018"), "no-missing-space-at-heading");
        assert_eq!(resolve_rule_id("MD019"), "no-multiple-space-at-heading");
        assert_eq!(resolve_rule_id("MD020"), "no-missing-space-closed-heading");
        assert_eq!(resolve_rule_id("MD021"), "no-multiple-space-closed-heading");
        assert_eq!(resolve_rule_id("MD022"), "headings-space");
        assert_eq!(resolve_rule_id("MD023"), "heading-start-left");
        assert_eq!(resolve_rule_id("MD024"), "no-duplicate-heading");
        assert_eq!(resolve_rule_id("MD025"), "single-h1");
        assert_eq!(resolve_rule_id("MD026"), "no-trailing-punctuation");
        assert_eq!(resolve_rule_id("MD036"), "no-emphasis-as-heading");
        assert_eq!(resolve_rule_id("MD040"), "fenced-code-language");
        assert_eq!(resolve_rule_id("MD041"), "first-line-h1");
        assert_eq!(resolve_rule_id("MD043"), "required-headings");
        assert_eq!(resolve_rule_id("MD044"), "proper-names");
        assert_eq!(resolve_rule_id("MD045"), "no-alt-text");
        assert_eq!(resolve_rule_id("MD047"), "single-trailing-newline");
        assert_eq!(resolve_rule_id("MD049"), "emphasis-style");
        assert_eq!(resolve_rule_id("MD050"), "strong-style");
        assert_eq!(resolve_rule_id("MD051"), "link-fragments");
        assert_eq!(resolve_rule_id("MD052"), "reference-links-images");
        assert_eq!(resolve_rule_id("MD053"), "link-image-reference-definitions");
        assert_eq!(resolve_rule_id("MD054"), "link-image-style");
        assert_eq!(resolve_rule_id("MD055"), "table-pipe-style");
        assert_eq!(resolve_rule_id("MD056"), "table-column-count");
        assert_eq!(resolve_rule_id("MD058"), "blanks-around-tables");
        assert_eq!(resolve_rule_id("MD059"), "descriptive-link-text");
        assert_eq!(resolve_rule_id("MD060"), "table-column-style");
        assert_eq!(resolve_rule_id("MD006"), "ul-start-left");
        assert_eq!(resolve_rule_id("MD011"), "no-reversed-links");
        assert_eq!(resolve_rule_id("MD033"), "no-inline-html");
        assert_eq!(resolve_rule_id("MD034"), "no-bare-urls");
        assert_eq!(resolve_rule_id("MD035"), "hr-style");
        assert_eq!(resolve_rule_id("MD037"), "no-space-in-emphasis");
        assert_eq!(resolve_rule_id("MD038"), "no-space-in-code");
        assert_eq!(resolve_rule_id("MD039"), "no-space-in-links");
        assert_eq!(resolve_rule_id("MD042"), "no-empty-links");
        assert_eq!(resolve_rule_id("prh"), "prh");
        assert_eq!(resolve_rule_id("PRH"), "prh");
        assert_eq!(resolve_rule_id("ja-prh"), "prh");
        assert_eq!(resolve_rule_id("unknown-rule"), "unknown-rule");
    }

    #[test]
    fn prh_aliases_resolve_and_build_the_canonical_rule() {
        assert_eq!(resolve_rule_id("prh"), "prh");
        assert_eq!(resolve_rule_id("ja-prh"), "prh");
        assert_eq!(resolve_rule_id("PRH"), "prh");
        let rule = build_rule("ja-prh", &Value::Null, None).expect("ja-prh alias builds");
        assert_eq!(rule.meta().id.as_str(), "prh");
        let rule = build_rule("prh", &Value::Null, None).expect("prh builds");
        assert_eq!(rule.meta().id.as_str(), "prh");
    }

    #[test]
    fn presets_only_reference_built_in_rule_ids() {
        // tzlint_core's presets reference rule ids as plain strings (no dependency on this
        // crate). This cross-crate guard (tzlint_core is a dev-dependency here) catches a
        // preset that points at a renamed/typo'd or not-yet-implemented rule id.
        use std::collections::BTreeSet;

        use tzlint_core::{Config, Preset, resolve};

        let known: BTreeSet<&str> = RULE_IDS.iter().copied().collect();
        for preset in [Preset::JaBasic, Preset::JaTechnicalWriting] {
            let resolved = resolve(Some(preset), Config::default());
            for id in resolved.rules.keys() {
                assert!(
                    known.contains(id.as_str()),
                    "preset {} references unknown rule id {:?}",
                    preset.id(),
                    id.as_str()
                );
            }
        }
    }

    #[test]
    fn build_rule_covers_every_id_and_rejects_unknown() {
        for id in RULE_IDS {
            let rule = build_rule(id, &Value::Null, None)
                .unwrap_or_else(|| panic!("build_rule has no arm for {id}"));
            assert_eq!(rule.meta().id.as_str(), *id);
        }
        assert!(build_rule("definitely-not-a-rule", &Value::Null, None).is_none());
    }

    #[test]
    fn build_rule_with_locale_localizes_neutral_rules() {
        use crate::test_support::diagnose;
        let prh = build_rule_with_locale(
            "prh",
            &serde_json::json!({ "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }] }),
            None,
            MessageLocale::En,
        )
        .unwrap();
        assert_eq!(prh.meta().id.as_str(), "prh");
        assert_eq!(
            diagnose(prh.as_ref(), "Javascript\n")[0].message,
            "Terminology: use \"JavaScript\" instead of \"Javascript\"."
        );
        let exclaim = build_rule_with_locale(
            "no-exclamation-question-mark",
            &Value::Null,
            None,
            MessageLocale::En,
        )
        .unwrap();
        assert_eq!(
            diagnose(exclaim.as_ref(), "!\n")[0].message,
            "Avoid using \"!\" in technical writing."
        );
        let control = build_rule_with_locale(
            "no-invalid-control-character",
            &Value::Null,
            None,
            MessageLocale::En,
        )
        .unwrap();
        assert_eq!(
            diagnose(control.as_ref(), "a\u{0000}b\n")[0].message,
            "Invalid control character U+0000 found."
        );
        let mixed = build_rule_with_locale(
            "no-mixed-zenkaku-hankaku-alphabet",
            &Value::Null,
            None,
            MessageLocale::En,
        )
        .unwrap();
        assert_eq!(
            diagnose(mixed.as_ref(), "AＢC\n")[0].message,
            "Mixed half-width and full-width Latin letters; standardize on half-width Latin letters (the majority in this document)."
        );
        // The default `build_rule` keeps Japanese messages.
        let default_prh = build_rule(
            "ja-prh",
            &serde_json::json!({ "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }] }),
            None,
        )
        .unwrap();
        assert_eq!(
            diagnose(default_prh.as_ref(), "Javascript\n")[0].message,
            "表記ゆれ: 「Javascript」は「JavaScript」に統一してください。"
        );
    }

    #[test]
    fn build_rule_applies_severity_override_preserving_kinds() {
        let error = build_rule("max-ten", &Value::Null, Some(Severity::Error)).unwrap();
        let hint = build_rule("max-ten", &Value::Null, Some(Severity::Hint)).unwrap();
        assert_eq!(error.meta().default_severity, Severity::Error);
        assert_eq!(hint.meta().default_severity, Severity::Hint);
        // The wrapper preserves the inner rule's id and node-kind scheduling.
        let plain = build_rule("max-ten", &Value::Null, None).unwrap();
        assert_eq!(error.meta().id, plain.meta().id);
        assert_eq!(error.meta().node_kinds, plain.meta().node_kinds);
    }

    #[test]
    fn build_rule_routes_options_to_the_rule() {
        use crate::test_support::diagnose;
        // `max-ten` flags a sentence whose `、` count exceeds `max`; routing `max` proves options
        // reach the constructed rule. One `、` is over `max:0` but under `max:9`.
        let src = "これは、テストです。\n";
        let strict = build_rule("max-ten", &serde_json::json!({ "max": 0 }), None).unwrap();
        let lenient = build_rule("max-ten", &serde_json::json!({ "max": 9 }), None).unwrap();
        assert!(
            !diagnose(strict.as_ref(), src).is_empty(),
            "max:0 should flag the comma"
        );
        assert!(
            diagnose(lenient.as_ref(), src).is_empty(),
            "max:9 should not flag a single comma"
        );
    }

    #[test]
    fn build_rule_routes_md027_options() {
        use crate::test_support::diagnose;
        let rule = build_rule(
            "no-multiple-space-blockquote",
            &serde_json::json!({ "list_items": false }),
            None,
        )
        .unwrap();
        assert!(diagnose(rule.as_ref(), ">  - item\n").is_empty());
        assert_eq!(diagnose(rule.as_ref(), ">  text\n").len(), 1);
    }

    #[test]
    fn rule_ids_are_unique_and_kebab_case() {
        let mut seen = std::collections::BTreeSet::new();
        for id in RULE_IDS {
            assert!(seen.insert(*id), "duplicate rule id {id}");
            assert!(
                id.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "rule id {id} is not kebab-case"
            );
        }
    }

    #[test]
    fn rule_meta_default_enabled_matches_is_default_off() {
        for &id in RULE_IDS {
            let rule = build_rule(id, &serde_json::Value::Null, None).unwrap();
            assert_eq!(
                rule.meta().is_default_enabled(),
                !is_default_off(id),
                "RuleMeta::is_default_enabled() disagrees with is_default_off() for {id}"
            );
        }
    }
}
