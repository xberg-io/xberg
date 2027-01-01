---
id: fixture_elixir_format_onenote
language: elixir
target: elixir
requires: []
side_effect: safe
---

Extract the current text of the pages in a OneNote section.

```elixir title="Elixir"
input = %Xberg.ExtractInput{
  kind: :bytes,
  bytes: File.read!("notes.one"),
  mime_type: "application/onenote"
}

case Xberg.extract(input: input, config: nil) do
  {:ok, output} -> IO.puts(List.first(output.results).content)
  {:error, reason} -> IO.inspect(reason, label: "Extraction failed")
end
```
