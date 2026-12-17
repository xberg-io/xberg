```go title="Go"
package main

import (
	"log"

	"github.com/xberg-io/xberg/packages/go/v2"
)

func main() {
	cfg := xberg.ExtractionConfig{
		Ocr: &xberg.OcrConfig{
			Backend:  xberg.Ptr("tesseract"),
			Language: []string{"eng"},
		},
	}

	input := xberg.ExtractInputFromURI("scanned.pdf")
	result, err := xberg.Extract(*input, cfg)
	if err != nil {
		log.Fatalf("extract failed: %v", err)
	}
	log.Println(len(result.Results[0].Content))
}
```
