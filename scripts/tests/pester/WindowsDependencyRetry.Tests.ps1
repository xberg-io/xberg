BeforeAll {
    $path = Join-Path $PSScriptRoot '../../ci/install-system-deps/install-windows.ps1'
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($path, [ref]$tokens, [ref]$errors)
    if ($errors.Count -ne 0) { throw 'Windows installer did not parse' }
    $functions = @($ast.FindAll({ param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Retry-Command'
    }, $true))
    if ($functions.Count -ne 1) { throw 'Expected the actual Retry-Command function' }
    foreach ($function in $functions) { . ([scriptblock]::Create($function.Extent.Text)) }
}

Describe 'Windows native dependency retries' {
    It 'should not report a native nonzero exit as successful' {
        Retry-Command { & (Join-Path $PSHOME 'pwsh') -NoProfile -Command 'exit 7' } -MaxAttempts 1 |
            Should -BeFalse
    }

    It 'should not let native stdout hide a failed exit status' {
        Retry-Command {
            & (Join-Path $PSHOME 'pwsh') -NoProfile -Command 'Write-Output "native diagnostic"; exit 7'
        } -MaxAttempts 1 | Should -BeFalse
    }

    It 'should accept an actual successful native command' {
        Retry-Command { & (Join-Path $PSHOME 'pwsh') -NoProfile -Command 'exit 0' } -MaxAttempts 1 |
            Should -BeTrue
    }
}
