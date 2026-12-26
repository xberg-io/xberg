```ruby title="Ruby"
require 'xberg'

config = Xberg::ExtractionConfig.new(
  token_reduction: Xberg::TokenReductionOptions.new(
    mode: 'moderate',
    preserve_important_words: true
  )
)
```
