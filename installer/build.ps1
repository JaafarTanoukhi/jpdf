<#
.SYNOPSIS
Builds jpdf and packages it into a per-user Windows installer.

.DESCRIPTION
Steps: regenerate assets\jpdf.ico (unless -SkipIcon), cargo build --release --bin jpdf
(unless -SkipCargo), read the version from Cargo.toml, and compile
installer\jpdf.iss with Inno Setup 6 (ISCC.exe). Output: dist\jpdf-setup-<version>.exe.

Requires Inno Setup 6 (https://jrsoftware.org/isdl.php). ISCC.exe is looked up on
PATH first, then in the default per-user and machine-wide install folders.

.EXAMPLE
.\installer\build.ps1
.EXAMPLE
.\installer\build.ps1 -SkipCargo   # installer only, with the last release exe
#>
param(
    [switch]$SkipCargo,
    [switch]$SkipIcon
)

$ErrorActionPreference = 'Stop'

# Native tools (cargo, ISCC) write progress to stderr. Windows PowerShell 5 turns
# that into terminating errors when $ErrorActionPreference is 'Stop', so run them
# with the preference temporarily relaxed and fail on a non-zero exit code.
function Invoke-Tool {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [Parameter(Mandatory = $true)][string[]]$ToolArgs
    )
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $FilePath @ToolArgs 2>&1 | ForEach-Object { Write-Host $_ }
        $exitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
    }
    if ($exitCode -ne 0) { throw "$FilePath failed with exit code $exitCode" }
}

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not $SkipIcon) {
        Invoke-Tool cargo @('run', '--release', '--example', 'gen_icon')
    }
    if (-not $SkipCargo) {
        Invoke-Tool cargo @('build', '--release', '--bin', 'jpdf')
    }

    $cargo = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw
    $version = [regex]::Match($cargo, '(?ms)^\[package\].*?^version\s*=\s*"([^"]+)"').Groups[1].Value
    if (-not $version) { throw 'could not read [package] version from Cargo.toml' }
    $numeric = [regex]::Match($version, '^\d+(\.\d+){0,3}').Value
    $parts = @($numeric.Split('.'))
    while ($parts.Count -lt 4) { $parts += '0' }
    $version4 = ($parts[0..3] -join '.')

    $iscc = $null
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { $iscc = $cmd.Source }
    if (-not $iscc) {
        $candidates = @(
            (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
            (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
            (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
        )
        foreach ($candidate in $candidates) {
            if ($candidate -and (Test-Path -LiteralPath $candidate)) { $iscc = $candidate; break }
        }
    }
    if (-not $iscc) {
        throw 'Inno Setup 6 (ISCC.exe) was not found. Install it from https://jrsoftware.org/isdl.php'
    }

    # Antivirus and workspace filters can lock a freshly created setup exe inside
    # the repo, which makes Inno's "Updating icons (Setup.exe)" step fail with
    # "EndUpdateResource failed". Compile into a scratch folder outside the repo
    # first (retrying briefly in case a scanner grabs that file too), then copy
    # the finished setup exe into dist\.
    $scratch = Join-Path ([IO.Path]::GetTempPath()) ("jpdf-setup-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    try {
        $isccArgs = @("/DAppVersion=$version", "/DAppVersion4=$version4", "/O$scratch", (Join-Path $PSScriptRoot 'jpdf.iss'))
        for ($attempt = 1; ; $attempt++) {
            try {
                Invoke-Tool $iscc $isccArgs
                break
            } catch {
                if ($attempt -ge 3) { throw }
                Write-Warning "Inno Setup compile attempt $attempt failed; retrying in 2 s..."
                Start-Sleep -Seconds 2
            }
        }
        $built = Join-Path $scratch "jpdf-setup-$version.exe"
        if (-not (Test-Path -LiteralPath $built)) { throw "expected installer not found: $built" }
        $dist = Join-Path $root 'dist'
        New-Item -ItemType Directory -Force -Path $dist | Out-Null
        $output = Join-Path $dist "jpdf-setup-$version.exe"
        Copy-Item -LiteralPath $built -Destination $output -Force
    } finally {
        Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
    }

    $size = [math]::Round((Get-Item -LiteralPath $output).Length / 1MB, 2)
    Write-Host "Built $output ($size MB)"
} finally {
    Pop-Location
}
