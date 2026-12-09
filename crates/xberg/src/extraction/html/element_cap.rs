//! `security_limits.max_html_elements`, checked before an HTML DOM is built (#3918).

use crate::extractors::security::{SecurityError, SecurityLimits};

/// Count the markup tags in `html`: each `<` immediately followed by an ASCII letter, `!`, `?`
/// or `/`, so start tags, end tags, comments, declarations and processing instructions all count.
///
/// One linear pass over the bytes that allocates nothing and builds no DOM, so it can run before
/// conversion. The count is approximate: tag-shaped text inside comments, CDATA, `<script>` and
/// `<style>` is counted too, and elements a parser implies without a tag, such as `<body>`, are
/// not.
pub(crate) fn count_html_tags(html: &str) -> usize {
    let bytes = html.as_bytes();
    memchr::memchr_iter(b'<', bytes)
        .filter(|&at| {
            bytes
                .get(at + 1)
                .is_some_and(|&next| next.is_ascii_alphabetic() || matches!(next, b'!' | b'?' | b'/'))
        })
        .count()
}

/// A `max_html_elements` budget shared by every HTML document of one input, so a container
/// such as an EPUB is bounded in total rather than per member.
#[derive(Debug, Clone)]
pub(crate) struct HtmlElementCap {
    max: usize,
    seen: usize,
}

impl HtmlElementCap {
    pub(crate) fn new(limits: &SecurityLimits) -> Self {
        Self {
            max: limits.max_html_elements,
            seen: 0,
        }
    }

    /// Add the tags of `html` to the running total, failing once it exceeds the cap.
    pub(crate) fn charge(&mut self, html: &str) -> Result<(), SecurityError> {
        self.seen = self.seen.saturating_add(count_html_tags(html));
        if self.seen > self.max {
            return Err(SecurityError::TooManyHtmlElements {
                count: self.seen,
                max: self.max,
            });
        }
        Ok(())
    }
}

/// Reject a single HTML document whose tag count exceeds `limits.max_html_elements`.
pub(crate) fn enforce_html_element_cap(html: &str, limits: &SecurityLimits) -> Result<(), SecurityError> {
    HtmlElementCap::new(limits).charge(html)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(max_html_elements: usize) -> SecurityLimits {
        SecurityLimits {
            max_html_elements,
            ..SecurityLimits::default()
        }
    }

    #[test]
    fn counts_start_end_comment_declaration_and_instruction_tags() {
        assert_eq!(count_html_tags(""), 0);
        assert_eq!(count_html_tags("plain text"), 0);
        assert_eq!(count_html_tags("<p>a</p><br/><IMG src=x>"), 4);
        assert_eq!(count_html_tags("<!DOCTYPE html><!-- c --><?xml?>"), 3);
        assert_eq!(count_html_tags("a < b < 3 <"), 0, "a bare `<` is not a tag");
        assert_eq!(
            count_html_tags("<script>if (a<b) {}</script>"),
            3,
            "tag-shaped text inside script is counted, so the count errs high"
        );
    }

    #[test]
    fn a_comment_or_end_tag_bomb_is_counted() {
        assert_eq!(count_html_tags(&"<!---->".repeat(1000)), 1000);
        assert_eq!(count_html_tags(&"</p>".repeat(1000)), 1000);
    }

    #[test]
    fn enforce_allows_the_cap_and_rejects_past_it() {
        assert!(enforce_html_element_cap("<p>a</p>", &limits(2)).is_ok());
        assert!(matches!(
            enforce_html_element_cap("<p>a</p><br>", &limits(2)),
            Err(SecurityError::TooManyHtmlElements { count: 3, max: 2 })
        ));
    }

    #[test]
    fn the_cap_is_cumulative_across_documents() {
        let mut cap = HtmlElementCap::new(&limits(5));
        cap.charge("<p>a</p>").expect("2 of 5");
        cap.charge("<p>b</p>").expect("4 of 5");
        assert!(matches!(
            cap.charge("<p>c</p>"),
            Err(SecurityError::TooManyHtmlElements { count: 6, max: 5 })
        ));
    }
}
