"use strict";

const binding = require("./index.js");

// N-API converts a JS number to i64 before the Rust extraction config sees it.
function extractBatchWithInputOptions(inputs, config) {
  if (!Array.isArray(inputs)) return binding.extractBatchWithInputOptions(inputs, config);

  const checked = [];
  checked.length = inputs.length;
  for (let i = 0; i < checked.length; i++) {
    const options = inputs[i];
    if (options === null || (typeof options !== "object" && typeof options !== "function")) {
      checked[i] = options;
      continue;
    }
    const { pdfPageLimit: limit, ...otherOptions } = options;
    if (limit != null && (!Number.isInteger(limit) || limit < -(2 ** 63) || limit >= 2 ** 63)) {
      const error = Object.assign(
        new Error("Validation error: pdf_page_limit must be an integer in the supported range"),
        {
          code: "GenericFailure",
          kind: "Validation",
          errorCode: 1003,
        },
      );
      return Promise.reject(error);
    }
    // N-API also accepts options whose known fields are inherited or non-enumerable.
    if (!Object.hasOwn(otherOptions, "input")) otherOptions.input = options.input;
    if (!Object.hasOwn(otherOptions, "useLayoutForMarkdown"))
      otherOptions.useLayoutForMarkdown = options.useLayoutForMarkdown;
    otherOptions.pdfPageLimit = limit;
    checked[i] = otherOptions;
  }
  return binding.extractBatchWithInputOptions(checked, config);
}

module.exports = { ...binding, extractBatchWithInputOptions };
