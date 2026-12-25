# frozen_string_literal: true

# Extracts a known fixture through the installed xberg gem.
#
# Usage: ruby smoke_test_ruby_gem.rb <fixture> <expected-substring>
require "xberg"

fixture, expected = ARGV
abort("usage: smoke_test_ruby_gem.rb <fixture> <expected-substring>") unless fixture && expected

output = Xberg.extract(Xberg::ExtractInput.new(kind: "uri", uri: fixture), Xberg::ExtractionConfig.new)
content = output.results.first&.content
abort("SMOKE TEST FAILED: #{expected.inspect} not found in #{content.inspect}") unless content&.include?(expected)
puts("SMOKE TEST PASSED: found #{expected.inspect} in extracted content")
