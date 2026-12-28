```go title="Go"
package main

import (
	"bytes"
	"encoding/json"
	"io"
	"log"
	"mime/multipart"
	"net/http"
	"os"
)

func main() {
	file, err := os.Open("document.pdf")
	if err != nil {
		log.Fatalf("failed to open file: %v", err)
	}
	defer file.Close()

	body := &bytes.Buffer{}
	writer := multipart.NewWriter(body)
	part, _ := writer.CreateFormFile("files", "document.pdf")
	io.Copy(part, file)
	writer.Close()

	resp, err := http.Post("http://localhost:8000/v2/extract", writer.FormDataContentType(), body)
	if err != nil {
		log.Fatalf("request failed: %v", err)
	}
	defer resp.Body.Close()

	if resp.StatusCode != http.StatusOK {
		var errResp map[string]string
		json.NewDecoder(resp.Body).Decode(&errResp)
		log.Fatalf("error: %s: %s", errResp["code"], errResp["message"])
	}

	var result struct {
		Results []struct {
			Content string `json:"content"`
		} `json:"results"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&result); err != nil {
		log.Fatalf("failed to decode response: %v", err)
	}
	if len(result.Results) == 0 {
		log.Fatal("no document was extracted")
	}
	println("Success:", result.Results[0].Content)
}
```
