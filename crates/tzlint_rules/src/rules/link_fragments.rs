//! `link-fragments` (MD051) — flag links whose `#fragment` does not match any heading, HTML
//! anchor, `#top` or line-fragment in the document.
//!
//! Mirrors markdownlint: fragments are derived from headings via GitHub's slug algorithm
//! (with `-1`/`-2` suffixes for duplicates), explicit `{#anchor}` tokens in headings, and
//! `id`/`<a name>` attributes in HTML. Link and reference-definition destinations starting
//! with `#` are checked against them; a case-insensitive match is reported as a case fix
//! (unless `ignore_case`), and `ignored_pattern` exempts matching fragments.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{
    LineMap, collect_definitions_cx, definition_destination, encode_uri_component,
    github_heading_fragment, html_tags, is_line_fragment, nodes_in_document_order,
    nodes_of_kind_cx, parse_inline_link, parse_reference,
};

/// The rule id.
pub const ID: &str = "link-fragments";

/// Flags link fragments that do not resolve to a heading or anchor in the document.
pub struct LinkFragments {
    meta: RuleMeta,
    ignore_case: bool,
    ignored_pattern: Option<regex_lite::Regex>,
}

impl LinkFragments {
    /// Construct the rule with default options.
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`ignore_case`, `ignored_pattern`).
    pub fn from_options(options: &Value) -> Self {
        let ignore_case = options
            .get("ignore_case")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // A malformed pattern degrades to "never matches" rather than panicking (library
        // code must not panic); markdownlint would surface a config error instead.
        let ignored_pattern = options
            .get("ignored_pattern")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .and_then(|s| regex_lite::Regex::new(s).ok());
        LinkFragments {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            ignore_case,
            ignored_pattern,
        }
    }
}

impl Default for LinkFragments {
    fn default() -> Self {
        Self::new()
    }
}

/// The value of an HTML attribute (`id`/`name`) in a tag's attribute section, or `None`.
/// The attribute name matches ASCII case-insensitively, but the returned value keeps its
/// original case; text inside quoted attribute values is never taken for an attribute name
/// (markdownlint requires whitespace before the name).
fn find_attr(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let is_ws = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r');
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while let Some(&byte) = bytes.get(i) {
        match quote {
            Some(q) if byte == q => {
                quote = None;
                i += 1;
            }
            Some(_) => i += 1,
            None if byte == b'"' || byte == b'\'' => {
                quote = Some(byte);
                i += 1;
            }
            None => {
                let preceded_by_ws = i == 0 || bytes.get(i - 1).is_some_and(|&prev| is_ws(prev));
                if preceded_by_ws
                    && bytes
                        .get(i..i + name.len())
                        .is_some_and(|slice| slice.eq_ignore_ascii_case(name.as_bytes()))
                {
                    let mut j = i + name.len();
                    while bytes.get(j).is_some_and(|&b| is_ws(b)) {
                        j += 1;
                    }
                    if bytes.get(j) == Some(&b'=') {
                        j += 1;
                        while bytes.get(j).is_some_and(|&b| is_ws(b)) {
                            j += 1;
                        }
                        let Some(&quote_byte) = bytes.get(j) else {
                            return Some(String::new());
                        };
                        if quote_byte == b'"' || quote_byte == b'\'' {
                            let value_start = j + 1;
                            let mut k = value_start;
                            while k < bytes.len() && bytes.get(k) != Some(&quote_byte) {
                                k += 1;
                            }
                            return Some(attrs.get(value_start..k).unwrap_or("").to_string());
                        }
                        let value_start = j;
                        let mut k = value_start;
                        while bytes.get(k).is_some_and(|&b| !is_ws(b) && b != b'>') {
                            k += 1;
                        }
                        return Some(attrs.get(value_start..k).unwrap_or("").to_string());
                    }
                }
                i += 1;
            }
        }
    }
    None
}

/// Register `key` in `keys` (registration order) and `used` (collision checks), once.
fn register_key(keys: &mut Vec<String>, used: &mut std::collections::HashSet<String>, key: String) {
    if used.insert(key.clone()) {
        keys.push(key);
    }
}

/// The rendered (display) text of a heading: the concatenation of its TEXT descendants, so
/// link destinations and HTML attributes never leak into the GitHub slug.
fn heading_display_text(heading: NodeRef<'_>) -> String {
    nodes_in_document_order(heading)
        .into_iter()
        .filter(|n| n.kind() == NodeKind::TEXT)
        .map(|n| n.text())
        .collect()
}

/// Percent-decode `%XX` escapes in a link fragment (invalid sequences stay literal).
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).and_then(|&b| (b as char).to_digit(16)),
                bytes.get(i + 2).and_then(|&b| (b as char).to_digit(16)),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(byte);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `id`/`name` anchors of every opening HTML tag in `text`, as `#value` fragments.
fn html_anchor_fragments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (name, close, start, end) in html_tags(text) {
        if close {
            continue;
        }
        let Some(tag) = text.get(start..end) else {
            continue;
        };
        let Some(attrs) = tag.get(name.len() + 1..) else {
            continue;
        };
        if let Some(value) = find_attr(attrs, "id")
            && !value.is_empty()
        {
            out.push(format!("#{value}"));
        }
        if name == "a"
            && let Some(value) = find_attr(attrs, "name")
            && !value.is_empty()
        {
            out.push(format!("#{value}"));
        }
    }
    out
}

/// Explicit `{#anchor}` tokens inside a heading's text (DocFX-style custom anchors).
fn custom_anchors(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = text.get(pos..).and_then(|tail| tail.find('{')) {
        let start = pos + rel;
        let Some(rest) = text.get(start + 1..) else {
            break;
        };
        let Some(body) = rest.strip_prefix('#') else {
            pos = start + 1;
            continue;
        };
        let take = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        let name: String = body.chars().take_while(|&c| take(c)).collect();
        if name.is_empty() {
            pos = start + 1;
            continue;
        }
        let after_name = body.get(name.len()..).unwrap_or("");
        let consumed = body.len() - after_name.len();
        if after_name.starts_with('}') {
            out.push(format!("#{name}"));
            pos = start + 1 + consumed + 1;
        } else {
            pos = start + 1;
        }
    }
    out
}

impl Rule for LinkFragments {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let map = LineMap::from_context(root, cx);
        let definitions = collect_definitions_cx(root, &map, cx);

        // Registered fragments (keys), in registration order for the case-insensitive lookup.
        // `used` holds every registered key so generated slugs can avoid collisions with
        // any existing slug, not just duplicates of the same base.
        let mut keys: Vec<String> = vec!["#top".to_string()];
        let mut used: std::collections::HashSet<String> = keys.iter().cloned().collect();

        // Heading fragments (GitHub slug, with `-n` suffixes for duplicates).
        for heading in nodes_of_kind_cx(root, NodeKind::HEADING, cx) {
            let fragment = format!(
                "#{}",
                github_heading_fragment(&heading_display_text(heading))
            );
            if fragment != "#" {
                let mut candidate = fragment.clone();
                let mut suffix = 0u32;
                while used.contains(&candidate) {
                    suffix += 1;
                    candidate = format!("{fragment}-{suffix}");
                }
                register_key(&mut keys, &mut used, candidate);
            }
            for anchor in custom_anchors(heading.text()) {
                register_key(&mut keys, &mut used, anchor);
            }
        }
        // HTML id/name anchors.
        for html in nodes_of_kind_cx(root, NodeKind::HTML, cx) {
            for anchor in html_anchor_fragments(html.text()) {
                register_key(&mut keys, &mut used, anchor);
            }
        }

        // Destinations to check: inline links, reference links (resolved via definitions)
        // and reference definitions themselves.
        let mut destinations: Vec<(tzlint_ast::Span, String)> = Vec::new();
        for link in nodes_of_kind_cx(root, NodeKind::LINK, cx) {
            if let Some((_label, dest)) = parse_inline_link(link.text()) {
                destinations.push((link.span(), dest));
            }
        }
        for node in nodes_of_kind_cx(root, NodeKind::LINK_REFERENCE, cx) {
            if let Some((label, _kind)) = parse_reference(node.text()) {
                let key = crate::md_util::normalize_label(&label);
                if let Some(dest) = definitions
                    .iter()
                    .find(|d| d.label == key)
                    .map(|d| d.destination.clone())
                {
                    destinations.push((node.span(), dest));
                }
            }
        }
        for def in nodes_of_kind_cx(root, NodeKind::DEFINITION, cx) {
            if let Some(dest) = definition_destination(def.text()) {
                destinations.push((def.span(), dest));
            }
        }

        for (span, dest) in destinations {
            let Some(frag) = dest.strip_prefix('#') else {
                continue;
            };
            if frag.is_empty() {
                continue;
            }
            // Strip any title (`#frag "title"`).
            let frag = frag.split(['"', '\'']).next().unwrap_or("").trim();
            if frag.is_empty() {
                continue;
            }
            // Decode any existing percent-encoding before normalizing, so `#he%61ding`
            // matches the `#heading` key instead of being re-encoded to `#he%2561ding`.
            let decoded = percent_decode(frag);
            let frag = decoded.as_str();
            let encoded = format!("#{}", encode_uri_component(frag));
            if keys.contains(&encoded) || is_line_fragment(&format!("#{frag}")) {
                continue;
            }
            if let Some(re) = &self.ignored_pattern
                && re.is_match(frag)
            {
                continue;
            }
            // A case-insensitive match is a case error (unless ignored); anything else is
            // an unknown fragment.
            let dest_lower = format!("#{frag}").to_lowercase();
            let mixed = keys.iter().find(|k| k.to_lowercase() == dest_lower);
            match mixed {
                Some(key) if !self.ignore_case && *key != format!("#{frag}") => {
                    cx.report(span, format!("Expected: {key}; Actual: #{frag}"));
                }
                Some(_) => {} // ignore_case: a matching-but-differently-cased fragment is fine
                None => {
                    cx.report(span, format!("Link fragment is not defined: `#{frag}`."));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_fragment_passes() {
        let input = "# Heading\n\n[text](#heading)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn top_fragment_passes() {
        let input = "[text](#top)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn unknown_fragment_flagged() {
        let input = "# Heading\n\n[text](#missing)\n";
        let diags = diagnose(&LinkFragments::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn case_mismatch_flagged_with_fix_detail() {
        // The heading's GitHub slug is `#my-heading`; the mixed-case destination differs.
        let input = "# My Heading\n\n[text](#My-Heading)\n";
        let diags = diagnose(&LinkFragments::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("#my-heading"));
    }

    #[test]
    fn ignore_case_accepts_case_mismatch() {
        let rule = LinkFragments::from_options(&serde_json::json!({ "ignore_case": true }));
        let input = "# My Heading\n\n[text](#My-Heading)\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn html_anchor_is_valid_target() {
        let input = "<div id=\"foo\"></div>\n\n[text](#foo)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn line_fragment_is_valid() {
        let input = "[text](#L10)\n\n[text](#L10C5-L20C7)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn reference_and_definition_destinations_checked() {
        // markdownlint checks both the link's resolved destination and the definition's own
        // destination, so an undefined fragment reports twice.
        let input = "[text][ref]\n\n[ref]: #missing\n";
        let diags = diagnose(&LinkFragments::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn definition_destination_checked() {
        let input = "# Heading\n\n[ref]: #nope\n";
        let diags = diagnose(&LinkFragments::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn duplicate_headings_get_suffixed_fragments() {
        let input = "# Same\n\n## Same\n\n# Same\n\n[text](#same-1)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn html_id_value_case_is_preserved() {
        assert!(
            diagnose(
                &LinkFragments::new(),
                "<div id=\"Target\"></div>\n\n[x](#Target)\n"
            )
            .is_empty()
        );
        let diags = diagnose(
            &LinkFragments::new(),
            "<div id=\"Target\"></div>\n\n[x](#target)\n",
        );
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("#Target"));
    }

    #[test]
    fn quoted_gt_does_not_truncate_the_tag() {
        let input = "<a title=\">\" id=\"target\"></a>\n\n[x](#target)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn quoted_attribute_text_is_not_an_anchor() {
        let input = "<div title=\" id='fake'\"></div>\n\n[x](#fake)\n";
        assert_eq!(diagnose(&LinkFragments::new(), input).len(), 1);
    }

    #[test]
    fn heading_slug_uses_display_text() {
        let input = "# [Guide](guide.md)\n\n[x](#guide)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn generated_slugs_do_not_collide() {
        let input = "# Foo\n\n# Foo\n\n# Foo-1\n\n[x](#foo-1-1)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
        let input2 = "# Foo\n\n# Foo\n\n# Foo-1\n\n[x](#foo-1)\n";
        assert!(diagnose(&LinkFragments::new(), input2).is_empty());
    }

    #[test]
    fn percent_encoded_fragment_is_decoded() {
        let input = "# Heading\n\n[x](#he%61ding)\n";
        assert!(diagnose(&LinkFragments::new(), input).is_empty());
    }

    #[test]
    fn angle_bracket_destination_is_checked() {
        let input = "# Heading\n\n[x](<#missing>)\n";
        assert_eq!(diagnose(&LinkFragments::new(), input).len(), 1);
    }

    #[test]
    fn ignored_pattern_exempts_fragments() {
        let rule = LinkFragments::from_options(&serde_json::json!({ "ignored_pattern": "^TODO" }));
        let input = "[text](#TODO-1)\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
