---
id: fixture_elixir_format_pages_embedded_file
language: elixir
target: elixir
level: typecheck
requires: []
side_effect: server
---

A PDF placed in a Pages document is returned in the children of the result, beside the text of the document.

```elixir title="Elixir"
input_value = %Xberg.ExtractInput{filename: "embedded.pages", kind: :uri, mime_type: "application/x-iwork-pages-sffpages", uri: "https://example.com/iwork/embedded.pages"}
{:ok, result} = Xberg.extract(input: input_value)
IO.inspect(Enum.at(result.results, 0).content)
IO.inspect(Enum.at(result.results, 0).children)
IO.inspect(Enum.at(Enum.at(result.results, 0).children, 0).path)
IO.inspect(Enum.at(Enum.at(result.results, 0).children, 0).result.content)
```
