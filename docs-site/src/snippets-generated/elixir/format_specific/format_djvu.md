---
id: fixture_elixir_format_djvu
language: elixir
target: elixir
requires: []
side_effect: safe
---

Extract the stored text layer of a DjVu page. Page images are not decoded.

```elixir title="Elixir"
input_value = %Xberg.ExtractInput{bytes: <<65, 84, 38, 84, 70, 79, 82, 77, 0, 0, 0, 92, 68, 74, 86, 85, 73, 78, 70, 79, 0, 0, 0, 10, 0, 64, 0, 80, 24, 0, 100, 0, 22, 1, 83, 106, 98, 122, 0, 0, 0, 4, 129, 251, 114, 223, 84, 88, 84, 122, 0, 0, 0, 50, 255, 255, 194, 137, 6, 224, 189, 5, 13, 60, 250, 124, 44, 107, 39, 236, 66, 111, 176, 130, 101, 249, 136, 159, 187, 181, 77, 120, 83, 166, 169, 66, 57, 253, 82, 158, 30, 245, 181, 9, 18, 80, 13, 61, 83, 98, 254, 15, 246, 65>>, kind: :bytes, mime_type: "image/vnd.djvu"}
config_value = %Xberg.ExtractionConfig{}

case Xberg.extract(input: input_value, config: config_value) do
  {:ok, result} -> IO.puts(Enum.at(result.results, 0).content)
  {:error, reason} -> IO.inspect(reason, label: "Extraction failed")
end
```
