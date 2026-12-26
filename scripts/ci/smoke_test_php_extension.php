<?php

// Extracts a known fixture through the loaded xberg extension. Loading alone does
// not prove that the shipped binary and its vendored libraries can run.
//
// Usage: php -n -d extension=<xberg> smoke_test_php_extension.php <fixture> <expected-substring>
declare(strict_types=1);

if ($argc !== 3) {
    fwrite(STDERR, "usage: smoke_test_php_extension.php <fixture> <expected-substring>\n");
    exit(2);
}
[, $fixture, $expected] = $argv;

$output = \Xberg\XbergApi::extract(\Xberg\ExtractInput::fromUri($fixture), \Xberg\ExtractionConfig::default());
$results = $output->getResults();
if (count($results) !== 1 || !str_contains($results[0]->getContent(), $expected)) {
    fwrite(STDERR, "SMOKE TEST FAILED: '$expected' not found in the extraction of $fixture\n");
    exit(1);
}
fwrite(STDOUT, "SMOKE TEST PASSED: found '$expected' in extracted content\n");
