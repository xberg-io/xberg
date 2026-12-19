```go title="Go"
package main

import (
	"fmt"
	"log"

	"github.com/xberg-io/xberg/packages/go/v2"
)

func main() {
	config := xberg.ExtractionConfig{
		Ocr: &xberg.OcrConfig{
			Backend: xberg.Ptr("tesseract"),
		},
		OcrMode: xberg.OcrModeForce{},
	}
	input := xberg.ExtractInputFromURI("document.pdf")
	result, err := xberg.Extract(*input, config)
	if err != nil {
		log.Fatalf("extract failed: %v", err)
	}

	fmt.Println(result.Results[0].Content)
}
```
