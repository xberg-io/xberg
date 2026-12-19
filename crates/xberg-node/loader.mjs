import binding from "./loader.cjs";

export * from "./index.mjs";
export const extract = binding.extract;
export const extractBatch = binding.extractBatch;
export const extractBatchWithInputOptions = binding.extractBatchWithInputOptions;
export const extractBatchWithInputOptionsJson = binding.extractBatchWithInputOptionsJson;
export const extractWithExternalRedaction = binding.extractWithExternalRedaction;
export const extractWithLayoutPages = binding.extractWithLayoutPages;
export default binding;
