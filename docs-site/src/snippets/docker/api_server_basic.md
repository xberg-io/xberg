```bash title="Bash"
# Start API server (default mode); the images require a token
export XBERG_API_TOKEN="$(openssl rand -hex 32)"
docker run -p 8000:8000 -e XBERG_API_TOKEN ghcr.io/xberg-io/xberg:latest

# Test the API
curl -H "Authorization: Bearer $XBERG_API_TOKEN" -F "files=@document.pdf" http://localhost:8000/v2/extract
```
