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
    LineMap, collect_definitions, definition_destination, encode_uri_component,
    github_heading_fragment, heading_inner_text, html_tags, is_line_fragment, nodes_of_kind,
    parse_inline_link, parse_reference,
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
fn find_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(name) {
        let i = pos + rel;
        // markdownlint requires whitespace before the attribute name (`\sid`).
        let preceded_by_ws = i == 0 || lower[..i].chars().last().is_some_and(char::is_whitespace);
        if preceded_by_ws {
            let after = lower[i + name.len()..].trim_start();
            if let Some(rest) = after.strip_prefix('=') {
                let rest = rest.trim_start();
                let value = if let Some(rest) = rest.strip_prefix('"') {
                    rest.split('"').next().unwrap_or("")
                } else if let Some(rest) = rest.strip_prefix('\'') {
                    rest.split('\'').next().unwrap_or("")
                } else {
                    let end = rest
                        .find(|c: char| c.is_whitespace() || c == '>')
                        .unwrap_or(rest.len());
                    &rest[..end]
                };
                return Some(value.to_string());
            }
        }
        pos = i + name.len();
    }
    None
}

/// `id`/`name` anchors of every opening HTML tag in `text`, as `#value` fragments.
fn html_anchor_fragments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (name, close, start, end) in html_tags(text) {
        if close {
            continue;
        }
        let tag = &text[start..end];
        let attrs = &tag[name.len() + 1..];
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
    while let Some(rel) = text[pos..].find('{') {
        let start = pos + rel;
        let rest = &text[start + 1..];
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
        let consumed = body.len() - body[name.len()..].len();
        if body[name.len()..].starts_with('}') {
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
        let text = root.text();
        let map = LineMap::new(text);
        let definitions = collect_definitions(root, &map);

        // Registered fragments (keys), in registration order for the case-insensitive lookup.
        let mut keys: Vec<String> = vec!["#top".to_string()];
        let mut counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        let mut register = |key: String| {
            if !keys.contains(&key) {
                keys.push(key);
            }
        };

        // Heading fragments (GitHub slug, with `-n` suffixes for duplicates).
        for heading in nodes_of_kind(root, NodeKind::HEADING) {
            let fragment = format!(
                "#{}",
                github_heading_fragment(&heading_inner_text(heading.text()))
            );
            if fragment != "#" {
                let count = counts.get(&fragment).copied().unwrap_or(0);
                if count > 0 {
                    register(format!("{fragment}-{count}"));
                }
                counts.insert(fragment.clone(), count + 1);
                register(fragment);
            }
            for anchor in custom_anchors(heading.text()) {
                register(anchor);
            }
        }
        // HTML id/name anchors.
        for html in nodes_of_kind(root, NodeKind::HTML) {
            for anchor in html_anchor_fragments(html.text()) {
                register(anchor);
            }
        }

        // Destinations to check: inline links, reference links (resolved via definitions)
        // and reference definitions themselves.
        let mut destinations: Vec<(tzlint_ast::Span, String)> = Vec::new();
        for link in nodes_of_kind(root, NodeKind::LINK) {
            if let Some((_label, dest)) = parse_inline_link(link.text()) {
                destinations.push((link.span(), dest));
            }
        }
        for node in nodes_of_kind(root, NodeKind::LINK_REFERENCE) {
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
        for def in nodes_of_kind(root, NodeKind::DEFINITION) {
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
    fn ignored_pattern_exempts_fragments() {
        let rule = LinkFragments::from_options(&serde_json::json!({ "ignored_pattern": "^TODO" }));
        let input = "[text](#TODO-1)\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
