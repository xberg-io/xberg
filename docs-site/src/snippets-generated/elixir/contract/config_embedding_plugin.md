---
id: fixture_elixir_config_embedding_plugin
language: elixir
target: elixir
requires: []
side_effect: safe
---

A missing embedding plugin produces a warning while extraction keeps the text chunks.

```elixir title="Elixir"
input = %Xberg.ExtractInput{
  kind: :bytes,
  bytes: "Retain this text when the embedding plugin is missing.",
  filename: "missing-embedding-plugin.txt",
  mime_type: "text/plain"
}

config =
  Jason.encode!(%{
    chunking: %{
      max_size: 500,
      overlap: 50,
      embedding: %{model: %{type: "plugin", name: "fixture-unregistered-embedding-5870"}}
    },
    use_cache: false
  })

{:ok, result} = Xberg.extract(input: input, config: config)
[document] = result.results

Enum.each(document.chunks, &IO.puts(&1.content))
Enum.each(document.processing_warnings, &IO.puts("#{&1.source}: #{&1.message}"))
```
