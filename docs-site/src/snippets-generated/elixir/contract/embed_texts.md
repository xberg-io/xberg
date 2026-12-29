---
id: fixture_elixir_embed_texts
language: elixir
target: elixir
requires: []
side_effect: safe
---

Embed two texts with the fast preset and print the length of the first vector.

```elixir title="Elixir"
texts = ["The cat sat on the mat.", "Quarterly revenue rose."]
config = %Xberg.EmbeddingConfig{model: %{"name" => "fast", "type" => "preset"}}

case Xberg.embed_texts(texts, config, :document) do
  {:ok, [vector | _]} -> IO.inspect(length(vector))
  {:ok, []} -> IO.puts(:stderr, "No embeddings returned")
  {:error, reason} -> IO.inspect(reason, label: "Embedding failed")
end
```
