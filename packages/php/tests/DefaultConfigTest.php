<?php

declare(strict_types=1);

namespace Xberg\Tests;

use PHPUnit\Framework\TestCase;
use Xberg\ExtractionConfig;

final class DefaultConfigTest extends TestCase
{
    public function testAnExtractionConfigWithNoArgumentsIsTheDefault(): void
    {
        $built = new ExtractionConfig();
        $default = ExtractionConfig::from_json('{}');
        $getters = array_filter(
            get_class_methods(ExtractionConfig::class),
            static fn(string $method): bool => str_starts_with($method, 'get'),
        );

        $this->assertNotEmpty($getters);
        foreach ($getters as $getter) {
            $this->assertEquals($default->$getter(), $built->$getter(), $getter);
        }
    }
}
