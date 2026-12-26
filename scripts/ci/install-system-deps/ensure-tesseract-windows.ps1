Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# The patch build.rs applies to the same source; a copy in the install notices marks a patched build. ~keep
$script:LayoutPatch = Join-Path $PSScriptRoot '../../../crates/xberg-tesseract/patches/layout-regressions.diff'

function Test-TesseractPatched {
  param([string]$Executable)
  $marker = Join-Path (Split-Path -Parent $Executable) 'share/licenses/xberg-system-ocr/tesseract-5.5.6/layout-regressions.diff'
  return (Test-Path -LiteralPath $marker) -and
    ((Get-Content -LiteralPath $marker -Raw) -ceq (Get-Content -LiteralPath $script:LayoutPatch -Raw))
}

function Invoke-TesseractLayoutPatch {
  param([string]$Source)
  # Inside an enclosing repository `git apply` skips paths outside its subdirectory and exits 0. ~keep
  $previous = [Environment]::GetEnvironmentVariable('GIT_CEILING_DIRECTORIES', 'Process')
  try {
    $env:GIT_CEILING_DIRECTORIES = Split-Path -Parent $Source
    Invoke-TesseractBuildCommand -Executable 'git' `
      -Arguments @('-C', $Source, 'apply', '--verbose', '--whitespace=nowarn', (Convert-Path -LiteralPath $script:LayoutPatch))
  }
  finally { $env:GIT_CEILING_DIRECTORIES = $previous }
}

function Get-TesseractVersion {
  param([string]$Executable)
  if (-not (Test-Path -LiteralPath $Executable)) { return $null }
  $output = @(& $Executable --version 2>&1)
  if ($LASTEXITCODE -ne 0) { throw "Tesseract version probe failed: $LASTEXITCODE" }
  if ($output.Count -eq 0 -or $output[0] -notmatch '^tesseract\s+v?(\d+\.\d+\.\d+)') {
    throw 'Tesseract returned no recognized version'
  }
  return [version]$Matches[1]
}

function Assert-TesseractRuntime {
  param([string]$Executable)
  $output = @(& $Executable --version 2>&1)
  if ($LASTEXITCODE -ne 0) { throw "Tesseract runtime probe failed: $LASTEXITCODE" }
  if ($output.Count -eq 0 -or $output[0] -notmatch '^tesseract\s+v?5\.5\.6(?:\D|$)' -or
      @($output | Where-Object { $_ -match '^\s*leptonica-1\.87\.0(?:\D|$)' }).Count -ne 1) {
    throw 'Expected actual Tesseract 5.5.6 and Leptonica 1.87.0 runtimes'
  }
}

function Invoke-TesseractBuildCommand {
  param([string]$Executable, [string[]]$Arguments)
  $previous = [Environment]::GetEnvironmentVariable('_CL_', 'Process')
  try {
    # Upstream adds /MP; the trailing MSVC environment flags bound its compiler processes too. ~keep
    $env:_CL_ = ($previous + ' /MP1').Trim()
    $global:LASTEXITCODE = 0
    & $Executable @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Tesseract source command failed with exit ${LASTEXITCODE}: $Executable" }
  }
  finally { $env:_CL_ = $previous }
}

function Install-TesseractLeptonica {
  param([string]$VcpkgRoot)
  $previous = [Environment]::GetEnvironmentVariable('VCPKG_MAX_CONCURRENCY', 'Process')
  try {
    $env:VCPKG_MAX_CONCURRENCY = '1'
    Invoke-TesseractBuildCommand -Executable (Join-Path $VcpkgRoot 'vcpkg.exe') `
      -Arguments @('install', 'leptonica:x64-windows-static-md', '--recurse')
  }
  finally { $env:VCPKG_MAX_CONCURRENCY = $previous }
}

function Build-TesseractSource {
  param([string]$SourceArchive, [string]$VcpkgRoot, [string]$InstallRoot)
  $work = Join-Path ([IO.Path]::GetTempPath()) ('xberg-tesseract-' + [guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $work | Out-Null
  try {
    Expand-Archive -LiteralPath $SourceArchive -DestinationPath $work
    $source = Join-Path $work 'tesseract-fd17c671c51d6f752f5497345b8cd789297042a6'
    if (-not (Test-Path -LiteralPath (Join-Path $source 'CMakeLists.txt'))) { throw 'Tesseract source archive extracted no expected source' }
    Invoke-TesseractLayoutPatch -Source $source
    Install-TesseractLeptonica -VcpkgRoot $VcpkgRoot
    $build = Join-Path $work 'build'
    $cmake = 'C:\Program Files\CMake\bin\cmake.exe'
    Invoke-TesseractBuildCommand -Executable $cmake -Arguments @(
      '-S', $source, '-B', $build, '-A', 'x64',
      "-DCMAKE_TOOLCHAIN_FILE=$VcpkgRoot/scripts/buildsystems/vcpkg.cmake",
      '-DVCPKG_TARGET_TRIPLET=x64-windows-static-md', '-DVCPKG_MANIFEST_MODE=OFF',
      "-DCMAKE_INSTALL_PREFIX=$InstallRoot", '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL',
      '-DBUILD_SHARED_LIBS=ON', '-DBUILD_TRAINING_TOOLS=OFF', '-DBUILD_TESTS=OFF',
      '-DOPENMP_BUILD=OFF', '-DDISABLE_CURL=ON', '-DDISABLE_ARCHIVE=ON'
    )
    Invoke-TesseractBuildCommand -Executable $cmake `
      -Arguments @('--build', $build, '--config', 'Release', '--target', 'install', '--parallel', '1')
    # Upstream CMake installs into bin; retain the established CLI location used by consumers. ~keep
    Get-ChildItem -LiteralPath (Join-Path $InstallRoot 'bin') -File | Copy-Item -Destination $InstallRoot
    $notices = Join-Path $InstallRoot 'share/licenses/xberg-system-ocr/tesseract-5.5.6'
    New-Item -ItemType Directory -Path $notices -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $source 'LICENSE'), (Join-Path $source 'AUTHORS'), $script:LayoutPatch `
      -Destination $notices
    $leptNotices = Join-Path $InstallRoot 'share/licenses/xberg-system-ocr/leptonica-1.87.0'
    New-Item -ItemType Directory -Path $leptNotices -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $VcpkgRoot 'installed/x64-windows-static-md/share/leptonica/copyright') `
      -Destination (Join-Path $leptNotices 'leptonica-license.txt')
  }
  finally { Remove-Item -LiteralPath $work -Recurse -Force }
}

function Ensure-Tesseract {
  param([string]$Executable, [string]$SourceArchive, [string]$VcpkgRoot)
  $required = [version]'5.5.6'
  $current = Get-TesseractVersion -Executable $Executable
  if ($null -ne $current -and $current -ge $required -and (Test-TesseractPatched -Executable $Executable)) {
    Assert-TesseractRuntime -Executable $Executable
    Write-Host "Verified Tesseract $current"
    return
  }
  # The published 5.5.6 Windows installer is unsigned; build the signed tag's source instead. ~keep
  $url = 'https://codeload.github.com/tesseract-ocr/tesseract/zip/fd17c671c51d6f752f5497345b8cd789297042a6'
  $expected = '33843421621614e5b594ef9154e6dd0f64a92a91ddfd16483cdab204db6979dc'
  Invoke-WebRequest -Uri $url -OutFile $SourceArchive -ErrorAction Stop
  if ((Get-Item -LiteralPath $SourceArchive).Length -ne 2869291 -or
      (Get-FileHash -LiteralPath $SourceArchive -Algorithm SHA256).Hash.ToLowerInvariant() -ne $expected) {
    throw 'Tesseract source archive size or checksum mismatch'
  }
  Build-TesseractSource -SourceArchive $SourceArchive -VcpkgRoot $VcpkgRoot -InstallRoot (Split-Path -Parent $Executable)
  $current = Get-TesseractVersion -Executable $Executable
  if ($null -eq $current -or $current -lt $required) {
    throw "Tesseract version $current is below required $required after source installation"
  }
  Assert-TesseractRuntime -Executable $Executable
  Write-Host "Verified Tesseract $current"
}

function Ensure-TesseractData {
  param([string]$Directory)
  New-Item -ItemType Directory -Path $Directory -Force | Out-Null
  $models = @(
    @{ Name = 'eng'; Size = 4113088; Hash = '7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2' }
    @{ Name = 'osd'; Size = 10562727; Hash = '9cf5d576fcc47564f11265841e5ca839001e7e6f38ff7f7aacf46d15a96b00ff' }
  )
  foreach ($model in $models) {
    $path = Join-Path $Directory ($model.Name + '.traineddata')
    if (-not (Test-Path -LiteralPath $path) -or (Get-Item -LiteralPath $path).Length -ne $model.Size -or
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $model.Hash) {
      $url = 'https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/87416418657359cb625c412a48b6e1d6d41c29bd/' + $model.Name + '.traineddata'
      Invoke-WebRequest -Uri $url -OutFile $path -ErrorAction Stop
    }
    if ((Get-Item -LiteralPath $path).Length -ne $model.Size -or
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $model.Hash) {
      throw "Tesseract model $($model.Name) size or checksum mismatch"
    }
  }
}
