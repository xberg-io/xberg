use super::analysis::TextAnalyzer;
use crate::text::token_reduction::sentences::{join_sentences, split_sentences, without_terminator};

/// Handles sentence selection and filtering based on importance scoring.
pub struct SentenceSelector;

impl SentenceSelector {
    /// Applies sentence selection to keep only the most important sentences.
    pub(crate) fn apply_sentence_selection(text: &str) -> String {
        let sentences = split_sentences(text);

        if sentences.len() <= 2 {
            return text.to_string();
        }

        let mut scored_sentences: Vec<(usize, f32, &str)> = sentences
            .iter()
            .enumerate()
            .map(|(i, sentence)| {
                let score = TextAnalyzer::score_sentence_importance(without_terminator(sentence), i, sentences.len());
                (i, score, *sentence)
            })
            .collect();

        scored_sentences.sort_by(|a, b| b.1.total_cmp(&a.1));

        let keep_count = ((sentences.len() as f32 * 0.4).ceil() as usize).max(1);
        let mut selected_indices: Vec<usize> = scored_sentences[..keep_count].iter().map(|(i, _, _)| *i).collect();

        selected_indices.sort();

        let selected_sentences: Vec<&str> = selected_indices
            .iter()
            .filter_map(|&i| sentences.get(i))
            .copied()
            .collect();

        if selected_sentences.is_empty() {
            text.to_string()
        } else {
            join_sentences(&selected_sentences)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sentence_selection() {
        let input = "First sentence here. Second sentence with more words. Third one. Fourth sentence is even longer than the others.";
        let result = SentenceSelector::apply_sentence_selection(input);

        assert!(result.len() < input.len());
        assert!(result.split(". ").count() < 4);
    }

    #[test]
    fn should_keep_whole_sentences_with_their_punctuation() {
        let input = "The dose is 2.5 mg for version 1.2.3! Yes? No.";

        let result = SentenceSelector::apply_sentence_selection(input);

        assert_eq!(result, "The dose is 2.5 mg for version 1.2.3! No.");
    }

    #[test]
    fn test_sentence_selection_short_text() {
        let input = "Only one sentence.";
        let result = SentenceSelector::apply_sentence_selection(input);
        assert_eq!(result, input);
    }
}
