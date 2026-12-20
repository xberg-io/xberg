<?php

namespace Xberg\E2e;

use PHPUnit\Framework\TestCase;
use Xberg\ExtractInput;
use Xberg\ExtractInputWithOptions;
use Xberg\ExtractionConfig;
use Xberg\XbergApi;

final class PdfPageLimitTest extends TestCase
{
    public function testConstructorLimitReachesNativeExtraction(): void
    {
        $input = ExtractInput::fromUri(__DIR__ . '/../../../fixtures/repros/blank-page-coverage/empty-middle.pdf');
        $options = [new ExtractInputWithOptions($input, null, 2), new ExtractInputWithOptions($input)];
        $config = ExtractionConfig::from_json('{"ocr_mode":{"mode":"disabled"},"use_cache":false}');
        $result = XbergApi::extractBatchWithInputOptions($options, $config);

        self::assertSame([], $result->getErrors());
        [$preview, $full] = $result->getResults();
        self::assertStringContainsString('First page body', $preview->getContent());
        self::assertStringNotContainsString('Last page body', $preview->getContent());
        self::assertStringContainsString('Last page body', $full->getContent());
    }

    public function testConstructorRejectsFractionalLimitsInWeakMode(): void
    {
        $this->expectException(\TypeError::class);
        new ExtractInputWithOptions(ExtractInput::fromUri('preview.pdf'), null, 1.5);
    }
}
