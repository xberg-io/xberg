defmodule XbergBindingCoverage do
  @moduledoc false

  # Mix calls this hook after compiling the path dependency and before app startup.
  def start(_compile_path, _options) do
    ebin =
      case :code.lib_dir(:xberg, :ebin) do
        {:error, reason} ->
          Mix.raise("Cannot find the compiled Xberg package: #{inspect(reason)}")

        path ->
          List.to_string(path)
      end

    beams =
      ebin
      |> Path.join("{Elixir.Xberg,Elixir.Xberg.*}.beam")
      |> Path.wildcard()
      |> Enum.reject(&(Path.basename(&1) == "Elixir.Xberg.Native.beam"))

    if beams == [], do: Mix.raise("No managed Xberg BEAM modules found for coverage")

    # Restore the builtin code path pruned by Mix compilation, as Mix coverage does.
    Mix.ensure_application!(:tools)
    {:ok, _} = :cover.start()
    :ok = :cover.local_only()

    modules =
      for result <- :cover.compile_beam(Enum.map(beams, &String.to_charlist/1)) do
        case result do
          {:ok, module} ->
            module

          {:error, reason} ->
            Mix.raise("Cannot instrument Xberg for coverage: #{inspect(reason)}")
        end
      end

    fn -> report(modules) end
  end

  defp report(modules) do
    {covered, total} =
      Enum.reduce(modules, {0, 0}, fn module, {hits, lines} ->
        {:ok, records} = :cover.analyse(module, :coverage, :line)

        # BEAM reports generated code with no source location on line zero.
        source_lines =
          for {{^module, line}, {covered, _}} <- records, line > 0, reduce: %{} do
            acc -> Map.update(acc, line, covered > 0, &(&1 or covered > 0))
          end

        {hits + Enum.count(source_lines, fn {_, covered} -> covered end),
         lines + map_size(source_lines)}
      end)

    if covered > 0 do
      output = System.fetch_env!("XBERG_ELIXIR_BINDING_COVERAGE")
      File.mkdir_p!(Path.dirname(output))
      :ok = :cover.export(String.to_charlist(output))
      File.write!(output <> ".counts", "#{covered} #{total} #{length(modules)}\n")
    end
  end
end

Mix.start()
Mix.env(:test)

Mix.Project.in_project(:e2e_elixir, ".", [test_coverage: [tool: XbergBindingCoverage]], fn _ ->
  Mix.Task.run("test", ["--cover"])
end)
