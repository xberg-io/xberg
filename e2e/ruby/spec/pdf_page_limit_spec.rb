# frozen_string_literal: true

require "xberg"

RSpec.describe Xberg::ExtractInput do
  let(:pdf) { File.expand_path("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf", __dir__) }

  it "rejects fractional PDF page limits before converting them to integers" do
    expect { described_class.new(kind: "uri", uri: pdf, pdf_page_limit: 1.5) }
      .to raise_error(TypeError, /pdf_page_limit/)
  end

  it "passes an integer page limit to the extractor" do
    input = described_class.new(kind: "uri", uri: pdf, pdf_page_limit: 2)
    config = Xberg::ExtractionConfig.new(ocr_mode: { 'mode' => 'disabled' }, use_cache: false)
    result = Xberg.extract_batch([input], config)
    expect(result.errors).to be_empty
    expect(result.results.first.content).to include("First page body")
    expect(result.results.first.content).not_to include("Last page body")
  end
end
