package xberg

import (
	"context"
	"encoding/json"
	"errors"
	"testing"
)

func TestExtractInputPdfPageLimit(t *testing.T) {
	limit := int64(2)
	input := ExtractInput{Bytes: []byte{42}, PdfPageLimit: &limit}
	encoded, err := json.Marshal(input)
	if err != nil || string(encoded) != `{"bytes":"Kg==","pdf_page_limit":2}` {
		t.Fatalf("unexpected page-limited input: %s (%v)", encoded, err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := ExtractBatchWithContext(ctx, []ExtractInput{input}, ExtractionConfig{}); !errors.Is(err, context.Canceled) {
		t.Fatalf("expected cancellation, got %v", err)
	}
}
