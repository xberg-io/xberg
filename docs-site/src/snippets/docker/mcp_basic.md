```bash title="Bash"
# Start the MCP server over stdio; it may read files under /data
docker run -i --no-healthcheck \
  -v "$(pwd)/documents:/data:ro" \
  -e XBERG_MCP_ROOTS=/data \
  ghcr.io/xberg-io/xberg:latest mcp
```
