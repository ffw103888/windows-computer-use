<#
.SYNOPSIS
Reproducible portable build & test wrapper for win-cu-rs on Windows.

.DESCRIPTION
Automatically discovers `cargo` (`$env:USERPROFILE\.cargo\bin`) and a local `llvm-mingw`
(e.g. `..\.tools\llvm-mingw-*\bin`, `MSYS2`, or `PATH`) when targeting `x86_64-pc-windows-gnu`,
without requiring hardcoded user paths.

.EXAMPLE
.\scripts\build.ps1 -Action test
.\scripts\build.ps1 -Action release
.\scripts\build.ps1 -Action fmt
#>
param(
    [ValidateSet("build", "release", "test", "check", "fmt")]
    [string]$Action = "build",
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$ExtraArgs
)

$ErrorActionPreference = "Stop"
$WorkspaceRoot = Split-Path -Parent $PSScriptRoot
$RepoRoot = Split-Path -Parent $WorkspaceRoot

function Add-PathIfMissing([string]$Dir) {
    if ($Dir -and (Test-Path $Dir) -and ($env:PATH -notlike "*$Dir*")) {
        $env:PATH = "$Dir;$env:PATH"
    }
}

# 1. Discover cargo / rustup
Add-PathIfMissing (Join-Path $env:USERPROFILE ".cargo\bin")

# 2. Discover portable llvm-mingw when GNU toolchain linker is not already on PATH
if (-not (Get-Command "x86_64-w64-mingw32-clang" -ErrorAction SilentlyContinue)) {
    $candidates = @()
    foreach ($base in @($RepoRoot, $WorkspaceRoot)) {
        $toolsDir = Join-Path $base ".tools"
        if (Test-Path $toolsDir) {
            $candidates += Get-ChildItem -Path $toolsDir -Directory -Filter "llvm-mingw-*" -ErrorAction SilentlyContinue |
                Sort-Object Name -Descending |
                ForEach-Object { Join-Path $_.FullName "bin" }
        }
    }
    $candidates += @(
        "C:\msys64\ucrt64\bin",
        "C:\msys64\mingw64\bin",
        "C:\Program Files\LLVM\bin"
    )
    foreach ($dir in $candidates) {
        if (Test-Path (Join-Path $dir "x86_64-w64-mingw32-clang.exe")) {
            Add-PathIfMissing $dir
            break
        }
    }
}

if (-not (Get-Command "cargo" -ErrorAction SilentlyContinue)) {
    throw "cargo not found on PATH. Install Rust via https://rustup.rs/."
}

Push-Location $WorkspaceRoot
try {
    switch ($Action) {
        "build"   { & cargo build --workspace @ExtraArgs }
        "release" { & cargo build --release --bins @ExtraArgs }
        "test"    { & cargo test --workspace @ExtraArgs }
        "check"   { & cargo check --workspace --all-targets @ExtraArgs }
        "fmt"     { & cargo fmt --all -- --check @ExtraArgs }
    }
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
} finally {
    Pop-Location
}
