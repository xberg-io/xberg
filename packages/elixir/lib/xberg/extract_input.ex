defmodule Xberg.ExtractInput do
  @moduledoc "Unified extraction input for all public extraction entry points."

  @typedoc "Unified extraction input for all public extraction entry points."
  @type t :: %__MODULE__{
          kind: Xberg.ExtractInputKind.t(),
          bytes: binary() | nil,
          uri: String.t() | nil,
          mime_type: String.t() | nil,
          filename: String.t() | nil,
          config: Xberg.FileExtractionConfig.t() | nil,
          use_layout_for_markdown: boolean() | nil,
          pdf_page_limit: pos_integer() | nil
        }

  defstruct kind: :uri,
            bytes: nil,
            uri: nil,
            mime_type: nil,
            filename: nil,
            config: nil,
            use_layout_for_markdown: nil,
            pdf_page_limit: nil

  defimpl Jason.Encoder do
    @doc false
    def encode(%{bytes: bytes} = value, opts) when is_binary(bytes) do
      encode(%{value | bytes: :binary.bin_to_list(bytes)}, opts)
    end

    def encode(value, opts) do
      value
      |> Map.from_struct()
      |> Enum.reject(fn {_k, v} -> v == nil end)
      |> Enum.into(%{})
      |> Jason.Encoder.encode(opts)
    end
  end
end
