```go title="Go"
package main

import (
    "log"
    "os/exec"
)

func main() {
    cmd := exec.Command("xberg", "serve", "-H", "127.0.0.1", "-p", "8000")
    cmd.Stdout = log.Writer()
    cmd.Stderr = log.Writer()
    if err := cmd.Run(); err != nil {
        log.Fatalf("failed to start server: %v", err)
    }
}

```
