"use strict";

const binding = require("./index.js");

// N-API converts a JS number to i64 before the Rust extraction config sees it.
async function extractBatchWithInputOptions(inputs, config) {
  if (Array.isArray(inputs)) {
    for (const input of inputs) {
      const limit = input?.pdfPageLimit;
      if (limit != null && (!Number.isInteger(limit) || limit <= 0 || limit >= 2 ** 63)) {
        throw new RangeError("pdf_page_limit must be a positive integer in the supported range");
      }
    }
  }
  return binding.extractBatchWithInputOptions(inputs, config);
}

module.exports = { ...binding, extractBatchWithInputOptions };
