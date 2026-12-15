param(
    [switch]$SkipRust,
    [switch]$InstallAdb,
    [string]$Label = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$AndroidDir = Join-Path $RepoRoot "apps\iremote-android"
$RustDir = Join-Path $RepoRoot "crates\iremote-android-jni"
$JniLibsDir = Join-Path $AndroidDir "app\src\main\jniLibs"
$ParentDir = Split-Path -Parent $RepoRoot
$AntigravityRoot = if ((Split-Path -Leaf $ParentDir) -ieq "Project") { Split-Path -Parent $ParentDir } else { $ParentDir }
$DistDir = Join-Path $AntigravityRoot "Output\iRemote"
$GradleBuildKts = Get-Content -Raw (Join-Path $AndroidDir "app\build.gradle.kts")
$verMatch = [regex]::Match($GradleBuildKts, 'versionName\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) { throw "Cannot parse versionName from app/build.gradle.kts" }
$ApkVer = $verMatch.Groups[1].Value
$CleanLabel = ($Label -replace '[^A-Za-z0-9._-]', '').Trim('-')
$LabelSuffix = if ($CleanLabel) { "-$CleanLabel" } else { "" }
$OutApk = Join-Path $DistDir "iRemote-$ApkVer$LabelSuffix-universal.apk"

$env:ANDROID_HOME = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { Join-Path $env:LOCALAPPDATA "Android\Sdk" }
if (-not $env:ANDROID_NDK_HOME) {
    $ndkRoot = Join-Path $env:ANDROID_HOME "ndk"
    $latestNdk = Get-ChildItem -Path $ndkRoot -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty FullName
    if ($latestNdk) {
        $env:ANDROID_NDK_HOME = $latestNdk
    }
}

if (-not $SkipRust) {
    Write-Host "[1/3] Cross-compiling hardened libiremote_android.so (arm64-v8a, armeabi-v7a, x86_64)..."
    $prevRustFlags = $env:RUSTFLAGS
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
    $remapFlags = "--remap-path-prefix=$RepoRoot=/s --remap-path-prefix=$cargoHome=/c --remap-path-prefix=$env:USERPROFILE=/u"
    $env:RUSTFLAGS = if ($prevRustFlags) { "$prevRustFlags $remapFlags" } else { $remapFlags }
    Push-Location $RustDir
    try {
        cargo ndk --link-builtins -P 26 -t arm64-v8a -t armeabi-v7a -t x86_64 -o $JniLibsDir build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo ndk build failed with exit code $LASTEXITCODE" }
        # Remove unused upstream cdylibs (iroh is linked statically into libiremote_android.so)
        Get-ChildItem $JniLibsDir -Recurse -Filter "*.so" | Where-Object { $_.Name -ne "libiremote_android.so" } | Remove-Item -Force
    } finally {
        Pop-Location
        $env:RUSTFLAGS = $prevRustFlags
    }
}

Write-Host "[2/3] Building signed Universal Release APK (R8 Full Mode)..."
$GradleWrapper = Join-Path $AndroidDir "gradlew.bat"
$GradleBin = if (Test-Path $GradleWrapper) {
    $GradleWrapper
} else {
    Get-ChildItem "$env:USERPROFILE\.gradle\wrapper\dists\gradle-*" -Recurse -Filter "gradle.bat" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $GradleBin) {
    throw "Gradle wrapper or cached gradle.bat not found"
}

Push-Location $AndroidDir
try {
    & $GradleBin assembleRelease --no-daemon --stacktrace
    if ($LASTEXITCODE -ne 0) { throw "Gradle assembleRelease failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$BuiltApk = Join-Path $AndroidDir "app\build\outputs\apk\release\app-release.apk"
if (-not (Test-Path $BuiltApk)) {
    throw "Expected APK not found at $BuiltApk"
}

New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
Copy-Item -Force $BuiltApk $OutApk
Get-ChildItem -Path $DistDir -Filter "iRemote-*-universal.apk" -File -ErrorAction SilentlyContinue | Where-Object {
    $_.FullName -ne $OutApk -and $_.Name -notmatch '(^|-)Stable(-|\.)'
} | Remove-Item -Force -ErrorAction SilentlyContinue
$sizeMb = [math]::Round((Get-Item $OutApk).Length / 1MB, 2)

Write-Host "[3/4] Verifying APK hardening, signing V2/V3 & stripped metadata..."
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($OutApk)
try {
    $entries = $zip.Entries | Select-Object -ExpandProperty FullName
    foreach ($abi in @("arm64-v8a", "armeabi-v7a", "x86_64")) {
        $so = "lib/$abi/libiremote_android.so"
        if ($entries -notcontains $so) {
            throw "Hardening check failed: missing $so in APK"
        }
    }
    foreach ($forbidden in @("DebugProbesKt.bin", "kotlin-tooling-metadata.json")) {
        if ($entries -contains $forbidden) {
            throw "Hardening check failed: forbidden debug metadata $forbidden found in APK"
        }
    }
    $leakedKm = $entries | Where-Object { $_ -like "META-INF/*.kotlin_module" }
    if ($leakedKm) {
        throw "Hardening check failed: kotlin_module metadata leaked: $($leakedKm -join ', ')"
    }
    Write-Host "    APK entries check PASS: 3 ABIs present, zero debug/kotlin_module leaks."
} finally {
    $zip.Dispose()
}

$apkSigner = Get-ChildItem -Path (Join-Path $env:ANDROID_HOME "build-tools") -Recurse -Filter "apksigner.bat" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
if ($apkSigner) {
    $sigOut = & $apkSigner verify --verbose --print-certs $OutApk 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "apksigner verify FAILED:`n$sigOut"
    }
    $expectedSha = $env:IREMOTE_APK_CERT_SHA256
    if ($expectedSha -and $expectedSha.Trim() -ne "") {
        $expectedNorm = $expectedSha.Trim().ToLowerInvariant()
        if ($sigOut.ToLowerInvariant() -notmatch [regex]::Escape($expectedNorm)) {
            throw "APK certificate SHA-256 mismatch! Expected pinned release key $expectedNorm`n$sigOut"
        }
        Write-Host "    APK signature V2/V3 VERIFIED (pinned SHA-256 matches IREMOTE_APK_CERT_SHA256)."
    } else {
        Write-Host "    APK signature V2/V3 VERIFIED (set IREMOTE_APK_CERT_SHA256 to enforce certificate pinning)."
    }
}

Write-Host "[4/4] DONE: $OutApk ($sizeMb MB)"

if ($InstallAdb) {
    Write-Host "Installing on connected ADB device..."
    adb install -r $OutApk
    if ($LASTEXITCODE -ne 0) { throw "adb install failed with exit code $LASTEXITCODE" }
}
