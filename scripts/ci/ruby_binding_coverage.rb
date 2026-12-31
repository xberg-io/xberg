# frozen_string_literal: true

# RSpec loads this before the generated specs. Coverage is opt-in so ordinary
# local runs retain their usual behavior. Native Rust extension code is outside
# Ruby's line coverage and is not included in this report.
if (report_path = ENV['XBERG_RUBY_COVERAGE']) && !report_path.empty?
  require 'coverage'
  require 'fileutils'

  root = File.expand_path('../..', __dir__)
  library = File.join(root, 'packages/ruby/lib')
  summary_format = 'Ruby binding line coverage: %<hit>d/%<found>d (%<percentage>.2f%%)'
  Coverage.start(lines: true)

  at_exit do
    measured = Coverage.result.each_with_object({}) do |(path, result), files|
      files[File.realpath(path)] = result.fetch(:lines) if File.file?(path)
    end
    sources = Dir.glob(File.join(library, '**/*.rb')).sort
    unless sources.any? { |path| measured.key?(File.realpath(path)) }
      raise 'Ruby binding coverage recorded no binding files'
    end

    found = 0
    hit = 0
    records = sources.map do |path|
      # Compile unloaded files without executing them, so they contribute their
      # executable lines to the denominator as zero hits.
      lines = measured[File.realpath(path)] || Coverage.line_stub(path)
      entries = lines.each_with_index.filter_map { |count, index| [index + 1, count] unless count.nil? }
      covered = entries.count { |_, count| count.positive? }
      found += entries.length
      hit += covered
      relative = path.delete_prefix("#{root}/")
      ['TN:', "SF:#{relative}", *entries.map { |number, count| "DA:#{number},#{count}" },
       "LF:#{entries.length}", "LH:#{covered}", 'end_of_record'].join("\n")
    end
    raise 'Ruby binding coverage has no executed binding lines' if hit.zero?

    FileUtils.mkdir_p(File.dirname(report_path))
    File.write(report_path, "#{records.join("\n")}\n")
    summary = format(summary_format, hit: hit, found: found, percentage: 100.0 * hit / found)
    puts summary
    File.open(ENV['GITHUB_STEP_SUMMARY'], 'a') { |file| file.puts(summary) } if ENV['GITHUB_STEP_SUMMARY']
  end
end
