package e2e_test

import (
	"strings"
	"testing"

	xberg "github.com/xberg-io/xberg/packages/go/v2"
)

func TestExtractBatchInfersInlineBytesKind(t *testing.T) {
	const text = "Inline bytes without a source kind."
	mime := "text/plain"
	input := xberg.ExtractInput{Bytes: []byte(text), MimeType: &mime}
	config := xberg.ExtractionConfig{}

	single, err := xberg.Extract(input, config)
	if err != nil {
		t.Fatal(err)
	}
	if len(single.Errors) != 0 || len(single.Results) != 1 || !strings.Contains(single.Results[0].Content, text) {
		t.Fatalf("unexpected single result: %+v", single)
	}

	batch, err := xberg.ExtractBatch([]xberg.ExtractInput{input}, config)
	if err != nil {
		t.Fatal(err)
	}
	if len(batch.Errors) != 0 || len(batch.Results) != 1 || batch.Results[0].Content != single.Results[0].Content {
		t.Fatalf("expected batch content to match the single result %q, got %+v", single.Results[0].Content, batch)
	}
}
