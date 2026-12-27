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

module.exports = {
  ...binding,
  extract: rejectRemovedOcrKeys(binding.extract),
  extractBatch: rejectRemovedOcrKeys(binding.extractBatch),
  extractBatchJson: rejectRemovedOcrKeys(binding.extractBatchJson),
  extractWithExternalRedaction: rejectRemovedOcrKeys(binding.extractWithExternalRedaction),
  extractWithLayoutPages: rejectRemovedOcrKeys(binding.extractWithLayoutPages),
};
