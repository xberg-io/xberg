//! GLiNER2 (schema-prompt) support. "v2" throughout this module refers to
//! the second-generation GLiNER2 model architecture (the `fastino/gliner2`
//! reference: schema-prompt encoding, hardcoded batch size of 1), not to a
//! revision of this crate. The unversioned sibling modules at the crate root
//! implement the original span-mode GLiNER.
//!
//! These modules are the prompt encoding consumed by the Candle implementation
//! in the `candle` module.

pub(crate) mod preprocess;
pub(crate) mod splitter;
pub(crate) mod tokenizer;
