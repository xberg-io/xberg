<?php

declare(strict_types=1);

namespace Xberg\Tests;

use PHPUnit\Framework\TestCase;
use Xberg\ExtractInput;
use Xberg\ExtractionConfig;
use Xberg\XbergApi;

final class NegativeLimitTest extends TestCase
{
    public function testExtractRejectsANegativeSecurityLimit(): void
    {
        $input = ExtractInput::from_json('{"kind":"bytes","bytes":[97],"mime_type":"text/plain"}');
        $config = ExtractionConfig::from_json('{"securityLimits":{"maxArchiveSize":-1}}');

        $this->expectException(\Exception::class);
        $this->expectExceptionMessage('`max_archive_size` is outside the valid usize range');
        XbergApi::extract($input, $config);
    }
}
