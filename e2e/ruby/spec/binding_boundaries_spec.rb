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
