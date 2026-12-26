mod fast_unigram;
mod fast_wordpiece;
pub mod model;
mod piece_table;
mod trie;

/// Hash of this crate's sources, which `xberg` mixes into its extraction cache keys.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("XBERG_SOURCE_HASH");
