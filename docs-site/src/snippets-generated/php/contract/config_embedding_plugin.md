---
id: fixture_php_config_embedding_plugin
language: php
target: php
requires: []
side_effect: safe
---

A missing embedding plugin produces a warning while extraction keeps the text chunks.

```php title="PHP"
<?php

declare(strict_types=1);

require_once __DIR__ . '/vendor/autoload.php';

use Xberg\ExtractInput;
use Xberg\ExtractionConfig;
use Xberg\Xberg;

$text = "Retain this text when the embedding plugin is missing.";
$input = ExtractInput::from_json(json_encode([
    "kind" => "bytes",
    "bytes" => array_values(unpack("C*", $text)),
    "filename" => "missing-embedding-plugin.txt",
    "mimeType" => "text/plain",
], JSON_THROW_ON_ERROR));

$config = ExtractionConfig::from_json(json_encode([
    "chunking" => [
        "maxSize" => 500,
        "overlap" => 50,
        "embedding" => [
            "model" => ["type" => "plugin", "name" => "fixture-unregistered-embedding-5870"],
        ],
    ],
    "useCache" => false,
], JSON_THROW_ON_ERROR));

$result = Xberg::extract($input, $config);
$document = $result->getResults()[0];

foreach ($document->getChunks() as $chunk) {
    echo $chunk->content, PHP_EOL;
}
foreach ($document->getProcessingWarnings() as $warning) {
    echo $warning->source, ": ", $warning->message, PHP_EOL;
}
```
