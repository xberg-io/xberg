```ruby title="Ruby"
require 'xberg'

config = Xberg::ExtractionConfig.new(
  token_reduction: Xberg::TokenReductionOptions.new(
    mode: 'moderate',
    preserve_important_words: true
  )
)

input = Xberg::ExtractInput.new(uri: 'verbose_document.pdf')
full = Xberg.extract(input, Xberg::ExtractionConfig.new).results.first
reduced = Xberg.extract(input, config).results.first

puts "Full content length: #{full.content.length} chars"
puts "Reduced content length: #{reduced.content.length} chars"
```
