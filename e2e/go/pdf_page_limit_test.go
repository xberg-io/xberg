package e2e_test

import (
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	xberg "github.com/xberg-io/xberg/packages/go/v2"
)

func TestExtractBatchWithPageLimits(t *testing.T) {
	_, filename, _, _ := runtime.Caller(0)
	pdf, err := os.ReadFile(filepath.Join(filepath.Dir(filename), "../../fixtures/repros/blank-page-coverage/empty-middle.pdf"))
	if err != nil {
		t.Fatal(err)
	}
	kind := xberg.ExtractInputKindBytes
	mime := "application/pdf"
	input := xberg.ExtractInputWithOptions{Input: &xberg.ExtractInput{Kind: &kind, Bytes: pdf, MimeType: &mime}}
	limit := int64(1)
	useCache := false
	config := xberg.ExtractionConfig{OcrMode: xberg.OcrModeDisabled{}, UseCache: &useCache}
	batch := []xberg.ExtractInputWithPageLimit{{ExtractInputWithOptions: input, PdfPageLimit: &limit}, {ExtractInputWithOptions: input}}
	result, err := xberg.ExtractBatchWithPageLimits(batch, config)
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

	for _, invalidLimit := range []int64{0, -1} {
		batch := []xberg.ExtractInputWithPageLimit{{ExtractInputWithOptions: input, PdfPageLimit: &invalidLimit}}
		result, err := xberg.ExtractBatchWithPageLimits(batch, config)
		if result != nil || !errors.Is(err, xberg.ErrValidation) || !strings.Contains(err.Error(), "pdf_page_limit") {
			t.Fatalf("limit %d: expected a pdf_page_limit validation error, got result %v, error %v", invalidLimit, result, err)
		}
	}
}
