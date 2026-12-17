```go title="Go"
package main

import (
	"fmt"
	"log"

	"github.com/xberg-io/xberg/packages/go/v2"
)

func main() {
	ocrConfig := &xberg.OcrConfig{
		Backend:  xberg.Ptr("tesseract"),
		Language: []string{"eng"},
	}

	config := xberg.ExtractionConfig{
		Ocr: ocrConfig,
	}

	input := xberg.ExtractInputFromURI("scanned.pdf")
	result, err := xberg.Extract(*input, config)
	if err != nil {
		log.Fatalf("extract failed: %v", err)
	}

	fmt.Println("Extracted text from scanned document:")
	fmt.Println(result.Results[0].Content)
	fmt.Println("Used OCR backend: tesseract")
}
```
