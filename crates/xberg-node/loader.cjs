"use strict";

const binding = require("./index.js");

// N-API converts a JS number to i64 before the Rust extraction config sees it.
async function extractBatchWithInputOptions(inputs, config) {
  if (Array.isArray(inputs)) {
    for (const input of inputs) {
      const limit = input?.pdfPageLimit;
      if (limit != null && (!Number.isInteger(limit) || limit < -(2 ** 63) || limit >= 2 ** 63)) {
        throw Object.assign(new Error("Validation error: pdf_page_limit must be an integer in the supported range"), {
          code: "GenericFailure",
          kind: "Validation",
          errorCode: 1003,
        });
      }
    }
  }
  return binding.extractBatchWithInputOptions(inputs, config);
}

module.exports = { ...binding, extractBatchWithInputOptions };
