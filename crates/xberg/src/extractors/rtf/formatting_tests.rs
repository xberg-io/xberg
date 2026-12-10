use super::*;

mod dense {

    fn dense_collapse(joined: &str) -> (String, Vec<(usize, usize)>) {
        let mut result = String::with_capacity(joined.len());
        let mut mapping2: Vec<(usize, usize)> = Vec::new();
        let mut last_was_space = false;
        let mut joined_byte = 0usize;
        let mut result_byte = 0usize;
        for ch in joined.chars() {
            if ch == '\n' {
                mapping2.push((joined_byte, result_byte));
                result.push('\n');
                joined_byte += 1;
                result_byte += 1;
                last_was_space = false;
            } else if ch == ' ' || ch == '\t' {
                if !last_was_space {
                    mapping2.push((joined_byte, result_byte));
                    result.push(' ');
                    result_byte += 1;
                    last_was_space = true;
                }
                joined_byte += ch.len_utf8();
            } else {
                mapping2.push((joined_byte, result_byte));
                result.push(ch);
                joined_byte += ch.len_utf8();
                result_byte += ch.len_utf8();
                last_was_space = false;
            }
        }
        mapping2.push((joined_byte, result_byte));
        (result, mapping2)
    }

    fn dense_strip(trimmed_owned: &str) -> (String, Vec<(usize, usize)>) {
        let chars_vec: Vec<char> = trimmed_owned.chars().collect();
        let mut cleaned = String::with_capacity(trimmed_owned.len());
        let mut mapping3: Vec<(usize, usize)> = Vec::new();
        let mut trimmed_byte = 0usize;
        let mut cleaned_byte = 0usize;
        let mut ci = 0;
        while ci < chars_vec.len() {
            let skip = if chars_vec[ci] == ' '
                && ci + 1 < chars_vec.len()
                && matches!(chars_vec[ci + 1], '.' | ',' | ';' | ':' | '!' | '?' | '|')
                && (ci == 0 || chars_vec[ci - 1] != ' ')
            {
                true
            } else {
                chars_vec[ci] == ' ' && ci > 0 && chars_vec[ci - 1] == '|'
            };
            if skip {
                trimmed_byte += chars_vec[ci].len_utf8();
                ci += 1;
                continue;
            }
            mapping3.push((trimmed_byte, cleaned_byte));
            cleaned.push(chars_vec[ci]);
            trimmed_byte += chars_vec[ci].len_utf8();
            cleaned_byte += chars_vec[ci].len_utf8();
            ci += 1;
        }
        mapping3.push((trimmed_byte, cleaned_byte));
        (cleaned, mapping3)
    }

    fn dense_compose(
        mapping: &[(usize, usize)],
        mapping2: &[(usize, usize)],
        mapping3: &[(usize, usize)],
        trim_start: usize,
    ) -> Vec<(usize, usize)> {
        let mut final_mapping: Vec<(usize, usize)> = Vec::new();
        for &(s_off, joined_off) in mapping {
            let result_off = super::apply_mapping(mapping2, joined_off);
            if result_off < trim_start {
                final_mapping.push((s_off, 0));
                continue;
            }
            let trimmed_off = result_off - trim_start;
            let cleaned_off = super::apply_mapping(mapping3, trimmed_off);
            final_mapping.push((s_off, cleaned_off));
        }
        final_mapping
    }

    pub(super) fn dense_normalize(s: &str) -> (String, Vec<(usize, usize)>) {
        let kept_lines = super::collect_kept_lines(s);
        let (joined, mapping) = super::join_kept_lines(s, &kept_lines);
        let (result, mapping2) = dense_collapse(&joined);

        let trimmed_result = result.trim();
        let trim_start = result.len() - result.trim_start().len();
        let trimmed_owned = trimmed_result.to_string();

        let (cleaned, mapping3) = dense_strip(&trimmed_owned);

        let final_mapping = dense_compose(&mapping, &mapping2, &mapping3, trim_start);

        (cleaned, final_mapping)
    }
}

const SAMPLES: &[&str] = &[
    "",
    "plain",
    "  leading and   trailing  \n\n\n next\t\tline  ",
    "word , comma ; semi : colon !bang ?q | pipe | x",
    "naïve   café ,  日本語   テキスト \n\n  second \n\n\n third  .",
    "a  \n \n \n b | c ,d",
    "\n\n\n",
    "   ",
    "x |  y  .  ",
];

#[test]
fn sparse_mapping_agrees_with_the_dense_one_at_every_offset() {
    for sample in SAMPLES {
        let (text, sparse) = normalize_whitespace_with_mapping(sample);
        let (dense_text, dense_map) = dense::dense_normalize(sample);
        assert_eq!(text, dense_text, "text for {sample:?}");
        for offset in 0..=sample.len() + 3 {
            assert_eq!(
                map_offset(&sparse, offset),
                map_offset(&dense_map, offset),
                "offset {offset} of {sample:?}"
            );
        }
    }
}

#[test]
fn mapping_records_entries_only_where_the_offset_changes() {
    let text = "a".repeat(10_000);
    let (_, mapping) = normalize_whitespace_with_mapping(&text);
    assert!(mapping.len() <= 3, "{} entries", mapping.len());
}
