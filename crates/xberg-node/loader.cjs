"use strict";

const binding = require("./index.js");

// N-API drops object keys it does not know, so a 1.x `{ disableOcr: true }` would run OCR.
const REMOVED_OCR_KEYS = ["forceOcr", "forceOcrPages", "disableOcr", "ocrStrategy"];

function validationError(message) {
  return Object.assign(new Error(`Validation error: ${message}`), {
    code: "GenericFailure",
    kind: "Validation",
    errorCode: 1003,
  });
}

function removedOcrKeyError(config) {
  if (config === null || typeof config !== "object") return undefined;
  const key = REMOVED_OCR_KEYS.find((name) => config[name] != null);
  return key && validationError(`\`${key}\` was removed in 2.0, use \`ocrMode\` instead`);
}

// Functions whose first argument is an input (or a list of inputs) and whose second is the config.
function rejectRemovedOcrKeys(call) {
  return (inputs, config, ...rest) => {
    const perInput = Array.isArray(inputs) ? inputs : [inputs];
    const configs = [config, ...perInput.map((input) => input?.config)];
    const error = configs.map((candidate) => removedOcrKeyError(candidate)).find(Boolean);
    return error ? Promise.reject(error) : call(inputs, config, ...rest);
  };
}

// N-API converts a JS number to i64 before the Rust extraction config sees it.
function extractBatchWithInputOptions(inputs, config) {
  const configError = removedOcrKeyError(config);
  if (configError) return Promise.reject(configError);
  if (!Array.isArray(inputs)) return binding.extractBatchWithInputOptions(inputs, config);

  const checked = [];
  checked.length = inputs.length;
  for (let i = 0; i < checked.length; i++) {
    const options = inputs[i];
    if (options === null || (typeof options !== "object" && typeof options !== "function")) {
      checked[i] = options;
      continue;
    }
    const limit = options.pdfPageLimit;
    if (limit != null && (!Number.isInteger(limit) || limit < -(2 ** 63) || limit >= 2 ** 63)) {
      return Promise.reject(validationError("pdf_page_limit must be an integer in the supported range"));
    }
    const inputError = removedOcrKeyError(options.input?.config);
    if (inputError) return Promise.reject(inputError);
    // Reuse the validated value and let N-API read other fields on demand.
    checked[i] = new Proxy(options, {
      get(target, key) {
        return key === "pdfPageLimit" ? limit : Reflect.get(target, key);
      },
    });
  }
  return binding.extractBatchWithInputOptions(checked, config);
}

module.exports = {
  ...binding,
  extract: rejectRemovedOcrKeys(binding.extract),
  extractBatch: rejectRemovedOcrKeys(binding.extractBatch),
  extractBatchWithInputOptions,
  extractBatchWithInputOptionsJson: rejectRemovedOcrKeys(binding.extractBatchWithInputOptionsJson),
  extractWithExternalRedaction: rejectRemovedOcrKeys(binding.extractWithExternalRedaction),
  extractWithLayoutPages: rejectRemovedOcrKeys(binding.extractWithLayoutPages),
};
