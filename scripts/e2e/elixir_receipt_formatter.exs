defmodule Xberg.E2EReceiptFormatter do
  use GenServer

  def start_link(opts), do: GenServer.start_link(__MODULE__, opts)

  @impl true
  def init(_opts), do: {:ok, System.fetch_env!("XBERG_ELIXIR_E2E_REPORT")}

  @impl true
  def handle_cast(
        {:test_finished,
         %ExUnit.Test{
           module: E2e.ContractTest,
           name: :"test api_extract_uri api_extract_uri",
           state: state
         }},
        report
      ) do
    File.write!(report, if(is_nil(state), do: "passed\n", else: "nonpassing\n"), [:append])
    {:noreply, report}
  end

  def handle_cast({:suite_finished, _}, report) do
    File.write!(report, "suite_finished\n", [:append])
    {:noreply, report}
  end

  def handle_cast(_event, report), do: {:noreply, report}
end
