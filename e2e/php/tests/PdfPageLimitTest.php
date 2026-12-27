<?php

namespace Xberg\E2e;

use PHPUnit\Framework\TestCase;
use Xberg\ExtractInput;
use Xberg\ExtractionConfig;
use Xberg\XbergApi;

final class PdfPageLimitTest extends TestCase
{
    public function testConstructorLimitReachesNativeExtraction(): void
    {
        $path = __DIR__ . '/../../../fixtures/repros/blank-page-coverage/empty-middle.pdf';
        $inputs = [new ExtractInput('uri', null, $path, null, null, null, null, 2), ExtractInput::fromUri($path)];
        $config = ExtractionConfig::from_json('{"ocr_mode":{"mode":"disabled"},"use_cache":false}');
        $result = XbergApi::extractBatch($inputs, $config);

        self::assertSame([], $result->getErrors());
        [$preview, $full] = $result->getResults();
        self::assertStringContainsString('First page body', $preview->getContent());
        self::assertStringNotContainsString('Last page body', $preview->getContent());
        self::assertStringContainsString('Last page body', $full->getContent());
    }

    public function testConstructorRejectsFractionalLimitsInWeakMode(): void
    {
        $this->expectException(\TypeError::class);
        new ExtractInput('uri', null, 'preview.pdf', null, null, null, null, 1.5);
    }
}
