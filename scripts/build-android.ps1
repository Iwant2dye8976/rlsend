param(
    [switch]$Release,
    [string]$Abi = "arm64-v8a",
    [string]$SdkRoot = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

# Load machine-local paths from repo .env if present.
$envFile = Join-Path $root ".env"
if (Test-Path $envFile) {
    foreach ($line in Get-Content $envFile) {
        $trimmed = $line.Trim()
        if (-not $trimmed -or $trimmed.StartsWith("#")) { continue }
        $idx = $trimmed.IndexOf("=")
        if ($idx -lt 1) { continue }
        $k = $trimmed.Substring(0, $idx).Trim()
        $v = $trimmed.Substring($idx + 1).Trim().Trim('"').Trim("'")
        Set-Item -Path "Env:$k" -Value $v
    }
}

$cargoBin = if ($env:CARGO_BIN) { $env:CARGO_BIN } else { "$env:USERPROFILE\.cargo\bin" }
$extraPath = @()
if ($env:JAVA_HOME) { $extraPath += (Join-Path $env:JAVA_HOME "bin") }
if ($cargoBin) { $extraPath += $cargoBin }
if ($extraPath.Count -gt 0) {
    $env:PATH = ($extraPath -join ";") + ";" + $env:PATH
}

if (-not $SdkRoot) {
    $SdkRoot = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "D:\android-sdk" }
}
$env:ANDROID_HOME = $SdkRoot
$env:ANDROID_SDK_ROOT = $SdkRoot

if (-not (Test-Path "$SdkRoot\ndk")) {
    throw "Android NDK not found under $SdkRoot\ndk"
}
if (-not (Get-Command cargo-ndk -ErrorAction SilentlyContinue)) {
    throw "cargo-ndk not installed. Run: cargo install cargo-ndk"
}

$target = switch ($Abi) {
    "arm64-v8a" { "aarch64-linux-android" }
    "armeabi-v7a" { "armv7-linux-androideabi" }
    "x86_64" { "x86_64-linux-android" }
    default { throw "Unsupported ABI: $Abi" }
}

$installed = rustup target list --installed
if ($installed -notcontains $target) {
    rustup target add $target
}

Push-Location $root
try {
    $ndkArgs = @("ndk", "-t", $Abi, "-o", "app\android\app\src\main\jniLibs", "build", "-p", "rlsend-ffi")
    if ($Release) { $ndkArgs += "--release" }
    cargo @ndkArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Push-Location app
    try {
        $mode = if ($Release) { "--release" } else { "--debug" }
        flutter build apk $mode --target-platform ("android-" + $(if ($Abi -eq "arm64-v8a") { "arm64" } elseif ($Abi -eq "armeabi-v7a") { "arm" } else { "x64" }))
        exit $LASTEXITCODE
    } finally {
        Pop-Location
    }
} finally {
    Pop-Location
}
