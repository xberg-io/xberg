package xberg

import (
	"context"
	"encoding/json"
	"errors"
	"testing"
)

func TestInputOptionsCompatibility(t *testing.T) {
	legacy := ExtractInputWithOptions{&ExtractInput{Bytes: []byte{42}}, nil}
	limit := int64(2)
	preview := ExtractInputWithPageLimit{legacy, &limit}
	encoded, err := json.Marshal(preview)
	if err != nil || string(encoded) != `{"input":{"bytes":[42]},"pdf_page_limit":2}` {
		t.Fatalf("unexpected page-limited input: %s (%v)", encoded, err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := ExtractBatchWithInputOptionsWithContext(ctx, []ExtractInputWithOptions{legacy}, ExtractionConfig{}); !errors.Is(err, context.Canceled) {
		t.Fatalf("expected cancellation, got %v", err)
	}
}
