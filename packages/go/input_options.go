package xberg

// #include "xberg.h"
import "C"

import (
	"context"
	"encoding/json"
	"fmt"
	"runtime"
	"unsafe"
)

// ExtractInputWithOptions wraps an input and its optional layout override.
// Its two fields may also be initialized positionally.
type ExtractInputWithOptions struct {
	Input                *ExtractInput `json:"input,omitempty"`
	UseLayoutForMarkdown *bool         `json:"use_layout_for_markdown,omitempty"`
}

// ExtractInputWithPageLimit adds an optional physical PDF page limit to an input.
type ExtractInputWithPageLimit struct {
	ExtractInputWithOptions
	PdfPageLimit *int64 `json:"pdf_page_limit,omitempty"`
}

// ExtractBatchWithInputOptions extracts a batch with per-input layout overrides.
func ExtractBatchWithInputOptions(inputs []ExtractInputWithOptions, config ExtractionConfig) (*ExtractionResult, error) {
	return ExtractBatchWithInputOptionsWithContext(context.Background(), inputs, config)
}

// ExtractBatchWithInputOptionsWithContext supports cancellation of the batch.
func ExtractBatchWithInputOptionsWithContext(ctx context.Context, inputs []ExtractInputWithOptions, config ExtractionConfig) (*ExtractionResult, error) {
	return extractBatchOptions(ctx, inputs, config)
}

// ExtractBatchWithPageLimits extracts a batch with per-input PDF page limits.
func ExtractBatchWithPageLimits(inputs []ExtractInputWithPageLimit, config ExtractionConfig) (*ExtractionResult, error) {
	return ExtractBatchWithPageLimitsWithContext(context.Background(), inputs, config)
}

// ExtractBatchWithPageLimitsWithContext supports cancellation of the batch.
func ExtractBatchWithPageLimitsWithContext(ctx context.Context, inputs []ExtractInputWithPageLimit, config ExtractionConfig) (*ExtractionResult, error) {
	return extractBatchOptions(ctx, inputs, config)
}

func extractBatchOptions[T ExtractInputWithOptions | ExtractInputWithPageLimit](ctx context.Context, inputs []T, config ExtractionConfig) (*ExtractionResult, error) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	cancelToken := C.xberg_cancel_token_new()
	if cancelToken == 0 {
		if err := lastError(); err != nil {
			return nil, err
		}
		return nil, fmt.Errorf("failed to create cancel token")
	}
	cancelDone := make(chan struct{})
	cancelStopped := make(chan struct{})
	go func() {
		defer close(cancelStopped)
		select {
		case <-ctx.Done():
			C.xberg_cancel_token_cancel(cancelToken)
		case <-cancelDone:
		}
	}()
	defer func() {
		close(cancelDone)
		<-cancelStopped
		C.xberg_cancel_token_free(cancelToken)
	}()
	if inputs == nil {
		inputs = []T{}
	}
	inputJSON, err := json.Marshal(inputs)
	if err != nil {
		return nil, fmt.Errorf("failed to marshal: %w", err)
	}
	cInputs := C.CString(string(inputJSON))
	defer C.free(unsafe.Pointer(cInputs))

	configJSON, err := json.Marshal(config)
	if err != nil {
		return nil, fmt.Errorf("failed to marshal: %w", err)
	}
	configString := C.CString(string(configJSON))
	cConfig := C.xberg_extraction_config_from_json(configString)
	C.free(unsafe.Pointer(configString))
	if cConfig == 0 {
		return nil, wrapLastError("failed to create extraction_config")
	}
	defer C.xberg_extraction_config_free(cConfig)

	ptr := C.xberg_extract_batch_with_input_options_cancellable(cInputs, cConfig, cancelToken)
	if err := lastErrorContext(ctx); err != nil {
		if ptr != 0 {
			C.xberg_extraction_result_free(ptr)
		}
		return nil, err
	}
	defer C.xberg_extraction_result_free(ptr)
	jsonPtr := C.xberg_extraction_result_to_json(ptr)
	if jsonPtr == nil {
		return nil, fmt.Errorf("failed to convert to JSON")
	}
	defer C.xberg_free_string(jsonPtr)
	var result ExtractionResult
	if err := json.Unmarshal([]byte(C.GoString(jsonPtr)), &result); err != nil {
		return nil, fmt.Errorf("failed to unmarshal: %w", err)
	}
	return &result, nil
}
