```typescript title="TypeScript"
// Using fetch API
const fileInput = document.getElementById("file") as HTMLInputElement;
const file = fileInput.files?.[0];

if (file) {
  const formData = new FormData();
  formData.append("files", file);

  const response = await fetch("http://localhost:8000/v2/extract", {
    method: "POST",
    body: formData,
  });

  const body = await response.json();
  console.log(body.results[0].content);
}
```
