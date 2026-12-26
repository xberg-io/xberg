use std::collections::HashMap;

use ndarray::Array2;

use crate::config::{MAX_TOKENS_PER_SEQUENCE, MAX_WORDS_PER_SEQUENCE};
use crate::splitter::Splitter;
use crate::tokenizer::Tokenizer;
use crate::{GlinerError, Result, TextInput, Token};

#[derive(Debug)]
pub(crate) struct Prompt {
    pub(crate) tokens: Vec<String>,
    entities_length: usize,
}

impl Prompt {
    fn new(tokens: Vec<String>, entities_length: usize) -> Self {
        Self {
            tokens,
            entities_length,
        }
    }
}

pub(crate) struct TokenizedInput {
    tokens: Vec<Vec<Token>>,
    texts: Vec<String>,
    entities: Vec<String>,
}

impl TokenizedInput {
    pub(crate) fn from(input: TextInput, splitter: &impl Splitter, max_length: Option<usize>) -> Result<Self> {
        let limit = max_length.unwrap_or(MAX_WORDS_PER_SEQUENCE);
        let tokens = input
            .texts
            .iter()
            .map(|text| splitter.split(text, Some(limit)))
            .collect::<Result<Vec<_>>>()?;
        if let Some(index) = tokens.iter().position(|tokens| tokens.len() > MAX_WORDS_PER_SEQUENCE) {
            return Err(GlinerError::InvalidInput(format!(
                "texts[{index}] exceeds the {MAX_WORDS_PER_SEQUENCE} word limit"
            )));
        }
        Ok(Self {
            tokens,
            texts: input.texts,
            entities: input.entities,
        })
    }
}

pub(crate) struct PromptInput {
    pub(crate) texts: Vec<String>,
    pub(crate) tokens: Vec<Vec<Token>>,
    pub(crate) entities: Vec<String>,
    pub(crate) text_lengths: Vec<usize>,
    pub(crate) num_words: usize,
    pub(crate) prompts: Vec<Prompt>,
}

impl PromptInput {
    pub(crate) fn from(input: TokenizedInput) -> Self {
        let entities_prompt = Self::entities_prompt(&input.entities);
        let mut text_lengths = Vec::with_capacity(input.tokens.len());
        let mut num_words = 0usize;
        let mut prompts = Vec::with_capacity(input.tokens.len());

        for tokens in &input.tokens {
            let mut prompt = Vec::with_capacity(entities_prompt.len() + tokens.len());
            prompt.extend(entities_prompt.clone());
            prompt.extend(tokens.iter().map(|token| token.text().to_string()));
            prompts.push(Prompt::new(prompt, entities_prompt.len()));
            text_lengths.push(tokens.len());
            num_words = num_words.max(tokens.len());
        }

        Self {
            texts: input.texts,
            tokens: input.tokens,
            entities: input.entities,
            text_lengths,
            num_words,
            prompts,
        }
    }

    fn entities_prompt(entities: &[String]) -> Vec<String> {
        const ENTITY_TOKEN: &str = "<<ENT>>";
        const SEP_TOKEN: &str = "<<SEP>>";

        let mut result = Vec::with_capacity(entities.len() * 2 + 1);
        for entity in entities {
            result.push(ENTITY_TOKEN.to_string());
            result.push(entity.clone());
        }
        result.push(SEP_TOKEN.to_string());
        result
    }
}

fn encode_cached<'a>(
    cache: &mut HashMap<&'a str, Vec<u32>>,
    tokenizer: &impl Tokenizer,
    word: &'a str,
) -> Result<Vec<u32>> {
    if let Some(cached) = cache.get(word) {
        return Ok(cached.clone());
    }
    let encoded = tokenizer.encode(word)?;
    cache.insert(word, encoded.clone());
    Ok(encoded)
}

struct EncodedPrompt {
    encoding: Vec<Vec<u32>>,
    text_offset: usize,
}

/// Fail before the batch tensors are allocated.
fn check_token_limit(tokens: usize) -> Result<()> {
    if tokens > MAX_TOKENS_PER_SEQUENCE {
        return Err(GlinerError::InputTooLong {
            tokens,
            limit: MAX_TOKENS_PER_SEQUENCE,
        });
    }
    Ok(())
}

pub(crate) struct EncodedInput {
    pub(crate) texts: Vec<String>,
    pub(crate) tokens: Vec<Vec<Token>>,
    pub(crate) entities: Vec<String>,
    pub(crate) num_words: usize,
    pub(crate) input_ids: Array2<i64>,
    pub(crate) attention_masks: Array2<i64>,
    pub(crate) word_masks: Array2<i64>,
    pub(crate) text_lengths: Array2<i64>,
}

impl EncodedInput {
    pub(crate) fn from(input: PromptInput, tokenizer: &impl Tokenizer) -> Result<Self> {
        let mut encodings = Vec::with_capacity(input.prompts.len());
        let mut max_tokens = 0usize;
        // The label prompt is repeated in every row and words repeat across a text, so each
        // distinct word is encoded once per call.
        let mut word_encodings: HashMap<&str, Vec<u32>> = HashMap::new();

        for prompt in &input.prompts {
            let mut prompt_tokens = Vec::with_capacity(prompt.tokens.len());
            let mut total_tokens = 2usize;
            let mut total_entity_tokens = 0usize;

            for (position, word) in prompt.tokens.iter().enumerate() {
                let encoding = encode_cached(&mut word_encodings, tokenizer, word)?;
                total_tokens += encoding.len();
                check_token_limit(total_tokens)?;
                if position < prompt.entities_length {
                    total_entity_tokens += encoding.len();
                }
                prompt_tokens.push(encoding);
            }

            encodings.push(EncodedPrompt {
                encoding: prompt_tokens,
                text_offset: total_entity_tokens + 1,
            });
            max_tokens = max_tokens.max(total_tokens);
        }

        let batch_size = encodings.len();
        let mut input_ids = Array2::<i64>::zeros((batch_size, max_tokens));
        let mut attention_masks = Array2::<i64>::zeros((batch_size, max_tokens));
        let mut word_masks = Array2::<i64>::zeros((batch_size, max_tokens));

        for (row, encoded_prompt) in encodings.into_iter().enumerate() {
            let mut index = 0usize;
            let mut word_id = 0i64;

            input_ids[[row, index]] = 1;
            attention_masks[[row, index]] = 1;
            index += 1;

            for word in encoded_prompt.encoding {
                for (token_index, token) in word.iter().enumerate() {
                    input_ids[[row, index]] = i64::from(*token);
                    attention_masks[[row, index]] = 1;
                    if index >= encoded_prompt.text_offset && token_index == 0 {
                        word_masks[[row, index]] = word_id;
                    }
                    index += 1;
                }
                if index >= encoded_prompt.text_offset {
                    word_id += 1;
                }
            }

            input_ids[[row, index]] = 2;
            attention_masks[[row, index]] = 1;
        }

        let mut text_lengths = Array2::<i64>::zeros((input.text_lengths.len(), 1));
        for (row, text_length) in input.text_lengths.into_iter().enumerate() {
            text_lengths[[row, 0]] = text_length as i64;
        }

        Ok(Self {
            texts: input.texts,
            tokens: input.tokens,
            entities: input.entities,
            num_words: input.num_words,
            input_ids,
            attention_masks,
            word_masks,
            text_lengths,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct CountingTokenizer {
        calls: Cell<usize>,
    }

    impl Tokenizer for CountingTokenizer {
        fn encode(&self, input: &str) -> Result<Vec<u32>> {
            self.calls.set(self.calls.get() + 1);
            Ok(vec![u32::try_from(input.len()).unwrap()])
        }
    }

    fn prompt_row() -> Prompt {
        let words = ["<<ENT>>", "person", "<<SEP>>", "hello"];
        Prompt::new(words.iter().map(|word| (*word).to_string()).collect(), 3)
    }

    #[test]
    fn a_row_over_the_token_limit_is_an_input_too_long_error() {
        let row = |tokens: usize| PromptInput {
            texts: vec!["text".into()],
            tokens: vec![Vec::new()],
            entities: Vec::new(),
            text_lengths: vec![1],
            num_words: 1,
            // The fake tokenizer makes one id per word, and two ids frame every row.
            prompts: vec![Prompt::new(vec!["a".to_string(); tokens - 2], 0)],
        };
        let tokenizer = CountingTokenizer { calls: Cell::new(0) };

        let encoded = EncodedInput::from(row(MAX_TOKENS_PER_SEQUENCE), &tokenizer).expect("at the limit");
        assert_eq!(encoded.input_ids.ncols(), MAX_TOKENS_PER_SEQUENCE);
        assert!(matches!(
            EncodedInput::from(row(MAX_TOKENS_PER_SEQUENCE + 1), &tokenizer),
            Err(GlinerError::InputTooLong { .. })
        ));
    }

    #[test]
    fn encodes_each_distinct_word_once_across_rows() {
        let input = PromptInput {
            texts: vec!["hello".into(), "hello".into()],
            tokens: vec![Vec::new(), Vec::new()],
            entities: vec!["person".into()],
            text_lengths: vec![1, 1],
            num_words: 1,
            prompts: vec![prompt_row(), prompt_row()],
        };
        let tokenizer = CountingTokenizer { calls: Cell::new(0) };

        let encoded = EncodedInput::from(input, &tokenizer).expect("encoding succeeds");

        assert_eq!(tokenizer.calls.get(), 4);
        assert_eq!(encoded.input_ids.row(0), encoded.input_ids.row(1));
        assert_eq!(encoded.input_ids.row(0).to_vec(), vec![1, 7, 6, 7, 5, 2]);
    }
}
