# frozen_string_literal: true

require 'spec_helper'
require 'xberg'
require 'open3'
require 'rbconfig'

RSpec.describe 'Ruby binding boundaries' do
  it 'rejects an unknown output format at the typed configuration boundary' do
    input = Xberg::ExtractInput.new(
      bytes: "Quarterly report.\n".bytes,
      filename: 'report.txt',
      kind: 'bytes',
      mime_type: 'text/plain'
    )

    expect do
      Xberg.extract(input, Xberg::ExtractionConfig.new(output_format: 'markdwon'))
    end.to raise_error(TypeError, /invalid value for `output_format`.*unknown variant `markdwon`/)
  end

  it 'api_classify_chunks_owned: classify_chunks_owned returns the labels of the model reply on the chunk' do
    base_url = ENV.fetch('MOCK_SERVER_API_CLASSIFY_CHUNKS_OWNED') do
      "#{ENV.fetch('MOCK_SERVER_URL')}/fixtures/api_classify_chunks_owned"
    end
    chunk = Xberg::Chunk.new(
      content: 'Hello there.',
      metadata: Xberg::ChunkMetadata.new(byte_end: 12, byte_start: 0, chunk_index: 0, total_chunks: 1)
    )
    document = Xberg::ExtractedDocument.new(
      chunks: [chunk], content: 'Hello there.', metadata: Xberg::Metadata.new, mime_type: 'text/plain'
    )
    config = Xberg::ChunkClassificationConfig.new(
      definitions: [Xberg::ChunkClassificationDefinition.new(description: 'The text greets somebody.', label: 'greeting')],
      llm: Xberg::LlmConfig.new(api_key: 'test-key', base_url: "#{base_url}/v1", model: 'openai/fixture')
    )

    result = Xberg.classify_chunks_owned(document, config)

    expect(result.chunks.length).to eq(1)
    expect(result.chunks[0].content.to_s).to eq('Hello there.')
    expect(result.chunks[0].metadata.classifications.length).to eq(1)
    expect(result.chunks[0].metadata.classifications[0].label.to_s).to eq('greeting')
  end

  it 'clears renderers in a fresh process without affecting the suite registry' do
    before = Xberg.list_renderers
    expect(before.length).to be >= 7

    program = <<~RUBY
      exit 2 if Xberg.list_renderers.length < 7
      Xberg.clear_renderers
      exit 3 unless Xberg.list_renderers.empty?
    RUBY
    _, _, status = Open3.capture3(RbConfig.ruby, '-rxberg', '-e', program)

    expect(status.exitstatus).to eq(0)
    expect(Xberg.list_renderers).to eq(before)
  end
end
