```go title="Go"
package main

import (
	"fmt"

	"github.com/xberg-io/xberg/packages/go/v2"
)

func main() {
	maxChars := uint(1000)
	overlap := uint(200)
	config := xberg.ExtractionConfig{
		Chunking: &xberg.ChunkingConfig{
			MaxCharacters: &maxChars,
			Overlap:       &overlap,
		},
	}

	fmt.Printf("Config: MaxCharacters=%d, Overlap=%d\n",
		*config.Chunking.MaxCharacters, *config.Chunking.Overlap)
}
```

```go title="Go - Markdown with Heading Context"
package main

import (
	"fmt"
	"log"

	"github.com/xberg-io/xberg/packages/go/v2"
)

func main() {
	maxChars := uint(500)
	overlap := uint(50)
	model := "Xenova/gpt-4o"
	chunkerType := xberg.ChunkerTypeMarkdown

	config := xberg.ExtractionConfig{
		Chunking: &xberg.ChunkingConfig{
			MaxCharacters: &maxChars,
			Overlap:       &overlap,
			ChunkerType:   &chunkerType,
			Sizing:        xberg.ChunkSizingTokenizer{Model: model},
		},
	}

	input := xberg.ExtractInputFromURI("document.md")
	result, err := xberg.Extract(*input, config)
	if err != nil {
		log.Fatalf("extract failed: %v", err)
	}

	for _, chunk := range result.Results[0].Chunks {
		if chunk.Metadata.HeadingContext != nil {
			for _, heading := range chunk.Metadata.HeadingContext.Headings {
				fmt.Printf("Heading L%d: %s\n", heading.Level, heading.Text)
			}
		}
		fmt.Printf("Content: %.100s...\n", chunk.Content)
	}
}
```

```go title="Go - Use Heading Context"
package main

import (
	"fmt"
	"log"

	"github.com/xberg-io/xberg/packages/go/v2"
)

func main() {
	maxChars := uint(500)
	overlap := uint(50)
	chunkerType := xberg.ChunkerTypeMarkdown

	config := xberg.ExtractionConfig{
		Chunking: &xberg.ChunkingConfig{
			MaxCharacters: &maxChars,
			Overlap:       &overlap,
			ChunkerType:   &chunkerType,
		},
	}

	input := xberg.ExtractInputFromURI("document.md")
	result, err := xberg.Extract(*input, config)
	if err != nil {
		log.Fatalf("extract failed: %v", err)
	}

	for _, chunk := range result.Results[0].Chunks {
		if chunk.Metadata.HeadingContext != nil {
			fmt.Printf("Heading depth: %d\n", len(chunk.Metadata.HeadingContext.Headings))
		}
		fmt.Printf("Content: %.100s...\n", chunk.Content)
	}
}
```
