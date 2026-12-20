defmodule Xberg.PdfPageLimitTest do
  use ExUnit.Case, async: true

  @pdf Path.expand("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf", __DIR__)

  test "both public batch paths reject invalid page limits" do
    input = %Xberg.ExtractInput{kind: :uri, uri: @pdf}

    for limit <- ["2", -1, 1.5, 9_223_372_036_854_775_808] do
      options = %Xberg.ExtractInputWithOptions{input: input, pdf_page_limit: limit}

      assert {:error, _} = Xberg.extract_batch_with_input_options(inputs: [options])

      assert {:error, _} =
               Xberg.extract_batch_with_input_options_json(Jason.encode!([options]))
    end
  end

  test "a positive integer page limit reaches the extractor" do
    input = %Xberg.ExtractInput{kind: :uri, uri: @pdf}
    options = %Xberg.ExtractInputWithOptions{input: input, pdf_page_limit: 2}
    config = %{ocr_mode: %{"mode" => "disabled"}, use_cache: false}

    assert {:ok, %{results: [preview], errors: []}} =
             Xberg.extract_batch_with_input_options(inputs: [options], config: config)

    assert preview.content =~ "First page body"
    refute preview.content =~ "Last page body"

    assert {:ok, %{results: [json_preview], errors: []}} =
             Xberg.extract_batch_with_input_options_json(Jason.encode!([options]), config)

    assert json_preview.content == preview.content
  end
end
