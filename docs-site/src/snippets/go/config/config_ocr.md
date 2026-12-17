```go title="Go"
package main

import "github.com/xberg-io/xberg/packages/go/v2"

func main() {
	psm := int32(3)

	_ = xberg.ExtractionConfig{
		Ocr: &xberg.OcrConfig{
			Backend:  xberg.Ptr("tesseract"),
			Language: []string{"eng", "fra"},
			TesseractConfig: &xberg.TesseractConfig{
				Psm: &psm,
			},
		},
	}
}
```
