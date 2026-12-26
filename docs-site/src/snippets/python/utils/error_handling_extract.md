```python title="Python"
import httpx

try:
    with httpx.Client() as client:
        with open("document.pdf", "rb") as f:
            files: dict = {"files": f}
            response: httpx.Response = client.post(
                "http://localhost:8000/v2/extract", files=files
            )
            response.raise_for_status()
            body: dict = response.json()
            print(f"Extracted {len(body['results'])} documents")
except httpx.HTTPStatusError as e:
    error: dict = e.response.json()
    code: str = error.get("code", "Unknown")
    message: str = error.get("message", "No message")
    print(f"Error: {code}: {message}")
```
