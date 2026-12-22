<#
.SYNOPSIS
Builds jpdf and packages it into a per-user Windows installer.

.DESCRIPTION
Steps: regenerate assets\jpdf.ico (unless -SkipIcon), cargo build --release --bin jpdf
(unless -SkipCargo), read the version from Cargo.toml, and compile
installer\jpdf.iss with Inno Setup 6.3+ (ISCC.exe). Outputs: dist\jpdf.exe and
dist\jpdf-setup-<version>.exe.

Requires Inno Setup 6.3+ (https://jrsoftware.org/isdl.php). ISCC.exe is looked up on
PATH first, then in the default per-user and machine-wide install folders.
Honors CARGO_TARGET_DIR so worktree builds can share the main checkout's target.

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
        $output = & $FilePath @ToolArgs 2>&1 | ForEach-Object { "$_" }
        $exitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
    }
    $output | ForEach-Object { Write-Host $_ }
    if ($exitCode -ne 0) {
        throw "$FilePath failed with exit code $exitCode`n$($output -join "`n")"
    }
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
    $package = [regex]::Match($cargo, '(?ms)^\[package\]\r?\n(?<body>.*?)(?=^\[|\Z)').Groups['body'].Value
    $version = [regex]::Match($package, '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
    if (-not $version) { throw 'could not read [package] version from Cargo.toml' }
    $numeric = [regex]::Match($version, '^\d+(\.\d+){0,3}').Value
    $parts = @($numeric.Split('.'))
    while ($parts.Count -lt 4) { $parts += '0' }
    $version4 = ($parts[0..3] -join '.')

    $targetDir = if ($env:CARGO_TARGET_DIR) {
        [IO.Path]::GetFullPath([IO.Path]::Combine($root, $env:CARGO_TARGET_DIR))
    } else {
        Join-Path $root 'target'
    }
    $targetReleaseDir = Join-Path $targetDir 'release'
    $releaseExe = Join-Path $targetReleaseDir 'jpdf.exe'
    if (-not (Test-Path -LiteralPath $releaseExe)) {
        throw "release executable not found: $releaseExe (build jpdf first or omit -SkipCargo)"
    }

    $iscc = $null
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { $iscc = $cmd.Source }
    if (-not $iscc) {
        $candidates = @()
        if (${env:ProgramFiles(x86)}) { $candidates += Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe' }
        if ($env:ProgramFiles) { $candidates += Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe' }
        if ($env:LOCALAPPDATA) { $candidates += Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe' }
        foreach ($candidate in $candidates) {
            if ($candidate -and (Test-Path -LiteralPath $candidate)) { $iscc = $candidate; break }
        }
    }
    if (-not $iscc) {
        throw 'Inno Setup 6.3+ (ISCC.exe) was not found. Install it from https://jrsoftware.org/isdl.php'
    }
    $isccVersion = $null
    foreach ($key in @(
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
        'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1'
    )) {
        if (Test-Path $key) {
            $installed = (Get-ItemProperty $key -ErrorAction SilentlyContinue).DisplayVersion
            if ($installed -match '^(\d+)\.(\d+)') {
                $isccVersion = $installed
                break
            }
        }
    }
    if ($isccVersion) {
        $parsed = [regex]::Match($isccVersion, '^(\d+)\.(\d+)')
        if ([int]$parsed.Groups[1].Value -lt 6 -or
            ([int]$parsed.Groups[1].Value -eq 6 -and [int]$parsed.Groups[2].Value -lt 3)) {
            throw "Inno Setup 6.3+ is required; found version $isccVersion"
        }
    }

    # Antivirus and workspace filters can lock a freshly created setup exe inside
    # the repo, which makes Inno's "Updating icons (Setup.exe)" step fail with
    # "EndUpdateResource failed". Compile into a scratch folder outside the repo
    # first (retrying briefly in case a scanner grabs that file too), then copy
    # the finished setup exe into dist\.
    $scratch = Join-Path ([IO.Path]::GetTempPath()) ("jpdf-setup-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    try {
        $isccArgs = @(
            "/DAppVersion=$version",
            "/DAppVersion4=$version4",
            "/DTargetReleaseDir=$targetReleaseDir",
            "/O$scratch",
            (Join-Path $PSScriptRoot 'jpdf.iss')
        )
        for ($attempt = 1; ; $attempt++) {
            try {
                Invoke-Tool $iscc $isccArgs
                break
            } catch {
                if ($attempt -ge 3 -or $_.Exception.Message -notmatch 'EndUpdateResource failed') { throw }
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
        Copy-Item -LiteralPath $releaseExe -Destination (Join-Path $dist 'jpdf.exe') -Force
    } finally {
        Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
    }

    $size = [math]::Round((Get-Item -LiteralPath $output).Length / 1e6, 2)
    Write-Host "Built $output ($size MB)"
} finally {
    Pop-Location
}
