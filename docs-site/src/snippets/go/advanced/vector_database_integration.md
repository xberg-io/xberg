```go title="Go"
package main

import (
	"fmt"

	"github.com/xberg-io/xberg/packages/go/v2"
)

type VectorRecord struct {
	ID        string
	Embedding []float32
	Content   string
	Metadata  map[string]string
}

func extractAndVectorize(documentPath string, documentID string) ([]VectorRecord, error) {
	maxChars := uint(512)
	overlap := uint(50)
	normalize := true
	batchSize := uint(32)

	cfg := xberg.ExtractionConfig{
		Chunking: &xberg.ChunkingConfig{
			MaxCharacters: &maxChars,
			Overlap:       &overlap,
			Embedding: &xberg.EmbeddingConfig{
				Model:     xberg.EmbeddingModelTypePreset{Name: "balanced"},
				Normalize: &normalize,
				BatchSize: &batchSize,
			},
		},
	}

	input := xberg.ExtractInputFromURI(documentPath)
	result, err := xberg.Extract(*input, cfg)
	if err != nil {
		return nil, err
	}

	var vectorRecords []VectorRecord
	for index, chunk := range result.Results[0].Chunks {
		record := VectorRecord{
			ID:        fmt.Sprintf("%s_chunk_%d", documentID, index),
			Content:   chunk.Content,
			Embedding: chunk.Embedding,
			Metadata: map[string]string{
				"document_id":  documentID,
				"chunk_index":  fmt.Sprintf("%d", index),
				"content_length": fmt.Sprintf("%d", len(chunk.Content)),
			},
		}
		vectorRecords = append(vectorRecords, record)
	}

	storeInVectorDatabase(vectorRecords)
	return vectorRecords, nil
}

func storeInVectorDatabase(records []VectorRecord) {
	for _, record := range records {
		if len(record.Embedding) > 0 {
			fmt.Printf("Storing %s: %d chars, %d dims\n",
				record.ID, len(record.Content), len(record.Embedding))
		}
	}
}

func main() {
	if _, err := extractAndVectorize("document.pdf", "document-1"); err != nil {
		fmt.Printf("Extraction failed: %v\n", err)
	}
}
```
