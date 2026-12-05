package xberg

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"strings"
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

func TestExtractBatchWithPageLimits(t *testing.T) {
	pdf, err := os.ReadFile("../../fixtures/repros/blank-page-coverage/empty-middle.pdf")
	if err != nil {
		t.Fatal(err)
	}
	kind := ExtractInputKindBytes
	mime := "application/pdf"
	input := ExtractInputWithOptions{&ExtractInput{Kind: &kind, Bytes: pdf, MimeType: &mime}, nil}
	limit := int64(1)
	useCache := false
	config := ExtractionConfig{DisableOcr: true, UseCache: &useCache}
	batch := []ExtractInputWithPageLimit{{input, &limit}, {input, nil}}
	result, err := ExtractBatchWithPageLimits(batch, config)
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Errors) != 0 || len(result.Results) != 2 {
		t.Fatalf("unexpected result count %d or errors %v", len(result.Results), result.Errors)
	}
	preview, full := result.Results[0], result.Results[1]
	if !strings.Contains(preview.Content, "First page body") || strings.Contains(preview.Content, "Last page body") || !strings.Contains(full.Content, "Last page body") {
		t.Fatalf("unexpected page contents: preview %q, full %q", preview.Content, full.Content)
	}
}
