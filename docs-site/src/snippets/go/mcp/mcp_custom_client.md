```go title="Go"
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"log"
	"os"
	"os/exec"
)

func main() {
	cmd := exec.Command("xberg", "mcp")
	cmd.Stderr = os.Stderr
	stdin, err := cmd.StdinPipe()
	if err != nil {
		log.Fatalf("create stdin pipe: %v", err)
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		log.Fatalf("create stdout pipe: %v", err)
	}
	if err := cmd.Start(); err != nil {
		log.Fatalf("start command: %v", err)
	}
	reader := bufio.NewReader(stdout)

	send := func(message map[string]any) {
		data, err := json.Marshal(message)
		if err != nil {
			log.Fatalf("marshal message: %v", err)
		}
		if _, err := fmt.Fprintf(stdin, "%s\n", data); err != nil {
			log.Fatalf("write message: %v", err)
		}
	}
	// Reads until the response to request id arrives, skipping notifications.
	receive := func(id int) json.RawMessage {
		for {
			line, err := reader.ReadBytes('\n')
			if err != nil {
				log.Fatalf("read response: %v", err)
			}
			var response struct {
				ID     *int            `json:"id"`
				Result json.RawMessage `json:"result"`
				Error  json.RawMessage `json:"error"`
			}
			if err := json.Unmarshal(line, &response); err != nil {
				log.Fatalf("parse response: %v", err)
			}
			if response.ID == nil || *response.ID != id {
				continue
			}
			if response.Error != nil {
				log.Fatalf("server error: %s", response.Error)
			}
			return response.Result
		}
	}

	send(map[string]any{
		"jsonrpc": "2.0",
		"id":      1,
		"method":  "initialize",
		"params": map[string]any{
			"protocolVersion": "2025-06-18",
			"capabilities":    map[string]any{},
			"clientInfo":      map[string]any{"name": "xberg-example", "version": "1.0.0"},
		},
	})
	receive(1)
	send(map[string]any{"jsonrpc": "2.0", "method": "notifications/initialized"})
	send(map[string]any{
		"jsonrpc": "2.0",
		"id":      2,
		"method":  "tools/call",
		"params": map[string]any{
			"name": "extract",
			"arguments": map[string]any{
				"input": map[string]any{"kind": "uri", "uri": "document.pdf"},
			},
		},
	})

	var result struct {
		Content []struct {
			Text string `json:"text"`
		} `json:"content"`
	}
	if err := json.Unmarshal(receive(2), &result); err != nil {
		log.Fatalf("parse tool result: %v", err)
	}
	if len(result.Content) == 0 {
		log.Fatal("the tool returned no content")
	}
	// The text block holds the extraction result as JSON.
	fmt.Println(result.Content[0].Text)

	if err := stdin.Close(); err != nil {
		log.Fatalf("close stdin: %v", err)
	}
	if err := cmd.Wait(); err != nil {
		log.Fatalf("wait for command: %v", err)
	}
}
```
